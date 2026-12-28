use std::mem::size_of;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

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

use crate::config;
use crate::protocol::InputMode;

const CF_UNICODETEXT: u32 = 13;
const LONG_TEXT_CLIPBOARD_THRESHOLD: usize = 200;

/// 记录最近一次由本程序写入的剪贴板内容与时间，避免 WM_CLIPBOARDUPDATE 触发双向同步死循环
static LAST_SELF_CLIPBOARD: OnceLock<Mutex<Option<(String, Instant)>>> = OnceLock::new();

fn mark_self_clipboard(text: &str) {
    let lock = LAST_SELF_CLIPBOARD.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((text.to_string(), Instant::now()));
    }
}

pub fn should_ignore_clipboard_event(text: &str) -> bool {
    let lock = LAST_SELF_CLIPBOARD.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = lock.lock() {
        if let Some((ref prev, at)) = *guard {
            if at.elapsed() < Duration::from_millis(1800) && prev == text {
                return true;
            }
        }
    }
    false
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
            config::prefer_clipboard()
                || text.encode_utf16().count() > LONG_TEXT_CLIPBOARD_THRESHOLD
        }
    };

    if use_clipboard {
        paste_via_clipboard(text)
    } else {
        inject_unicode(text)
    }
}

/// 仅写入系统剪贴板（不模拟粘贴），标记防回环
pub fn set_clipboard_only(text: &str) -> Result<(), String> {
    mark_self_clipboard(text);
    write_clipboard_utf16(text)
}

/// 读取当前系统剪贴板文本（用于双向剪贴板同步）
pub fn read_clipboard_text() -> Option<String> {
    read_clipboard_utf16()
}

fn inject_unicode(text: &str) -> Result<(), String> {
    let mut inputs: Vec<INPUT> = Vec::with_capacity(text.len() * 2);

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
            return Err("SendInput failed (target window may require Administrator)".to_string());
        }
        if inputs.len() > BATCH {
            thread::sleep(Duration::from_millis(8));
        }
    }
    Ok(())
}

fn paste_via_clipboard(text: &str) -> Result<(), String> {
    let backup = read_clipboard_utf16();
    mark_self_clipboard(text);
    write_clipboard_utf16(text)?;
    thread::sleep(Duration::from_millis(15));
    send_ctrl_v()?;

    if let Some(prev) = backup {
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(220));
            mark_self_clipboard(&prev);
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
