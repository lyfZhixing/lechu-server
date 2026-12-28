use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
};

use crate::bt_server;
use crate::config;
use crate::protocol::OutgoingPacket;

static LAST_ACTIVE_APP: OnceLock<Mutex<(String, String)>> = OnceLock::new();

pub fn current_active_app() -> (String, String) {
    let lock = LAST_ACTIVE_APP.get_or_init(|| Mutex::new((String::new(), String::new())));
    lock.lock().map(|g| g.clone()).unwrap_or_default()
}

/// 手机刚连上时主动补推一次当前前台进程，立刻同步场景手势
pub fn push_current_active_app() {
    if !config::active_app_sync_enabled() {
        return;
    }
    let (proc_name, title) = current_active_app();
    if !proc_name.is_empty() {
        let _ = bt_server::push_to_phone(&OutgoingPacket::active_app(proc_name, title));
    }
}

pub fn run_foreground_monitor(
    stop: Arc<AtomicBool>,
    on_change: Arc<dyn Fn(String, String) + Send + Sync>,
) {
    let mut last_proc = String::new();

    while !stop.load(Ordering::Relaxed) {
        if let Some((proc_name, title)) = query_foreground_app() {
            if proc_name != last_proc && !proc_name.is_empty() {
                last_proc = proc_name.clone();
                let lock =
                    LAST_ACTIVE_APP.get_or_init(|| Mutex::new((String::new(), String::new())));
                if let Ok(mut g) = lock.lock() {
                    *g = (proc_name.clone(), title.clone());
                }
                on_change(proc_name.clone(), title.clone());
                if config::active_app_sync_enabled() {
                    let _ = bt_server::push_to_phone(&OutgoingPacket::active_app(proc_name, title));
                }
            }
        }
        thread::sleep(Duration::from_millis(300));
    }
}

fn query_foreground_app() -> Option<(String, String)> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }

        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hproc.is_null() {
            return None;
        }

        let mut path_buf = [0u16; 512];
        let mut size = path_buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hproc, 0, path_buf.as_mut_ptr(), &mut size);
        CloseHandle(hproc);
        if ok == 0 || size == 0 {
            return None;
        }

        let full_path = String::from_utf16_lossy(&path_buf[..size as usize]);
        let proc_name = Path::new(&full_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        let mut title_buf = [0u16; 128];
        let tlen = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title = if tlen > 0 {
            String::from_utf16_lossy(&title_buf[..tlen as usize])
        } else {
            String::new()
        };

        Some((proc_name, title))
    }
}
