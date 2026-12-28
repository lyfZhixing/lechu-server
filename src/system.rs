use std::mem::{size_of, zeroed};
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "LechuServer";

#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub has_update: bool,
    pub latest_version: String,
    pub download_url: String,
}

/// 检查当前进程是否以管理员权限运行
pub fn is_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elev: TOKEN_ELEVATION = zeroed();
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut TOKEN_ELEVATION as *mut _,
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

/// 触发 UAC 以管理员身份启动新实例（--elevated-wait 会等待旧实例退出后再接管单实例锁）
pub fn spawn_elevated_instance() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .to_string();
    let verb = to_wide("runas");
    let file = to_wide(&exe);
    let params = to_wide("--elevated-wait");

    let ret = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (ret as isize) <= 32 {
        return Err("未能启动管理员进程（可能被用户取消 UAC 授权）".to_string());
    }
    Ok(())
}

/// 用系统默认浏览器打开网址
pub fn open_url(url: &str) {
    let verb = to_wide("open");
    let target = to_wide(url);
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// 检查最新 Release（优先 Gitee 国内直连，失败回退 GitHub）
pub fn check_for_update() -> Result<UpdateCheckResult, String> {
    let current = env!("CARGO_PKG_VERSION");

    let gitee_res = http_get_json(
        "gitee.com",
        "/api/v5/repos/lyfZhixing/lechu-server/releases/latest",
    );
    let (json, fallback_url) = match gitee_res {
        Ok(v) => (
            v,
            "https://gitee.com/lyfZhixing/lechu-server/releases".to_string(),
        ),
        Err(_) => {
            let gh = http_get_json(
                "api.github.com",
                "/repos/lyfZhixing/lechu-server/releases/latest",
            )?;
            (
                gh,
                "https://github.com/lyfZhixing/lechu-server/releases".to_string(),
            )
        }
    };

    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if tag.is_empty() {
        return Err("未能解析最新版本号".to_string());
    }

    let html_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or(fallback_url);

    let has_update = is_newer_version(tag, current);
    Ok(UpdateCheckResult {
        has_update,
        latest_version: tag.to_string(),
        download_url: html_url,
    })
}

fn is_newer_version(remote: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u32> {
        s.trim_start_matches(['v', 'V'])
            .split('.')
            .map(|p| p.parse::<u32>().unwrap_or(0))
            .collect()
    };
    let r = parse(remote);
    let c = parse(current);
    let len = r.len().max(c.len());
    for i in 0..len {
        let rv = *r.get(i).unwrap_or(&0);
        let cv = *c.get(i).unwrap_or(&0);
        if rv != cv {
            return rv > cv;
        }
    }
    false
}

fn http_get_json(host: &str, path: &str) -> Result<serde_json::Value, String> {
    unsafe {
        let ua = to_wide("lechu-server");
        let h_session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if h_session.is_null() {
            return Err("WinHttpOpen failed".to_string());
        }

        let h_connect = WinHttpConnect(h_session, to_wide(host).as_ptr(), 443, 0);
        if h_connect.is_null() {
            WinHttpCloseHandle(h_session);
            return Err("WinHttpConnect failed".to_string());
        }

        let h_req = WinHttpOpenRequest(
            h_connect,
            to_wide("GET").as_ptr(),
            to_wide(path).as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_req.is_null() {
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("WinHttpOpenRequest failed".to_string());
        }

        let sent = WinHttpSendRequest(h_req, ptr::null(), 0, ptr::null(), 0, 0, 0);
        let recvd = if sent != 0 {
            WinHttpReceiveResponse(h_req, ptr::null_mut())
        } else {
            0
        };

        let mut body = Vec::new();
        if recvd != 0 {
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(h_req, &mut avail) == 0 || avail == 0 {
                    break;
                }
                let mut chunk = vec![0u8; avail as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(h_req, chunk.as_mut_ptr() as *mut _, avail, &mut read) == 0
                    || read == 0
                {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
            }
        }

        WinHttpCloseHandle(h_req);
        WinHttpCloseHandle(h_connect);
        WinHttpCloseHandle(h_session);

        if body.is_empty() {
            return Err("请求更新接口无响应，请检查网络".to_string());
        }
        serde_json::from_slice(&body).map_err(|e| format!("解析更新响应失败: {}", e))
    }
}

pub fn is_autostart_enabled() -> bool {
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

pub fn set_autostart(enable: bool) -> Result<(), String> {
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

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_compare() {
        assert!(is_newer_version("v0.2.1", "0.2.0"));
        assert!(is_newer_version("v1.0.0", "0.2.0"));
        assert!(!is_newer_version("v0.2.0", "0.2.0"));
        assert!(!is_newer_version("v0.1.9", "0.2.0"));
    }
}
