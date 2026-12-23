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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanmuInfo {
    pub username: String,
    pub text: String,
    pub color: String,
}

/// 直播间里的一条动态事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    /// 普通弹幕（含表情弹幕）。
    Danmu {
        username: String,
        text: String,
        color: String,
    },
    /// 礼物。
    Gift {
        username: String,
        gift_name: String,
        num: i64,
    },
    /// 醒目留言（Super Chat）。
    SuperChat {
        username: String,
        text: String,
        price: i64,
    },
    /// 上舰（舰长 / 提督 / 总督）。
    Guard {
        username: String,
        guard_name: String,
        num: i64,
    },
    /// 进入直播间。
    Enter { username: String },
}

/// 解析服务端下发的消息体，返回其中的直播事件。
///
/// `DANMU_MSG` 存在带后缀的变体（如 `DANMU_MSG:4:0:2:2:2:0`），按前缀匹配。
pub fn parse_message(body: &[u8]) -> Option<LiveEvent> {
    let msg: Value = serde_json::from_slice(body).ok()?;
    let cmd = msg.get("cmd")?.as_str()?;

    if cmd.starts_with("DANMU_MSG") {
        return parse_danmu(&msg);
    }

    match cmd {
        "SEND_GIFT" => parse_gift(&msg),
        "SUPER_CHAT_MESSAGE" => parse_super_chat(&msg),
        "GUARD_BUY" => parse_guard(&msg),
        "INTERACT_WORD" => parse_enter(&msg),
        _ => None,
    }
}

/// 解析服务端下发的消息体，返回其中的弹幕（若有）。
pub fn parse_danmu_message(body: &[u8]) -> Option<DanmuInfo> {
    match parse_message(body)? {
        LiveEvent::Danmu {
            username,
            text,
            color,
        } => Some(DanmuInfo {
            username,
            text,
            color,
        }),
        _ => None,
    }
}

fn parse_danmu(msg: &Value) -> Option<LiveEvent> {
    let info = msg.get("info")?.as_array()?;
    if info.len() <= 2 {
        return None;
    }

    let user_info = info.get(2)?.as_array()?;
    let username = match user_info.get(1).and_then(Value::as_str) {
        Some(name) => name.to_string(),
        None => "未知".to_string(),
    };

    // info[0][13] 非空表示这是一条表情弹幕（emoticon 对象或字符串）
    let is_emoji = info
        .first()
        .and_then(Value::as_array)
        .and_then(|meta| meta.get(13))
        .map(|v| match v {
            Value::Object(map) => !map.is_empty(),
            Value::String(s) => !s.trim().is_empty(),
            _ => false,
        })
        .unwrap_or(false);

    let text = match info.get(1) {
        Some(Value::String(s)) => s.clone(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    };

    // 表情弹幕的文本可能为空：至少显示占位，不能变成空卡片 / 整条丢弃
    let text = if text.trim().is_empty() {
        if is_emoji {
            "[表情]".to_string()
        } else {
            return None;
        }
    } else {
        text
    };

    // user_info[0] 是整数时取 #%06x 当颜色，否则用默认 #00a1d6
    let color = match user_info.first() {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => {
            format!("#{:06x}", n.as_i64().unwrap_or(0))
        }
        _ => "#00a1d6".to_string(),
    };

    Some(LiveEvent::Danmu {
        username,
        text,
        color,
    })
}

fn parse_gift(msg: &Value) -> Option<LiveEvent> {
    let data = msg.get("data")?;
    let username = data.get("uname")?.as_str()?.to_string();
    let gift_name = data.get("giftName")?.as_str()?.to_string();
    let num = data.get("num").and_then(Value::as_i64).unwrap_or(1);
    Some(LiveEvent::Gift {
        username,
        gift_name,
        num,
    })
}

fn parse_super_chat(msg: &Value) -> Option<LiveEvent> {
    let data = msg.get("data")?;
    let username = data
        .get("user_info")
        .and_then(|u| u.get("uname"))
        .and_then(Value::as_str)?
        .to_string();
    let text = data
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let price = data.get("price").and_then(Value::as_i64).unwrap_or(0);
    Some(LiveEvent::SuperChat {
        username,
        text,
        price,
    })
}

fn parse_guard(msg: &Value) -> Option<LiveEvent> {
    let data = msg.get("data")?;
    let username = data.get("username")?.as_str()?.to_string();
    let guard_name = data.get("gift_name")?.as_str()?.to_string();
    let num = data.get("num").and_then(Value::as_i64).unwrap_or(1);
    Some(LiveEvent::Guard {
        username,
        guard_name,
        num,
    })
}

fn parse_enter(msg: &Value) -> Option<LiveEvent> {
    let data = msg.get("data")?;
    // msg_type == 1 表示「进入直播间」
    if let Some(kind) = data.get("msg_type").and_then(Value::as_i64) {
        if kind != 1 {
            return None;
        }
    }
    let username = data.get("uname")?.as_str()?.to_string();
    Some(LiveEvent::Enter { username })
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

    /// 真实抓包样本：普通文字弹幕（info[0][13] 为空对象表示非表情）。
    const SAMPLE_DANMU: &str = r#"{"cmd":"DANMU_MSG","info":[[0,1,25,16777215,1700000000000,0,0,"abc",0,0,0,"",0,{}, {"ts":1700000000,"ct":"ABC"}],"这是一条普通弹幕",[12345,"观众甲",0,0,0,10000,1,""],["user-face",0,0,0,0],["",0,"",0,0,1000,0,0,0,0,0],["",""],0,0,null,{"ts":1700000000,"ct":"ABC"}],"dm_v2":""}"#;

    /// 真实抓包样本：带后缀变体的 DANMU_MSG。
    const SAMPLE_DANMU_SUFFIX: &str = r#"{"cmd":"DANMU_MSG:4:0:2:2:2:0","info":[[0,1,25,16777215,1700000000000,0,0,"abc",0,0,0,"",0,{}, {}],"带后缀的弹幕",[67890,"观众乙",0,0,0,10000,1,""],["user-face"],["",0,"",0,0,1000,0,0,0,0,0],["",""],0,0,null,{"ts":1700000001,"ct":"ABC"}],"dm_v2":""}"#;

    /// 真实抓包样本：表情弹幕（info[1] 为空，info[0][13] 带 emoticon 信息）。
    const SAMPLE_EMOJI_DANMU: &str = r#"{"cmd":"DANMU_MSG","info":[[0,1,25,16777215,1700000000000,0,0,"abc",0,0,0,"",0,{"emoticon_unique":"room_123_456","url":"https://i0.hdslb.com/bfs/emote/abc.png","width":120,"height":120}],"",[54321,"观众丙",0,0,0,10000,1,""],[""],["",0,"",0,0,1000,0,0,0,0,0],["",""],0,0,null,{"ts":1700000002,"ct":"ABC"}],"dm_v2":""}"#;

    const SAMPLE_GIFT: &str = r#"{"cmd":"SEND_GIFT","data":{"giftName":"辣条","num":5,"uname":"土豪甲","coin_type":"gold","total_coin":500,"uid":10001}}"#;

    const SAMPLE_SUPER_CHAT: &str = r#"{"cmd":"SUPER_CHAT_MESSAGE","data":{"id":123456,"message":"主播加油！","price":30,"time":60,"user_info":{"uname":"老板乙","face":"https://i0.hdslb.com/bfs/face/abc.jpg"}}}"#;

    const SAMPLE_GUARD: &str = r#"{"cmd":"GUARD_BUY","data":{"username":"舰长丙","gift_name":"舰长","num":1,"price":198000,"uid":10003,"guard_level":3}}"#;

    const SAMPLE_ENTER: &str = r#"{"cmd":"INTERACT_WORD","data":{"uid":10004,"uname":"路人丁","msg_type":1,"timestamp":1700000005}}"#;

    #[test]
    fn parses_real_danmu_sample() {
        let event = parse_message(SAMPLE_DANMU.as_bytes()).expect("danmu");
        match event {
            LiveEvent::Danmu {
                username,
                text,
                color,
            } => {
                assert_eq!(username, "观众甲");
                assert_eq!(text, "这是一条普通弹幕");
                assert_eq!(color, "#003039");
            }
            other => panic!("应解析为弹幕，实际: {:?}", other),
        }
    }

    #[test]
    fn parses_suffixed_danmu_cmd() {
        let parsed =
            parse_danmu_message(SAMPLE_DANMU_SUFFIX.as_bytes()).expect("带后缀的弹幕应能解析");
        assert_eq!(parsed.username, "观众乙");
        assert_eq!(parsed.text, "带后缀的弹幕");
    }

    #[test]
    fn emoji_danmu_with_empty_text_is_not_dropped() {
        let parsed =
            parse_danmu_message(SAMPLE_EMOJI_DANMU.as_bytes()).expect("表情弹幕不应被丢弃");
        assert_eq!(parsed.username, "观众丙");
        assert_eq!(parsed.text, "[表情]");
    }

    #[test]
    fn parses_gift_super_chat_guard_and_enter() {
        assert_eq!(
            parse_message(SAMPLE_GIFT.as_bytes()),
            Some(LiveEvent::Gift {
                username: "土豪甲".to_string(),
                gift_name: "辣条".to_string(),
                num: 5,
            })
        );
        assert_eq!(
            parse_message(SAMPLE_SUPER_CHAT.as_bytes()),
            Some(LiveEvent::SuperChat {
                username: "老板乙".to_string(),
                text: "主播加油！".to_string(),
                price: 30,
            })
        );
        assert_eq!(
            parse_message(SAMPLE_GUARD.as_bytes()),
            Some(LiveEvent::Guard {
                username: "舰长丙".to_string(),
                guard_name: "舰长".to_string(),
                num: 1,
            })
        );
        assert_eq!(
            parse_message(SAMPLE_ENTER.as_bytes()),
            Some(LiveEvent::Enter {
                username: "路人丁".to_string(),
            })
        );
    }

    #[test]
    fn unknown_cmd_is_ignored() {
        let raw = br#"{"cmd":"ONLINE_RANK_COUNT","data":{"count":10}}"#;
        assert!(parse_message(raw).is_none());
    }
}
