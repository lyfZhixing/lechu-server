#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bt_server;
mod input;
mod protocol;
mod tray;

use std::fs::OpenOptions;
use std::io::Write;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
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
        format!("=== lechu-server v{} started ===\n", env!("CARGO_PKG_VERSION")),
    );
}

fn main() {
    // 单实例保护：重复双击时弹窗提醒，避免“点开没反应”的困惑
    let mutex_name: Vec<u16> = "Global\\LechuServerSingleInstanceMutex"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hmutex = unsafe { CreateMutexW(ptr::null(), 1, mutex_name.as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if !hmutex.is_null() {
            unsafe { CloseHandle(hmutex) };
        }
        let text: Vec<u16> = "乐触助手已在后台运行。\n请在屏幕右下角系统托盘（或点击 ^ 展开隐藏图标）找到蓝色图标。"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let title: Vec<u16> = "乐触助手"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            MessageBoxW(ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION);
        }
        return;
    }

    reset_log();

    let stop = Arc::new(AtomicBool::new(false));
    let bt_stop = Arc::clone(&stop);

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

    let _ = tray::run_tray_loop(Arc::clone(&stop));
    stop.store(true, Ordering::Relaxed);

    if !hmutex.is_null() {
        unsafe { CloseHandle(hmutex) };
    }
}
