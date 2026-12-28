use std::mem::{size_of, zeroed};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenu,
    TranslateMessage, HICON, ICONINFO, IDI_APPLICATION, MF_CHECKED, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_COMMAND, WM_DESTROY,
    WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
};

use crate::input;
use crate::log_line;

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_UPDATE_STATUS: u32 = WM_APP + 2;

const CMD_MODE_UNICODE: usize = 1001;
const CMD_MODE_CLIPBOARD: usize = 1002;
const CMD_AUTOSTART: usize = 1003;
const CMD_EXIT: usize = 1004;

const TRAY_UID: u32 = 1;
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "LechuServer";

struct TrayState {
    status_text: Mutex<String>,
    stop: Arc<AtomicBool>,
    hwnd: AtomicIsize,
    hicon: AtomicIsize,
    taskbar_created_msg: u32,
}

static STATE: OnceLock<TrayState> = OnceLock::new();

pub fn update_status(text: String) {
    log_line(&format!("[STATUS] {}", text));
    if let Some(st) = STATE.get() {
        if let Ok(mut guard) = st.status_text.lock() {
            *guard = text;
        }
        let hwnd = st.hwnd.load(Ordering::Relaxed) as HWND;
        if !hwnd.is_null() {
            unsafe {
                PostMessageW(hwnd, WM_UPDATE_STATUS, 0, 0);
            }
        }
    }
}

pub fn run_tray_loop(stop: Arc<AtomicBool>) -> Result<(), String> {
    let taskbar_msg = unsafe { RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()) };

    let _ = STATE.set(TrayState {
        status_text: Mutex::new("正在启动蓝牙服务…".to_string()),
        stop,
        hwnd: AtomicIsize::new(0),
        hicon: AtomicIsize::new(0),
        taskbar_created_msg: taskbar_msg,
    });

    unsafe {
        let hinstance = GetModuleHandleW(ptr::null());
        let class_name = to_wide("LechuServerTrayClass");

        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };

        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            to_wide("乐触助手").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            log_line("[TRAY] CreateWindowExW failed");
            return Err("CreateWindowExW failed".to_string());
        }

        let mut hicon = create_tray_icon();
        if hicon.is_null() {
            log_line("[TRAY] create_tray_icon returned null, falling back to IDI_APPLICATION");
            hicon = LoadIconW(ptr::null_mut(), IDI_APPLICATION);
        }

        if let Some(st) = STATE.get() {
            st.hwnd.store(hwnd as isize, Ordering::Relaxed);
            st.hicon.store(hicon as isize, Ordering::Relaxed);
        }

        let added = add_tray_icon(
            hwnd,
            hicon,
            "乐触助手 · 等待手机连接",
            Some((
                "乐触助手已启动",
                "已常驻系统托盘（如未看到请点右下角 ^ 展开），等待手机蓝牙连接",
            )),
        );
        log_line(&format!("[TRAY] Shell_NotifyIconW(NIM_ADD) = {}", added));

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
        if !hicon.is_null() {
            DestroyIcon(hicon);
        }
    }

    Ok(())
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(st) = STATE.get() {
        if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
            let hicon = st.hicon.load(Ordering::Relaxed) as HICON;
            let tip = st
                .status_text
                .lock()
                .map(|s| format!("乐触助手 · {}", s))
                .unwrap_or_else(|_| "乐触助手".to_string());
            let _ = add_tray_icon(hwnd, hicon, &tip, None);
            return 0;
        }
    }

    match msg {
        WM_TRAY_ICON => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                show_context_menu(hwnd);
            }
            0
        }
        WM_UPDATE_STATUS => {
            if let Some(st) = STATE.get() {
                let tip = st
                    .status_text
                    .lock()
                    .map(|s| format!("乐触助手 · {}", s))
                    .unwrap_or_else(|_| "乐触助手".to_string());
                let hicon = st.hicon.load(Ordering::Relaxed) as HICON;
                modify_tray_tip(hwnd, hicon, &tip);
            }
            0
        }
        WM_COMMAND => {
            let cmd = wparam & 0xFFFF;
            match cmd {
                CMD_MODE_UNICODE => input::set_prefer_clipboard(false),
                CMD_MODE_CLIPBOARD => input::set_prefer_clipboard(true),
                CMD_AUTOSTART => {
                    let enabled = is_autostart_enabled();
                    let _ = set_autostart(!enabled);
                }
                CMD_EXIT => {
                    if let Some(st) = STATE.get() {
                        st.stop.store(true, Ordering::Relaxed);
                    }
                    PostQuitMessage(0);
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            if let Some(st) = STATE.get() {
                st.stop.store(true, Ordering::Relaxed);
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    let status = STATE
        .get()
        .and_then(|s| s.status_text.lock().ok().map(|g| g.clone()))
        .unwrap_or_else(|| "运行中".to_string());

    let title = format!("乐触助手 v{} ({})", env!("CARGO_PKG_VERSION"), status);
    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, to_wide(&title).as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    let clip = input::prefer_clipboard();
    AppendMenuW(
        menu,
        MF_STRING | if !clip { MF_CHECKED } else { MF_UNCHECKED },
        CMD_MODE_UNICODE,
        to_wide("直接上屏模式（Unicode，推荐）").as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_STRING | if clip { MF_CHECKED } else { MF_UNCHECKED },
        CMD_MODE_CLIPBOARD,
        to_wide("剪贴板粘贴模式（Ctrl+V）").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    let autostart = is_autostart_enabled();
    AppendMenuW(
        menu,
        MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED },
        CMD_AUTOSTART,
        to_wide("开机自动启动").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(menu, MF_STRING, CMD_EXIT, to_wide("退出乐触助手").as_ptr());

    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        ptr::null(),
    );
    DestroyMenu(menu);
}

unsafe fn add_tray_icon(
    hwnd: HWND,
    hicon: HICON,
    tip: &str,
    balloon: Option<(&str, &str)>,
) -> bool {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_ICON;
    nid.hIcon = hicon;
    fill_wide(&mut nid.szTip, tip);

    if let Some((title, info)) = balloon {
        nid.uFlags |= NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        fill_wide(&mut nid.szInfoTitle, title);
        fill_wide(&mut nid.szInfo, info);
    }

    Shell_NotifyIconW(NIM_ADD, &nid) != 0
}

unsafe fn modify_tray_tip(hwnd: HWND, hicon: HICON, tip: &str) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_ICON | NIF_TIP;
    nid.hIcon = hicon;
    fill_wide(&mut nid.szTip, tip);
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

fn fill_wide(buf: &mut [u16], text: &str) {
    buf.fill(0);
    for (i, u) in text.encode_utf16().take(buf.len().saturating_sub(1)).enumerate() {
        buf[i] = u;
    }
}

/// 使用 CreateDIBSection 生成高清 32x32 ARGB 蓝底白麦克风托盘图标（兼容 Windows 11 高分屏）
unsafe fn create_tray_icon() -> HICON {
    const W: i32 = 32;
    const H: i32 = 32;

    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = W;
    bmi.bmiHeader.biHeight = -H; // top-down DIB
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut core::ffi::c_void = ptr::null_mut();
    let hbm_color = CreateDIBSection(
        ptr::null_mut(),
        &bmi,
        DIB_RGB_COLORS,
        &mut bits,
        ptr::null_mut(),
        0,
    );
    if hbm_color.is_null() || bits.is_null() {
        return ptr::null_mut();
    }

    let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let dist = (dx * dx + dy * dy).sqrt();
            let mut color = 0x0000_0000u32;
            if dist <= 14.5 {
                // 品牌蓝 #0A59F7 (BGRA: B=F7, G=59, R=0A, A=FF -> 0xFF0A59F7)
                color = 0xFF0A_59F7;
                // 白色麦克风图标
                let in_head = x >= 12 && x <= 19 && y >= 6 && y <= 17;
                let in_arc_l = x == 10 && y >= 14 && y <= 19;
                let in_arc_r = x == 21 && y >= 14 && y <= 19;
                let in_arc_b = x >= 11 && x <= 20 && y == 20;
                let in_stem = (x == 15 || x == 16) && y >= 21 && y <= 24;
                let in_base = x >= 11 && x <= 20 && y == 25;
                if in_head || in_arc_l || in_arc_r || in_arc_b || in_stem || in_base {
                    color = 0xFFFF_FFFF;
                }
            }
            pixels[(y * W + x) as usize] = color;
        }
    }

    let mask = [0u8; (W * H / 8) as usize];
    let hbm_mask = CreateBitmap(W, H, 1, 1, mask.as_ptr() as *const _);

    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = CreateIconIndirect(&info);
    DeleteObject(hbm_color);
    DeleteObject(hbm_mask);
    hicon
}

fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = ptr::null_mut();
        let ret = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            to_wide(RUN_KEY).as_ptr(),
            0,
            KEY_READ,
            &mut hkey,
        );
        if ret != 0 {
            return false;
        }
        let mut size: u32 = 0;
        let q = RegQueryValueExW(
            hkey,
            to_wide(RUN_VALUE).as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size,
        );
        RegCloseKey(hkey);
        q == 0 && size > 0
    }
}

fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = ptr::null_mut();
        let ret = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            to_wide(RUN_KEY).as_ptr(),
            0,
            KEY_WRITE,
            &mut hkey,
        );
        if ret != 0 {
            return Err(format!("RegOpenKeyExW failed: {}", ret));
        }
        let op = if enable {
            let exe = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .to_string();
            let val = to_wide(&format!("\"{}\"", exe));
            RegSetValueExW(
                hkey,
                to_wide(RUN_VALUE).as_ptr(),
                0,
                REG_SZ,
                val.as_ptr() as *const u8,
                (val.len() * size_of::<u16>()) as u32,
            )
        } else {
            RegDeleteValueW(hkey, to_wide(RUN_VALUE).as_ptr())
        };
        RegCloseKey(hkey);
        if op == 0 {
            Ok(())
        } else {
            Err(format!("Registry update failed: {}", op))
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
