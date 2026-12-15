//! B 站弹幕协议数据包编解码。
//!
//! 负责把 JSON 包体封进二进制帧，以及解析收到的帧（含 zlib / brotli 压缩包体）。
//! 包结构（大端）：
//!
//! ```text
//! | 包总长 u32 | 头长度 u16 | 协议版本 u16 | 操作码 u32 | 序号 u32 | 包体 |
//! ```

use crate::json_wire;
use serde_json::Value;

/// 固定包头长度。
pub const HEADER_LEN: usize = 16;

/// 操作码：心跳。
pub const OP_HEARTBEAT: u32 = 2;
/// 操作码：服务端下发消息。
pub const OP_SERVER_MESSAGE: u32 = 5;
/// 操作码：认证请求。
pub const OP_AUTH: u32 = 7;
/// 操作码：认证响应。
pub const OP_AUTH_RESPONSE: u32 = 8;

/// 构造一个弹幕协议数据包（JSON 包体 + 16 字节包头）。
pub fn make_packet(data: &Value, operation: u32) -> Vec<u8> {
    let body = json_wire::dumps(data).into_bytes();
    let mut out = Vec::with_capacity(body.len() + HEADER_LEN);
    out.extend_from_slice(&((body.len() + HEADER_LEN) as u32).to_be_bytes());
    out.extend_from_slice(&(HEADER_LEN as u16).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // ver = 1
    out.extend_from_slice(&operation.to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes()); // seq = 1
    out.extend_from_slice(&body);
    out
}

/// 解析出一个二进制帧里的所有数据包。
///
/// 返回 `(操作码, 包体)` 列表。压缩包体（ver 2 = zlib，ver 3 = brotli）会被
/// 解压后递归解析；两种解压都失败时该包被丢弃。
pub fn parse_packet(data: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mut packets = Vec::new();
    parse_into(data, &mut packets);
    packets
}

fn parse_into(data: &[u8], out: &mut Vec<(u32, Vec<u8>)>) {
    if data.len() < HEADER_LEN {
        return;
    }

    let mut offset = 0usize;
    while offset < data.len() {
        if data.len() - offset < HEADER_LEN {
            break;
        }

        let header = &data[offset..offset + HEADER_LEN];
        let packet_len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let header_len = u16::from_be_bytes([header[4], header[5]]) as usize;
        let ver = u16::from_be_bytes([header[6], header[7]]);
        let op = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);

        if packet_len > data.len() - offset || packet_len < HEADER_LEN {
            break;
        }

        let start = (offset + header_len).min(data.len());
        let end = (offset + packet_len).min(data.len());
        let body = if start <= end { &data[start..end] } else { &[] };

        if ver == 2 || ver == 3 {
            if let Some(decoded) = decompress(body) {
                parse_into(&decoded, out);
            }
            // 解压失败：直接丢弃该包。
        } else {
            out.push((op, body.to_vec()));
        }

        offset += packet_len;
    }
}

/// 先尝试 zlib，失败再尝试 brotli。
fn decompress(body: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;

    let mut zlib_out = Vec::new();
    if flate2::read::ZlibDecoder::new(body)
        .read_to_end(&mut zlib_out)
        .is_ok()
        && !zlib_out.is_empty()
    {
        return Some(zlib_out);
    }

    let mut decoder = brotli::Decompressor::new(body, 4096);
    let mut brotli_out = Vec::new();
    if decoder.read_to_end(&mut brotli_out).is_ok() && !brotli_out.is_empty() {
        return Some(brotli_out);
    }

    None
}

/// 从一条 `DANMU_MSG` 消息里取出用户名、文本和用户颜色。
pub struct DanmuInfo {
    pub username: String,
    pub text: String,
    pub color: String,
}

/// 解析服务端下发的消息体，返回其中的弹幕（若有）。
pub fn parse_danmu_message(body: &[u8]) -> Option<DanmuInfo> {
    let msg: Value = serde_json::from_slice(body).ok()?;
    if msg.get("cmd").and_then(Value::as_str) != Some("DANMU_MSG") {
        return None;
    }

    let info = msg.get("info")?.as_array()?;
    if info.len() <= 2 {
        return None;
    }

    let user_info = info.get(2)?.as_array()?;
    let username = match user_info.get(1).and_then(Value::as_str) {
        Some(name) => name.to_string(),
        None => "未知".to_string(),
    };

    let text = match info.get(1) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };

    if text.is_empty() {
        return None;
    }

    // user_info[0] 是整数时取 #%06x 当颜色，否则用默认 #00a1d6
    let color = match user_info.first() {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => {
            format!("#{:06x}", n.as_i64().unwrap_or(0))
        }
        _ => "#00a1d6".to_string(),
    };

    Some(DanmuInfo {
        username,
        text,
        color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trip_auth_packet() {
        let data = json!({
            "uid": 0,
            "roomid": 12345,
            "protover": 3,
            "platform": "web",
            "type": 2,
            "key": "token"
        });
        let packet = make_packet(&data, OP_AUTH);
        let expected_body = "{\"uid\": 0, \"roomid\": 12345, \"protover\": 3, \"platform\": \"web\", \"type\": 2, \"key\": \"token\"}";
        assert_eq!(&packet[16..], expected_body.as_bytes());
        assert_eq!(packet.len(), 16 + expected_body.len());

        let parsed = parse_packet(&packet);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, OP_AUTH);
        let body: Value = serde_json::from_slice(&parsed[0].1).unwrap();
        assert_eq!(body["roomid"], 12345);
    }

    #[test]
    fn heartbeat_body_is_empty_object() {
        let packet = make_packet(&json!({}), OP_HEARTBEAT);
        assert_eq!(&packet[16..], b"{}");
        assert_eq!(packet.len(), 18);
    }

    #[test]
    fn truncated_input_is_ignored() {
        assert!(parse_packet(&[0u8; 10]).is_empty());
    }

    #[test]
    fn parses_danmu_message() {
        let raw = serde_json::json!({
            "cmd": "DANMU_MSG",
            "info": [
                [123, "text", [12345, "user"]],
                "hello",
                [12345, "user", "face"]
            ]
        });
        let parsed = parse_danmu_message(raw.to_string().as_bytes()).unwrap();
        assert_eq!(parsed.username, "user");
        assert_eq!(parsed.text, "hello");
        // user_info[0] 是整数时取 #%06x
        assert_eq!(parsed.color, "#003039");
    }
}
