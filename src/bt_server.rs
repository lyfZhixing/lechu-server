use std::mem::{size_of, zeroed};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use windows_sys::core::GUID;
use windows_sys::Win32::Networking::WinSock::{
    accept, bind, closesocket, getsockname, listen, recv, send, socket, WSACleanup,
    WSAGetLastError, WSASetServiceW, WSAStartup, CSADDR_INFO, INVALID_SOCKET,
    RNRSERVICE_DELETE, RNRSERVICE_REGISTER, SOCKADDR, SOCKET, SOCKET_ADDRESS, SOCKET_ERROR,
    SOCK_STREAM, WSADATA, WSAQUERYSETW,
};

use crate::input;
use crate::monitor;
use crate::protocol::{
    ClipboardPayload, HelloPayload, IncomingPacket, OutgoingPacket, TextPayload,
};

const AF_BTH: i32 = 32;
const BTHPROTO_RFCOMM: i32 = 3;
const BT_PORT_ANY: u32 = 0xFFFF_FFFF;
const NS_BTH: u32 = 16;

/// 乐触伴侣专属蓝牙 SPP Service UUID：7b8f9c20-4d3e-4a1b-9e6f-2c5d8a1f3b40
const SERVICE_GUID: GUID = GUID {
    data1: 0x7b8f_9c20,
    data2: 0x4d3e,
    data3: 0x4a1b,
    data4: [0x9e, 0x6f, 0x2c, 0x5d, 0x8a, 0x1f, 0x3b, 0x40],
};

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct SockAddrBth {
    address_family: u16,
    bt_addr: u64,
    service_class_id: GUID,
    port: u32,
}

#[derive(Debug, Clone)]
pub enum ServerEvent {
    Listening(u32),
    Connected(String),
    Disconnected,
    TextTyped(usize),
    Error(String),
}

/// 当前活跃客户端 Socket（由写锁保护，避免响应包与主动推送包交错）
static ACTIVE_CLIENT: OnceLock<Mutex<Option<SOCKET>>> = OnceLock::new();

fn active_client_lock() -> &'static Mutex<Option<SOCKET>> {
    ACTIVE_CLIENT.get_or_init(|| Mutex::new(None))
}

pub fn is_client_connected() -> bool {
    active_client_lock()
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false)
}

/// 主动向已连接的手机端推送事件包（如剪贴板变更、前台软件变更）
pub fn push_to_phone(pkt: &OutgoingPacket) -> bool {
    let Ok(guard) = active_client_lock().lock() else {
        return false;
    };
    let Some(sock) = *guard else {
        return false;
    };
    send_packet_raw(sock, pkt).is_ok()
}

pub fn run_bluetooth_server(
    stop: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(ServerEvent) + Send + Sync>,
) {
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if let Err(err) = run_once(&stop, &on_event) {
            on_event(ServerEvent::Error(err));
            for _ in 0..30 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn run_once(
    stop: &Arc<AtomicBool>,
    on_event: &Arc<dyn Fn(ServerEvent) + Send + Sync>,
) -> Result<(), String> {
    unsafe {
        let mut wsa: WSADATA = zeroed();
        let ret = WSAStartup(0x0202, &mut wsa);
        if ret != 0 {
            return Err(format!("WSAStartup failed: {}", ret));
        }
    }

    let result = run_rfcomm_loop(stop, on_event);

    unsafe {
        WSACleanup();
    }
    result
}

fn run_rfcomm_loop(
    stop: &Arc<AtomicBool>,
    on_event: &Arc<dyn Fn(ServerEvent) + Send + Sync>,
) -> Result<(), String> {
    let listen_sock: SOCKET = unsafe { socket(AF_BTH, SOCK_STREAM, BTHPROTO_RFCOMM) };
    if listen_sock == INVALID_SOCKET {
        let code = unsafe { WSAGetLastError() };
        return Err(format!(
            "创建蓝牙 RFCOMM Socket 失败 (WSA={})，请确认电脑蓝牙已开启",
            code
        ));
    }

    let bind_addr = SockAddrBth {
        address_family: AF_BTH as u16,
        bt_addr: 0,
        service_class_id: GUID {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        },
        port: BT_PORT_ANY,
    };

    let bind_ret = unsafe {
        bind(
            listen_sock,
            &bind_addr as *const SockAddrBth as *const SOCKADDR,
            size_of::<SockAddrBth>() as i32,
        )
    };
    if bind_ret == SOCKET_ERROR {
        let code = unsafe { WSAGetLastError() };
        unsafe { closesocket(listen_sock) };
        return Err(format!("绑定蓝牙 RFCOMM 端口失败 (WSA={})", code));
    }

    let mut local_addr: SockAddrBth = unsafe { zeroed() };
    let mut addr_len = size_of::<SockAddrBth>() as i32;
    let name_ret = unsafe {
        getsockname(
            listen_sock,
            &mut local_addr as *mut SockAddrBth as *mut SOCKADDR,
            &mut addr_len,
        )
    };
    if name_ret == SOCKET_ERROR {
        let code = unsafe { WSAGetLastError() };
        unsafe { closesocket(listen_sock) };
        return Err(format!("获取蓝牙 RFCOMM 频道号失败 (WSA={})", code));
    }

    if unsafe { listen(listen_sock, 2) } == SOCKET_ERROR {
        let code = unsafe { WSAGetLastError() };
        unsafe { closesocket(listen_sock) };
        return Err(format!("监听蓝牙 RFCOMM 失败 (WSA={})", code));
    }

    let channel = { local_addr.port };
    let sdp = register_sdp_service(&mut local_addr)?;
    on_event(ServerEvent::Listening(channel));

    while !stop.load(Ordering::Relaxed) {
        let mut peer_addr: SockAddrBth = unsafe { zeroed() };
        let mut peer_len = size_of::<SockAddrBth>() as i32;
        let client = unsafe {
            accept(
                listen_sock,
                &mut peer_addr as *mut SockAddrBth as *mut SOCKADDR,
                &mut peer_len,
            )
        };
        if client == INVALID_SOCKET {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(200));
            continue;
        }

        if let Ok(mut g) = active_client_lock().lock() {
            *g = Some(client);
        }

        let peer_mac = format_bt_addr(peer_addr.bt_addr);
        on_event(ServerEvent::Connected(peer_mac));
        monitor::push_current_active_app();

        handle_client(client, stop, on_event);

        if let Ok(mut g) = active_client_lock().lock() {
            if *g == Some(client) {
                *g = None;
            }
        }
        unsafe { closesocket(client) };
        on_event(ServerEvent::Disconnected);
    }

    drop(sdp);
    unsafe { closesocket(listen_sock) };
    Ok(())
}

struct SdpRegistration {
    service_name: Vec<u16>,
    service_comment: Vec<u16>,
    guid: GUID,
    local_addr: SockAddrBth,
    csaddr: CSADDR_INFO,
}

impl Drop for SdpRegistration {
    fn drop(&mut self) {
        unsafe {
            let mut qs: WSAQUERYSETW = zeroed();
            qs.dwSize = size_of::<WSAQUERYSETW>() as u32;
            qs.lpszServiceInstanceName = self.service_name.as_mut_ptr();
            qs.lpServiceClassId = &mut self.guid;
            qs.lpszComment = self.service_comment.as_mut_ptr();
            qs.dwNameSpace = NS_BTH;
            qs.dwNumberOfCsAddrs = 1;
            qs.lpcsaBuffer = &mut self.csaddr;
            WSASetServiceW(&qs, RNRSERVICE_DELETE, 0);
        }
    }
}

fn register_sdp_service(local_addr: &mut SockAddrBth) -> Result<Box<SdpRegistration>, String> {
    let mut reg = Box::new(SdpRegistration {
        service_name: to_wide("Lechu Companion"),
        service_comment: to_wide("Lechu Touchpad Voice & Text Companion Service"),
        guid: SERVICE_GUID,
        local_addr: *local_addr,
        csaddr: unsafe { zeroed() },
    });

    reg.csaddr.LocalAddr = SOCKET_ADDRESS {
        lpSockaddr: &mut reg.local_addr as *mut SockAddrBth as *mut SOCKADDR,
        iSockaddrLength: size_of::<SockAddrBth>() as i32,
    };
    reg.csaddr.RemoteAddr = SOCKET_ADDRESS {
        lpSockaddr: ptr::null_mut(),
        iSockaddrLength: 0,
    };
    reg.csaddr.iSocketType = SOCK_STREAM;
    reg.csaddr.iProtocol = BTHPROTO_RFCOMM;

    let ret = unsafe {
        let mut qs: WSAQUERYSETW = zeroed();
        qs.dwSize = size_of::<WSAQUERYSETW>() as u32;
        qs.lpszServiceInstanceName = reg.service_name.as_mut_ptr();
        qs.lpServiceClassId = &mut reg.guid;
        qs.lpszComment = reg.service_comment.as_mut_ptr();
        qs.dwNameSpace = NS_BTH;
        qs.dwNumberOfCsAddrs = 1;
        qs.lpcsaBuffer = &mut reg.csaddr;
        WSASetServiceW(&qs, RNRSERVICE_REGISTER, 0)
    };

    if ret == SOCKET_ERROR {
        let code = unsafe { WSAGetLastError() };
        return Err(format!("注册蓝牙 SDP 服务失败 (WSA={})", code));
    }

    Ok(reg)
}

fn handle_client(
    sock: SOCKET,
    stop: &Arc<AtomicBool>,
    on_event: &Arc<dyn Fn(ServerEvent) + Send + Sync>,
) {
    let mut buf = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::with_capacity(4096);
    const MAX_LINE_BYTES: usize = 64 * 1024;

    while !stop.load(Ordering::Relaxed) {
        let n = unsafe { recv(sock, buf.as_mut_ptr(), buf.len() as i32, 0) };
        if n <= 0 {
            break;
        }
        pending.extend_from_slice(&buf[..n as usize]);
        if pending.len() > MAX_LINE_BYTES {
            pending.clear();
            let _ = push_to_phone(&OutgoingPacket::err(0, "packet too large"));
            continue;
        }

        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp = dispatch_line(trimmed, on_event);
            if !push_to_phone(&resp) {
                return;
            }
        }
    }
}

fn dispatch_line(
    line: &str,
    on_event: &Arc<dyn Fn(ServerEvent) + Send + Sync>,
) -> OutgoingPacket {
    let pkt: IncomingPacket = match serde_json::from_str(line) {
        Ok(p) => p,
        Err(e) => return OutgoingPacket::err(0, format!("invalid json: {}", e)),
    };

    match pkt.msg_type.as_str() {
        "hello" => {
            let _info: Result<HelloPayload, _> = serde_json::from_value(pkt.payload);
            OutgoingPacket::hello_ack(pkt.id)
        }
        "ping" => OutgoingPacket::pong(pkt.id),
        "text" => match serde_json::from_value::<TextPayload>(pkt.payload) {
            Ok(tp) => {
                let char_count = tp.text.chars().count();
                match input::type_text(&tp.text, tp.mode) {
                    Ok(()) => {
                        on_event(ServerEvent::TextTyped(char_count));
                        OutgoingPacket::ack(pkt.id)
                    }
                    Err(e) => OutgoingPacket::err(pkt.id, e),
                }
            }
            Err(e) => OutgoingPacket::err(pkt.id, format!("bad text payload: {}", e)),
        },
        "clipboard_set" => match serde_json::from_value::<ClipboardPayload>(pkt.payload) {
            Ok(cp) => match input::set_clipboard_only(&cp.text) {
                Ok(()) => OutgoingPacket::ack(pkt.id),
                Err(e) => OutgoingPacket::err(pkt.id, e),
            },
            Err(e) => OutgoingPacket::err(pkt.id, format!("bad clipboard payload: {}", e)),
        },
        other => OutgoingPacket::err(pkt.id, format!("unknown type: {}", other)),
    }
}

fn send_packet_raw(sock: SOCKET, pkt: &OutgoingPacket) -> Result<(), ()> {
    let line = pkt.to_line();
    let bytes = line.as_bytes();
    let mut offset = 0usize;
    while offset < bytes.len() {
        let sent = unsafe {
            send(
                sock,
                bytes[offset..].as_ptr(),
                (bytes.len() - offset) as i32,
                0,
            )
        };
        if sent <= 0 {
            return Err(());
        }
        offset += sent as usize;
    }
    Ok(())
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn format_bt_addr(addr: u64) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        (addr >> 40) & 0xFF,
        (addr >> 32) & 0xFF,
        (addr >> 24) & 0xFF,
        (addr >> 16) & 0xFF,
        (addr >> 8) & 0xFF,
        addr & 0xFF,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sockaddr_bth_size_matches_win32() {
        assert_eq!(size_of::<SockAddrBth>(), 30);
    }
}
