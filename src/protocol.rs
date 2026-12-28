use serde::{Deserialize, Serialize};

/// 协议版本号（用于向后兼容扩展）
pub const PROTOCOL_VERSION: u32 = 1;

/// 乐触伴侣专属蓝牙 SPP Service UUID：7b8f9c20-4d3e-4a1b-9e6f-2c5d8a1f3b40
#[allow(dead_code)]
pub const SERVICE_UUID_STR: &str = "7b8f9c20-4d3e-4a1b-9e6f-2c5d8a1f3b40";

/// 服务端支持的扩展能力清单（握手时告知手机端）
pub const CAPABILITIES: &[&str] = &[
    "text",
    "clipboard_set",
    "clipboard_sync",
    "active_app",
    "ping",
];

/// 文本上屏模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputMode {
    /// 默认：跟随 PC 端托盘/面板设置
    Auto,
    /// 强制 Win32 SendInput(KEYEVENTF_UNICODE) 直接注入
    Unicode,
    /// 强制剪贴板 + Ctrl+V 粘贴（自动备份与恢复原剪贴板）
    Clipboard,
}

impl Default for InputMode {
    fn default() -> Self {
        InputMode::Auto
    }
}

/// 手机端 → PC 端请求包（NDJSON，每行一条 UTF-8 JSON）
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct IncomingPacket {
    #[serde(default = "default_version")]
    pub v: u32,
    #[serde(rename = "type")]
    pub msg_type: String,
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub payload: serde_json::Value,
}

fn default_version() -> u32 {
    PROTOCOL_VERSION
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct HelloPayload {
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Deserialize)]
pub struct TextPayload {
    pub text: String,
    #[serde(default)]
    pub mode: InputMode,
}

#[derive(Debug, Deserialize)]
pub struct ClipboardPayload {
    pub text: String,
}

/// PC 端 → 手机端响应或主动推送包（NDJSON）
#[derive(Debug, Serialize)]
pub struct OutgoingPacket {
    pub v: u32,
    #[serde(rename = "type")]
    pub msg_type: &'static str,
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

impl OutgoingPacket {
    pub fn hello_ack(id: u64) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            msg_type: "hello_ack",
            id,
            ok: true,
            error: None,
            payload: Some(serde_json::json!({
                "server": "lechu-server",
                "version": env!("CARGO_PKG_VERSION"),
                "capabilities": CAPABILITIES,
            })),
        }
    }

    pub fn pong(id: u64) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            msg_type: "pong",
            id,
            ok: true,
            error: None,
            payload: None,
        }
    }

    pub fn ack(id: u64) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            msg_type: "ack",
            id,
            ok: true,
            error: None,
            payload: None,
        }
    }

    pub fn err(id: u64, msg: impl Into<String>) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            msg_type: "ack",
            id,
            ok: false,
            error: Some(msg.into()),
            payload: None,
        }
    }

    pub fn clipboard_sync(text: String) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            msg_type: "clipboard_sync",
            id: 0,
            ok: true,
            error: None,
            payload: Some(serde_json::json!({ "text": text })),
        }
    }

    pub fn active_app(process: String, title: String) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            msg_type: "active_app",
            id: 0,
            ok: true,
            error: None,
            payload: Some(serde_json::json!({
                "process": process,
                "title": title,
            })),
        }
    }

    pub fn to_line(&self) -> String {
        let mut s = serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"v":1,"type":"ack","id":0,"ok":false,"error":"serialize"}"#.to_string()
        });
        s.push('\n');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_text_packet() {
        let raw = r#"{"v":1,"type":"text","id":42,"payload":{"text":"你好，乐触！","mode":"auto"}}"#;
        let pkt: IncomingPacket = serde_json::from_str(raw).unwrap();
        assert_eq!(pkt.v, 1);
        assert_eq!(pkt.msg_type, "text");
        assert_eq!(pkt.id, 42);
        let p: TextPayload = serde_json::from_value(pkt.payload).unwrap();
        assert_eq!(p.text, "你好，乐触！");
        assert_eq!(p.mode, InputMode::Auto);
    }
}
