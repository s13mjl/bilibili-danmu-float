//! B 站 HTTP 接口访问（房间信息、弹幕服务器、WBI 密钥）。
//!
//! 房间信息、弹幕服务器地址、WBI 混淆密钥的获取（带 WBI 签名）。

use crate::wbi;
use serde_json::Value;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 访问弹幕服务器 / WBI 接口时使用的 UA。
pub const UA_CHROME: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
/// 访问房间接口时使用的 UA。
pub const UA_SIMPLE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

/// 直播间信息。
#[derive(Debug, Clone, Default)]
pub struct RoomInfo {
    pub room_id: String,
    pub title: String,
    pub live_status: i64,
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .build();
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .tls_config(tls)
        .build();
    config.into()
}

fn http_get(url: &str, headers: &[(&str, &str)], timeout_secs: u64) -> Result<String, String> {
    let agent = agent(timeout_secs);
    let mut req = agent.get(url);
    for (key, value) in headers {
        req = req.header(*key, *value);
    }
    let response = req.call().map_err(|e| e.to_string())?;
    response
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// WBI 混淆密钥缓存（进程内共享，缓存 1 小时）。
static WBI_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(String, Instant)>>> =
    std::sync::OnceLock::new();

/// 获取 WBI 混淆密钥，失败返回 `None`。
pub fn get_wbi_mixin_key(cookie: &str) -> Option<String> {
    let cache = WBI_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    {
        let guard = cache.lock().unwrap();
        if let Some((key, at)) = guard.as_ref() {
            if at.elapsed().as_secs() < 3600 {
                return Some(key.clone());
            }
        }
    }

    let key = fetch_wbi_mixin_key(cookie)?;
    let mut guard = cache.lock().unwrap();
    *guard = Some((key.clone(), Instant::now()));
    Some(key)
}

fn fetch_wbi_mixin_key(cookie: &str) -> Option<String> {
    let url = "https://api.bilibili.com/x/web-interface/nav";
    let body = http_get(
        url,
        &[("User-Agent", UA_CHROME), ("Cookie", cookie)],
        10,
    )
    .ok()?;

    let data: Value = serde_json::from_str(&body).ok()?;
    let img_url = data
        .get("data")?
        .get("wbi_img")?
        .get("img_url")?
        .as_str()?;
    let sub_url = data
        .get("data")?
        .get("wbi_img")?
        .get("sub_url")?
        .as_str()?;

    let img_key = img_url.rsplit('/').next()?.split('.').next()?;
    let sub_key = sub_url.rsplit('/').next()?.split('.').next()?;
    if img_key.is_empty() || sub_key.is_empty() {
        return None;
    }
    wbi::mixin_key(img_key, sub_key)
}

/// 获取弹幕服务器信息（带 WBI 签名）。
///
/// 成功返回 `data` 对象，失败返回 `None`。
pub fn get_danmu_info(room_id: &str, cookie: &str) -> Option<Value> {
    let base_params = vec![
        ("id".to_string(), room_id.to_string()),
        ("type".to_string(), "0".to_string()),
    ];

    let signed = match get_wbi_mixin_key(cookie) {
        Some(mixin) => wbi::sign_params(&base_params, &mixin, unix_now()),
        None => {
            // 签名失败时直接返回原参数（没有 wts / w_rid）
            base_params
        }
    };

    let query = wbi::build_query(&signed);
    let url = format!(
        "https://api.live.bilibili.com/xlive/web-room/v1/index/getDanmuInfo?{}",
        query
    );

    let referer = format!("https://live.bilibili.com/{}", room_id);
    let mut headers: Vec<(&str, &str)> = vec![
        ("User-Agent", UA_CHROME),
        ("Referer", referer.as_str()),
        ("Origin", "https://live.bilibili.com"),
        ("Accept", "application/json"),
    ];
    if !cookie.is_empty() {
        headers.push(("Cookie", cookie));
    }

    let body = http_get(&url, &headers, 10).ok()?;
    let data: Value = serde_json::from_str(&body).ok()?;

    if data.get("code").and_then(Value::as_i64) == Some(0) {
        data.get("data").cloned()
    } else {
        None
    }
}

/// 获取直播间信息（room_init + get_info），对应 `danmu_float.py` 的实现。
pub fn get_room_info(room_id: &str) -> RoomInfo {
    let fallback_title = format!("直播间 {}", room_id);

    let url = format!(
        "https://api.live.bilibili.com/room/v1/Room/room_init?id={}",
        room_id
    );
    let body = http_get(
        &url,
        &[
            ("User-Agent", UA_SIMPLE),
            ("Referer", "https://live.bilibili.com"),
        ],
        5,
    );
    let body = match body {
        Ok(b) => b,
        Err(_) => {
            return RoomInfo {
                room_id: room_id.to_string(),
                title: fallback_title,
                live_status: 0,
            }
        }
    };

    let data: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => {
            return RoomInfo {
                room_id: room_id.to_string(),
                title: fallback_title,
                live_status: 0,
            }
        }
    };

    if data.get("code").and_then(Value::as_i64) != Some(0) {
        return RoomInfo {
            room_id: room_id.to_string(),
            title: fallback_title,
            live_status: 0,
        };
    }

    let room_data = data.get("data").cloned().unwrap_or(Value::Null);
    let real_room_id = match room_data.get("room_id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => room_id.to_string(),
    };

    let url2 = format!(
        "https://api.live.bilibili.com/room/v1/Room/get_info?room_id={}",
        room_id
    );
    let info = http_get(
        &url2,
        &[
            ("User-Agent", UA_SIMPLE),
            ("Referer", "https://live.bilibili.com"),
        ],
        5,
    )
    .ok()
    .and_then(|b| serde_json::from_str::<Value>(&b).ok())
    .filter(|v| v.get("code").and_then(Value::as_i64) == Some(0))
    .and_then(|v| v.get("data").cloned());

    match info {
        Some(info_data) => RoomInfo {
            room_id: real_room_id,
            title: info_data
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_title)
                .to_string(),
            live_status: info_data
                .get("live_status")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        },
        None => RoomInfo {
            room_id: real_room_id,
            title: fallback_title,
            live_status: room_data
                .get("live_status")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        },
    }
}

/// 只调用 get_info，返回原始数据（对应 `main.py` 的实现）。
pub fn get_room_info_raw(room_id: &str) -> Option<Value> {
    let url = format!(
        "https://api.live.bilibili.com/room/v1/Room/get_info?room_id={}",
        room_id
    );
    let body = http_get(
        &url,
        &[
            ("User-Agent", UA_SIMPLE),
            ("Referer", "https://live.bilibili.com"),
        ],
        5,
    )
    .ok()?;
    let data: Value = serde_json::from_str(&body).ok()?;
    if data.get("code").and_then(Value::as_i64) == Some(0) {
        data.get("data").cloned()
    } else {
        None
    }
}

/// 当前 Unix 时间戳（秒）。
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
