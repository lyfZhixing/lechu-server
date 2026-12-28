#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bt_server;
mod config;
mod input;
mod monitor;
mod protocol;
mod system;
mod tray;

use std::fs::OpenOptions;
use std::io::Write;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

use crate::bt_server::ServerEvent;

pub fn log_line(msg: &str) {
    let path = std::env::temp_dir().join("lechu-server.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", msg);
    }
}

fn reset_log() {
    let path = std::env::temp_dir().join("lechu-server.log");
    let _ = std::fs::write(
        path,
        format!(
            "=== lechu-server v{} started (admin={}) ===\n",
            env!("CARGO_PKG_VERSION"),
            system::is_elevated()
        ),
    );
}

fn acquire_single_instance(wait_for_old: bool) -> Option<HANDLE> {
    let mutex_name = system::to_wide("Global\\LechuServerSingleInstanceMutex");
    let attempts = if wait_for_old { 30 } else { 1 };
    for _ in 0..attempts {
        let h = unsafe { CreateMutexW(ptr::null(), 1, mutex_name.as_ptr()) };
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            return Some(h);
        }
        if !h.is_null() {
            unsafe { CloseHandle(h) };
        }
        if wait_for_old {
            thread::sleep(Duration::from_millis(120));
        }
    }
    None
}

fn main() {
    let wait_for_old = std::env::args().any(|a| a == "--elevated-wait");
    let Some(hmutex) = acquire_single_instance(wait_for_old) else {
        let text = system::to_wide(
            "乐触助手已在后台运行。\n请在屏幕右下角系统托盘（或点击 ^ 展开隐藏图标）双击图标打开设置面板。",
        );
        let title = system::to_wide("乐触助手");
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        return;
    };

    config::load();
    reset_log();

    let stop = Arc::new(AtomicBool::new(false));
    let bt_stop = Arc::clone(&stop);
    let mon_stop = Arc::clone(&stop);

    let on_event: Arc<dyn Fn(ServerEvent) + Send + Sync> = Arc::new(|ev| match ev {
        ServerEvent::Listening(ch) => {
            tray::update_status(format!("等待手机连接 · 频道 {}", ch));
        }
        ServerEvent::Connected(mac) => {
            tray::update_status(format!("已连接 {}", mac));
        }
        ServerEvent::Disconnected => {
            tray::update_status("等待手机连接".to_string());
        }
        ServerEvent::TextTyped(n) => {
            tray::update_status(format!("已连接 · 最近输入 {} 字", n));
        }
        ServerEvent::Error(msg) => {
            tray::update_status(format!("异常：{}", msg));
        }
    });

    let _bt_thread = thread::spawn(move || {
        bt_server::run_bluetooth_server(bt_stop, on_event);
    });

    let _mon_thread = thread::spawn(move || {
        monitor::run_foreground_monitor(
            mon_stop,
            Arc::new(|proc_name, _title| {
                tray::update_active_app(proc_name);
            }),
        );
    });

    let _ = tray::run_tray_loop(Arc::clone(&stop));
    stop.store(true, Ordering::Relaxed);

    if !hmutex.is_null() {
        unsafe { CloseHandle(hmutex) };
    }
}
