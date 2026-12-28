use std::mem::{size_of, zeroed};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetSysColorBrush, HFONT, COLOR_WINDOW, DEFAULT_CHARSET,
    OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH, FF_DONTCARE,
};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DispatchMessageW, GetCursorPos, GetDlgItem, GetMessageW, GetSystemMetrics,
    IsWindowVisible, LoadIconW, LoadImageW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SendMessageW, SetForegroundWindow, SetMenuDefaultItem,
    SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, BM_GETCHECK, BM_SETCHECK,
    BS_AUTOCHECKBOX, BS_GROUPBOX, BS_PUSHBUTTON, HICON, IDI_APPLICATION, IDYES, IMAGE_ICON,
    LR_DEFAULTSIZE, LR_SHARED, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO, MF_CHECKED,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE,
    SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_SETFONT, WNDCLASSW, WS_CAPTION,
    WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

use crate::bt_server;
use crate::config;
use crate::input;
use crate::log_line;
use crate::protocol::OutgoingPacket;
use crate::system::{self, to_wide};

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_UPDATE_STATUS: u32 = WM_APP + 2;

// 托盘菜单与设置面板控件 ID
const CMD_OPEN_SETTINGS: usize = 1000;
const CMD_MODE_UNICODE: usize = 1001;
const CMD_MODE_CLIPBOARD: usize = 1002;
const CMD_CLIPBOARD_SYNC: usize = 1003;
const CMD_ACTIVE_APP_SYNC: usize = 1004;
const CMD_AUTOSTART: usize = 1005;
const CMD_RESTART_ADMIN: usize = 1006;
const CMD_CHECK_UPDATE: usize = 1007;
const CMD_EXIT: usize = 1008;

// 设置面板控件 ID
const IDC_STATUS_LABEL: i32 = 2001;
const IDC_ACTIVE_APP_LABEL: i32 = 2002;
const IDC_CHK_UNICODE: i32 = 2010;
const IDC_CHK_CLIP_SYNC: i32 = 2011;
const IDC_CHK_APP_SYNC: i32 = 2012;
const IDC_CHK_AUTOSTART: i32 = 2013;
const IDC_BTN_ADMIN: i32 = 2020;
const IDC_BTN_UPDATE: i32 = 2021;
const IDC_BTN_GITHUB: i32 = 2022;

const TRAY_UID: u32 = 1;
const MAX_CLIPBOARD_SYNC_BYTES: usize = 16 * 1024;
const BST_CHECKED: usize = 1;
const BST_UNCHECKED: usize = 0;

struct TrayState {
    status_text: Mutex<String>,
    active_app: Mutex<String>,
    stop: Arc<AtomicBool>,
    tray_hwnd: AtomicIsize,
    settings_hwnd: AtomicIsize,
    hicon: AtomicIsize,
    hfont: AtomicIsize,
    taskbar_created_msg: u32,
    checking_update: AtomicBool,
}

static STATE: OnceLock<TrayState> = OnceLock::new();

pub fn update_status(text: String) {
    log_line(&format!("[STATUS] {}", text));
    if let Some(st) = STATE.get() {
        if let Ok(mut guard) = st.status_text.lock() {
            *guard = text;
        }
        notify_ui_refresh(st);
    }
}

pub fn update_active_app(proc_name: String) {
    if let Some(st) = STATE.get() {
        if let Ok(mut guard) = st.active_app.lock() {
            *guard = proc_name;
        }
        notify_ui_refresh(st);
    }
}

fn notify_ui_refresh(st: &TrayState) {
    let hwnd = st.tray_hwnd.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_UPDATE_STATUS, 0, 0);
        }
    }
}

pub fn run_tray_loop(stop: Arc<AtomicBool>) -> Result<(), String> {
    let taskbar_msg = unsafe { RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()) };

    let _ = STATE.set(TrayState {
        status_text: Mutex::new("正在启动蓝牙服务…".to_string()),
        active_app: Mutex::new("等待检测…".to_string()),
        stop,
        tray_hwnd: AtomicIsize::new(0),
        settings_hwnd: AtomicIsize::new(0),
        hicon: AtomicIsize::new(0),
        hfont: AtomicIsize::new(0),
        taskbar_created_msg: taskbar_msg,
        checking_update: AtomicBool::new(false),
    });

    unsafe {
        let hinstance = GetModuleHandleW(ptr::null());
        let hicon = load_app_icon(hinstance);
        let hfont = create_ui_font();

        // 1. 注册隐藏托盘窗口（同时监听系统剪贴板变更）
        let tray_class = to_wide("LechuServerTrayClass");
        let wc_tray = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(tray_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: hicon,
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: tray_class.as_ptr(),
        };
        RegisterClassW(&wc_tray);

        let tray_hwnd = CreateWindowExW(
            0,
            tray_class.as_ptr(),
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
        if tray_hwnd.is_null() {
            return Err("CreateWindowExW(tray) failed".to_string());
        }

        // 2. 注册并创建设置面板窗口（默认隐藏，点击托盘菜单或双击图标时显示）
        let settings_hwnd = create_settings_window(hinstance, hicon, hfont);

        if let Some(st) = STATE.get() {
            st.tray_hwnd.store(tray_hwnd as isize, Ordering::Relaxed);
            st.settings_hwnd
                .store(settings_hwnd as isize, Ordering::Relaxed);
            st.hicon.store(hicon as isize, Ordering::Relaxed);
            st.hfont.store(hfont as isize, Ordering::Relaxed);
        }

        // 注册剪贴板变更监听（用于 PC -> 手机双向剪贴板同步）
        let clip_ok = AddClipboardFormatListener(tray_hwnd) != 0;
        log_line(&format!("[CLIP] AddClipboardFormatListener = {}", clip_ok));

        let elevated_tag = if system::is_elevated() {
            "（管理员）"
        } else {
            ""
        };
        let added = add_tray_icon(
            tray_hwnd,
            hicon,
            &format!("乐触助手 v{}{} · 等待手机连接", env!("CARGO_PKG_VERSION"), elevated_tag),
            Some((
                "乐触助手已启动",
                "双击托盘图标可打开设置面板，右键可快速切换功能",
            )),
        );
        log_line(&format!("[TRAY] Shell_NotifyIconW(NIM_ADD) = {}", added));

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        RemoveClipboardFormatListener(tray_hwnd);
        remove_tray_icon(tray_hwnd);
        if !hfont.is_null() {
            DeleteObject(hfont);
        }
        if !hicon.is_null() {
            DestroyIcon(hicon);
        }
    }

    Ok(())
}

unsafe fn load_app_icon(hinstance: HINSTANCE) -> HICON {
    // 加载 build.rs 嵌入的蓝底手机同款图标（资源 ID = 1）
    let h = LoadImageW(
        hinstance,
        1 as *const u16,
        IMAGE_ICON,
        0,
        0,
        LR_DEFAULTSIZE | LR_SHARED,
    );
    if !h.is_null() {
        return h as HICON;
    }
    LoadIconW(ptr::null_mut(), IDI_APPLICATION)
}

unsafe fn create_ui_font() -> HFONT {
    CreateFontW(
        -15,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        to_wide("Microsoft YaHei UI").as_ptr(),
    )
}

unsafe fn create_settings_window(hinstance: HINSTANCE, hicon: HICON, hfont: HFONT) -> HWND {
    let class_name = to_wide("LechuServerSettingsClass");
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(settings_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: hicon,
        hCursor: ptr::null_mut(),
        hbrBackground: GetSysColorBrush(COLOR_WINDOW),
        lpszMenuName: ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    RegisterClassW(&wc);

    let win_w = 460;
    let win_h = 470;
    let x = (GetSystemMetrics(SM_CXSCREEN) - win_w) / 2;
    let y = (GetSystemMetrics(SM_CYSCREEN) - win_h) / 2;

    let title = format!(
        "乐触助手 设置 v{}{}",
        env!("CARGO_PKG_VERSION"),
        if system::is_elevated() { " [管理员]" } else { "" }
    );

    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        to_wide(&title).as_ptr(),
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
        x,
        y,
        win_w,
        win_h,
        ptr::null_mut(),
        ptr::null_mut(),
        hinstance,
        ptr::null(),
    );
    if hwnd.is_null() {
        return ptr::null_mut();
    }

    let make_ctrl = |cls: &str, text: &str, style: u32, cx: i32, cy: i32, cw: i32, ch: i32, id: i32| {
        let ctrl = CreateWindowExW(
            0,
            to_wide(cls).as_ptr(),
            to_wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            cx,
            cy,
            cw,
            ch,
            hwnd,
            id as isize as _,
            hinstance,
            ptr::null(),
        );
        if !ctrl.is_null() && !hfont.is_null() {
            SendMessageW(ctrl, WM_SETFONT, hfont as WPARAM, 1);
        }
        ctrl
    };

    // 分组 1：运行状态
    make_ctrl("BUTTON", "运行状态", BS_GROUPBOX as u32, 16, 12, 412, 78, 0);
    make_ctrl("STATIC", "蓝牙状态：正在启动…", 0, 30, 36, 384, 20, IDC_STATUS_LABEL);
    make_ctrl("STATIC", "当前前台软件：等待检测…", 0, 30, 60, 384, 20, IDC_ACTIVE_APP_LABEL);

    // 分组 2：核心功能设置
    make_ctrl("BUTTON", "核心功能与同步设置", BS_GROUPBOX as u32, 16, 102, 412, 138, 0);
    make_ctrl(
        "BUTTON",
        "直接上屏模式（Unicode，取消勾选则用剪贴板 Ctrl+V）",
        BS_AUTOCHECKBOX as u32,
        30,
        128,
        384,
        22,
        IDC_CHK_UNICODE,
    );
    make_ctrl(
        "BUTTON",
        "双向剪贴板同步（电脑 Ctrl+C 自动同步到手机）",
        BS_AUTOCHECKBOX as u32,
        30,
        154,
        384,
        22,
        IDC_CHK_CLIP_SYNC,
    );
    make_ctrl(
        "BUTTON",
        "前台软件感知（自动切换手机触控板场景手势）",
        BS_AUTOCHECKBOX as u32,
        30,
        180,
        384,
        22,
        IDC_CHK_APP_SYNC,
    );
    make_ctrl(
        "BUTTON",
        "开机自动启动乐触助手",
        BS_AUTOCHECKBOX as u32,
        30,
        206,
        384,
        22,
        IDC_CHK_AUTOSTART,
    );

    // 分组 3：权限与更新维护
    make_ctrl("BUTTON", "系统权限与更新", BS_GROUPBOX as u32, 16, 252, 412, 82, 0);
    let admin_btn_text = if system::is_elevated() {
        "已以管理员身份运行"
    } else {
        "以管理员身份重启"
    };
    let btn_admin = make_ctrl(
        "BUTTON",
        admin_btn_text,
        BS_PUSHBUTTON as u32,
        30,
        282,
        148,
        32,
        IDC_BTN_ADMIN,
    );
    if system::is_elevated() && !btn_admin.is_null() {
        EnableWindow(btn_admin, 0);
    }
    make_ctrl("BUTTON", "检查更新", BS_PUSHBUTTON as u32, 190, 282, 104, 32, IDC_BTN_UPDATE);
    make_ctrl("BUTTON", "开源主页", BS_PUSHBUTTON as u32, 306, 282, 104, 32, IDC_BTN_GITHUB);

    // 分组 4：为后续自定义映射留空间
    make_ctrl("BUTTON", "自定义映射与高级玩法（扩展预留）", BS_GROUPBOX as u32, 16, 346, 412, 74, 0);
    make_ctrl(
        "STATIC",
        "支持按软件自定义手势映射、快捷指令与宏（后续版本开放配置）。\n提示：如在管理员窗口无法语音输入，请点击上方「以管理员身份重启」。",
        0,
        30,
        370,
        384,
        40,
        0,
    );

    sync_settings_controls(hwnd);
    hwnd
}

unsafe fn sync_settings_controls(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    if let Some(st) = STATE.get() {
        let status = st
            .status_text
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let active = st
            .active_app
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let role = if system::is_elevated() {
            "管理员权限"
        } else {
            "普通权限"
        };
        set_dlg_text(hwnd, IDC_STATUS_LABEL, &format!("蓝牙状态：{}  [{}]", status, role));
        set_dlg_text(
            hwnd,
            IDC_ACTIVE_APP_LABEL,
            &format!("当前前台软件：{}", if active.is_empty() { "未检测" } else { &active }),
        );
    }
    set_checked(hwnd, IDC_CHK_UNICODE, !config::prefer_clipboard());
    set_checked(hwnd, IDC_CHK_CLIP_SYNC, config::clipboard_sync_enabled());
    set_checked(hwnd, IDC_CHK_APP_SYNC, config::active_app_sync_enabled());
    set_checked(hwnd, IDC_CHK_AUTOSTART, system::is_autostart_enabled());
}

unsafe fn set_dlg_text(hwnd: HWND, id: i32, text: &str) {
    let ctrl = GetDlgItem(hwnd, id);
    if !ctrl.is_null() {
        SetWindowTextW(ctrl, to_wide(text).as_ptr());
    }
}

unsafe fn set_checked(hwnd: HWND, id: i32, checked: bool) {
    let ctrl = GetDlgItem(hwnd, id);
    if !ctrl.is_null() {
        SendMessageW(
            ctrl,
            BM_SETCHECK,
            if checked { BST_CHECKED } else { BST_UNCHECKED },
            0,
        );
    }
}

unsafe fn is_checked(hwnd: HWND, id: i32) -> bool {
    let ctrl = GetDlgItem(hwnd, id);
    if ctrl.is_null() {
        return false;
    }
    SendMessageW(ctrl, BM_GETCHECK, 0, 0) as usize == BST_CHECKED
}

unsafe fn show_settings_window() {
    if let Some(st) = STATE.get() {
        let hwnd = st.settings_hwnd.load(Ordering::Relaxed) as HWND;
        if !hwnd.is_null() {
            sync_settings_controls(hwnd);
            ShowWindow(hwnd, SW_SHOW);
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}

fn trigger_restart_as_admin() {
    if system::is_elevated() {
        return;
    }
    match system::spawn_elevated_instance() {
        Ok(()) => {
            if let Some(st) = STATE.get() {
                st.stop.store(true, Ordering::Relaxed);
                let tray = st.tray_hwnd.load(Ordering::Relaxed) as HWND;
                if !tray.is_null() {
                    unsafe { PostMessageW(tray, WM_DESTROY, 0, 0) };
                }
            }
        }
        Err(msg) => unsafe {
            MessageBoxW(
                ptr::null_mut(),
                to_wide(&msg).as_ptr(),
                to_wide("以管理员身份重启").as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        },
    }
}

fn trigger_check_update() {
    let Some(st) = STATE.get() else {
        return;
    };
    if st.checking_update.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        let res = system::check_for_update();
        if let Some(s) = STATE.get() {
            s.checking_update.store(false, Ordering::SeqCst);
        }
        unsafe {
            match res {
                Ok(info) if info.has_update => {
                    let msg = format!(
                        "发现新版本 {}（当前版本 v{}）。\n是否立即打开下载页更新？",
                        info.latest_version,
                        env!("CARGO_PKG_VERSION")
                    );
                    let choice = MessageBoxW(
                        ptr::null_mut(),
                        to_wide(&msg).as_ptr(),
                        to_wide("乐触助手 - 发现新版本").as_ptr(),
                        MB_YESNO | MB_ICONINFORMATION,
                    );
                    if choice == IDYES {
                        system::open_url(&info.download_url);
                    }
                }
                Ok(info) => {
                    let msg = format!(
                        "当前已是最新版本 v{}（远程最新：{}）。",
                        env!("CARGO_PKG_VERSION"),
                        info.latest_version
                    );
                    MessageBoxW(
                        ptr::null_mut(),
                        to_wide(&msg).as_ptr(),
                        to_wide("乐触助手 - 检查更新").as_ptr(),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
                Err(e) => {
                    let msg = format!("检查更新失败：{}\n\n是否前往仓库发布页手动查看？", e);
                    let choice = MessageBoxW(
                        ptr::null_mut(),
                        to_wide(&msg).as_ptr(),
                        to_wide("乐触助手 - 检查更新").as_ptr(),
                        MB_YESNO | MB_ICONERROR,
                    );
                    if choice == IDYES {
                        system::open_url("https://gitee.com/lyfZhixing/lechu-server/releases");
                    }
                }
            }
        }
    });
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            match id {
                IDC_CHK_UNICODE => {
                    config::set_prefer_clipboard(!is_checked(hwnd, IDC_CHK_UNICODE));
                }
                IDC_CHK_CLIP_SYNC => {
                    config::set_clipboard_sync_enabled(is_checked(hwnd, IDC_CHK_CLIP_SYNC));
                }
                IDC_CHK_APP_SYNC => {
                    let on = is_checked(hwnd, IDC_CHK_APP_SYNC);
                    config::set_active_app_sync_enabled(on);
                    if on {
                        crate::monitor::push_current_active_app();
                    }
                }
                IDC_CHK_AUTOSTART => {
                    let on = is_checked(hwnd, IDC_CHK_AUTOSTART);
                    let _ = system::set_autostart(on);
                }
                IDC_BTN_ADMIN => trigger_restart_as_admin(),
                IDC_BTN_UPDATE => trigger_check_update(),
                IDC_BTN_GITHUB => {
                    system::open_url("https://gitee.com/lyfZhixing/lechu-server");
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            // 关闭设置面板仅隐藏窗口，保持托盘后台常驻
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn tray_wnd_proc(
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
        WM_CLIPBOARDUPDATE => {
            if config::clipboard_sync_enabled() && bt_server::is_client_connected() {
                if let Some(text) = input::read_clipboard_text() {
                    if !text.is_empty()
                        && text.len() <= MAX_CLIPBOARD_SYNC_BYTES
                        && !input::should_ignore_clipboard_event(&text)
                    {
                        let _ = bt_server::push_to_phone(&OutgoingPacket::clipboard_sync(text));
                    }
                }
            }
            0
        }
        WM_TRAY_ICON => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_LBUTTONDBLCLK {
                show_settings_window();
            } else if ev == WM_RBUTTONUP {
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

                let shwnd = st.settings_hwnd.load(Ordering::Relaxed) as HWND;
                if !shwnd.is_null() && IsWindowVisible(shwnd) != 0 {
                    sync_settings_controls(shwnd);
                }
            }
            0
        }
        WM_COMMAND => {
            let cmd = wparam & 0xFFFF;
            match cmd {
                CMD_OPEN_SETTINGS => show_settings_window(),
                CMD_MODE_UNICODE => config::set_prefer_clipboard(false),
                CMD_MODE_CLIPBOARD => config::set_prefer_clipboard(true),
                CMD_CLIPBOARD_SYNC => {
                    config::set_clipboard_sync_enabled(!config::clipboard_sync_enabled());
                }
                CMD_ACTIVE_APP_SYNC => {
                    let next = !config::active_app_sync_enabled();
                    config::set_active_app_sync_enabled(next);
                    if next {
                        crate::monitor::push_current_active_app();
                    }
                }
                CMD_AUTOSTART => {
                    let enabled = system::is_autostart_enabled();
                    let _ = system::set_autostart(!enabled);
                }
                CMD_RESTART_ADMIN => trigger_restart_as_admin(),
                CMD_CHECK_UPDATE => trigger_check_update(),
                CMD_EXIT => {
                    if let Some(st) = STATE.get() {
                        st.stop.store(true, Ordering::Relaxed);
                    }
                    PostQuitMessage(0);
                }
                _ => {}
            }
            if let Some(st) = STATE.get() {
                let shwnd = st.settings_hwnd.load(Ordering::Relaxed) as HWND;
                if !shwnd.is_null() && IsWindowVisible(shwnd) != 0 {
                    sync_settings_controls(shwnd);
                }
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
    let elevated = system::is_elevated();

    AppendMenuW(menu, MF_STRING, CMD_OPEN_SETTINGS, to_wide("打开设置面板…").as_ptr());
    SetMenuDefaultItem(menu, CMD_OPEN_SETTINGS as u32, 0);

    let title = format!(
        "v{}{} ({})",
        env!("CARGO_PKG_VERSION"),
        if elevated { " · 管理员" } else { "" },
        status
    );
    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, to_wide(&title).as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    let clip = config::prefer_clipboard();
    AppendMenuW(
        menu,
        MF_STRING | if !clip { MF_CHECKED } else { MF_UNCHECKED },
        CMD_MODE_UNICODE,
        to_wide("直接上屏模式（Unicode）").as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_STRING | if clip { MF_CHECKED } else { MF_UNCHECKED },
        CMD_MODE_CLIPBOARD,
        to_wide("剪贴板粘贴模式（Ctrl+V）").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    AppendMenuW(
        menu,
        MF_STRING
            | if config::clipboard_sync_enabled() {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        CMD_CLIPBOARD_SYNC,
        to_wide("双向剪贴板同步").as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_STRING
            | if config::active_app_sync_enabled() {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
        CMD_ACTIVE_APP_SYNC,
        to_wide("前台软件感知切手势").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

    AppendMenuW(
        menu,
        MF_STRING | if elevated { MF_GRAYED } else { 0 },
        CMD_RESTART_ADMIN,
        to_wide(if elevated {
            "已以管理员身份运行"
        } else {
            "以管理员身份重启"
        })
        .as_ptr(),
    );
    AppendMenuW(menu, MF_STRING, CMD_CHECK_UPDATE, to_wide("检查更新").as_ptr());
    AppendMenuW(
        menu,
        MF_STRING
            | if system::is_autostart_enabled() {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            },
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
