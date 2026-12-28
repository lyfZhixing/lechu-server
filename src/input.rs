use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    VK_CONTROL, VK_RETURN, VK_V,
};

use crate::protocol::InputMode;

const CF_UNICODETEXT: u32 = 13;
/// 超过该 UTF-16 长度时，auto 模式切为剪贴板粘贴以提升长文本上屏速度
const LONG_TEXT_CLIPBOARD_THRESHOLD: usize = 200;

/// 全局托盘开关：true = 优先剪贴板粘贴；false = 优先 SendInput(KEYEVENTF_UNICODE)
static PREFER_CLIPBOARD: AtomicBool = AtomicBool::new(false);

pub fn set_prefer_clipboard(prefer: bool) {
    PREFER_CLIPBOARD.store(prefer, Ordering::Relaxed);
}

pub fn prefer_clipboard() -> bool {
    PREFER_CLIPBOARD.load(Ordering::Relaxed)
}

/// 将文本输入到当前电脑焦点输入框
pub fn type_text(text: &str, mode: InputMode) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }
    let use_clipboard = match mode {
        InputMode::Unicode => false,
        InputMode::Clipboard => true,
        InputMode::Auto => {
            prefer_clipboard() || text.encode_utf16().count() > LONG_TEXT_CLIPBOARD_THRESHOLD
        }
    };

    if use_clipboard {
        paste_via_clipboard(text)
    } else {
        inject_unicode(text)
    }
}

/// 仅写入系统剪贴板（不模拟粘贴）
pub fn set_clipboard_only(text: &str) -> Result<(), String> {
    write_clipboard_utf16(text)
}

/// 使用 Win32 SendInput + KEYEVENTF_UNICODE 直接注入字符：
/// - 完整支持中文、英文、标点与 Emoji（UTF-16 代理对）
/// - 不受当前输入法中英文状态影响
/// - 不污染系统剪贴板
fn inject_unicode(text: &str) -> Result<(), String> {
    let mut inputs: Vec<INPUT> = Vec::with_capacity(text.len() * 2);

    // 统一换行符：\r\n -> \n
    let normalized = text.replace("\r\n", "\n");
    for ch in normalized.chars() {
        if ch == '\n' {
            inputs.push(make_vk_input(VK_RETURN, false));
            inputs.push(make_vk_input(VK_RETURN, true));
            continue;
        }
        let mut buf = [0u16; 2];
        let units = ch.encode_utf16(&mut buf);
        for &u in units.iter() {
            inputs.push(make_unicode_input(u, false));
            inputs.push(make_unicode_input(u, true));
        }
    }

    if inputs.is_empty() {
        return Ok(());
    }

    // 分批发送，避免单次事件队列溢出导致丢字
    const BATCH: usize = 64;
    for chunk in inputs.chunks(BATCH) {
        let sent = unsafe {
            SendInput(
                chunk.len() as u32,
                chunk.as_ptr(),
                size_of::<INPUT>() as i32,
            )
        };
        if sent == 0 {
            return Err("SendInput failed (target window may be elevated/UIPI)".to_string());
        }
        if inputs.len() > BATCH {
            thread::sleep(Duration::from_millis(8));
        }
    }
    Ok(())
}

/// 剪贴板粘贴模式：备份原剪贴板文本 → 写入新文本 → 模拟 Ctrl+V → 延时恢复原剪贴板
fn paste_via_clipboard(text: &str) -> Result<(), String> {
    let backup = read_clipboard_utf16();
    write_clipboard_utf16(text)?;
    thread::sleep(Duration::from_millis(15));
    send_ctrl_v()?;

    if let Some(prev) = backup {
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(220));
            let _ = write_clipboard_utf16(&prev);
        });
    }
    Ok(())
}

fn send_ctrl_v() -> Result<(), String> {
    let seq = [
        make_vk_input(VK_CONTROL, false),
        make_vk_input(VK_V, false),
        make_vk_input(VK_V, true),
        make_vk_input(VK_CONTROL, true),
    ];
    let sent = unsafe {
        SendInput(
            seq.len() as u32,
            seq.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent != seq.len() as u32 {
        return Err("SendInput Ctrl+V failed".to_string());
    }
    Ok(())
}

fn make_unicode_input(code_unit: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: code_unit,
                dwFlags: if key_up {
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_UNICODE
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_vk_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn open_clipboard_retry() -> bool {
    for _ in 0..8 {
        if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
            return true;
        }
        thread::sleep(Duration::from_millis(12));
    }
    false
}

fn read_clipboard_utf16() -> Option<String> {
    if !open_clipboard_retry() {
        return None;
    }
    let result = unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            None
        } else {
            let ptr = GlobalLock(handle) as *const u16;
            if ptr.is_null() {
                None
            } else {
                let mut len = 0usize;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let s = String::from_utf16_lossy(slice);
                GlobalUnlock(handle);
                Some(s)
            }
        }
    };
    unsafe { CloseClipboard() };
    result
}

fn write_clipboard_utf16(text: &str) -> Result<(), String> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * size_of::<u16>();

    if !open_clipboard_retry() {
        return Err("OpenClipboard failed".to_string());
    }

    let res = unsafe {
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            Err("GlobalAlloc failed".to_string())
        } else {
            let dst = GlobalLock(hmem) as *mut u16;
            if dst.is_null() {
                Err("GlobalLock failed".to_string())
            } else {
                ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                    Err("SetClipboardData failed".to_string())
                } else {
                    Ok(())
                }
            }
        }
    };

    unsafe { CloseClipboard() };
    res
}
