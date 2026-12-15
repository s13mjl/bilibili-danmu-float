//! 直播间号解析与 cookie 处理。
//!
//! 房间号提取、cookie 列表与字符串互转、登录态判断。

use regex::Regex;
use std::sync::OnceLock;

/// 从用户输入里提取房间号。
///
/// 规则：
/// 1. 先按 `live\.bilibili\.com[/:]?(\d+)` 匹配；
/// 2. 否则纯数字直接当房间号；
/// 3. 都不是则返回 `None`。
pub fn extract_room_id(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    if let Some(caps) = room_url_regex().captures(text) {
        if let Some(m) = caps.get(1) {
            return Some(m.as_str().to_string());
        }
    }

    if is_digits(text) {
        return Some(text.to_string());
    }

    None
}

fn room_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"live\.bilibili\.com[/:]?(\d+)").unwrap())
}

/// 按 Unicode 数值判断：全角数字等也算数字。
fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_numeric())
}

/// 从 cookie 串里解析 DedeUserID。
pub fn parse_uid_from_cookie(cookie: &str) -> u64 {
    if cookie.is_empty() {
        return 0;
    }
    let re = uid_regex();
    match re.captures(cookie) {
        Some(caps) => caps
            .get(1)
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .unwrap_or_default(),
        None => 0,
    }
}

fn uid_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)DedeUserID(?:=|%3D)\s*([^;\s]+)").unwrap())
}

/// cookie 列表 -> 浏览器 cookie 串。
pub fn cookies_to_string(cookies: &[Cookie]) -> String {
    cookies
        .iter()
        .filter(|c| !c.name.is_empty() && !c.value.is_empty())
        .map(|c| format!("{}={}", c.name, c.value))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 是否已经扫码登录成功（出现有效的 SESSDATA）。
pub fn check_login_done(cookies: &[Cookie]) -> bool {
    cookies
        .iter()
        .any(|c| c.name == "SESSDATA" && c.value.len() > 5)
}

/// 从 cookie 列表里取 DedeUserID。
pub fn uid_from_cookies(cookies: &[Cookie]) -> u64 {
    for c in cookies {
        if c.name == "DedeUserID" {
            if let Ok(uid) = c.value.parse::<u64>() {
                return uid;
            }
        }
    }
    0
}

/// 一个浏览器 cookie。
#[derive(Debug, Clone, Default)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
}

impl Cookie {
    pub fn new(name: &str, value: &str, domain: &str) -> Self {
        Cookie {
            name: name.to_string(),
            value: value.to_string(),
            domain: domain.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_room_id_from_url() {
        assert_eq!(
            extract_room_id("https://live.bilibili.com/123456").as_deref(),
            Some("123456")
        );
        assert_eq!(
            extract_room_id("live.bilibili.com/123456").as_deref(),
            Some("123456")
        );
        assert_eq!(
            extract_room_id("live.bilibili.com:123456").as_deref(),
            Some("123456")
        );
    }

    #[test]
    fn extracts_room_id_from_digits() {
        assert_eq!(extract_room_id("  123456 ").as_deref(), Some("123456"));
    }

    #[test]
    fn rejects_invalid_input() {
        assert_eq!(extract_room_id(""), None);
        assert_eq!(extract_room_id("hello"), None);
    }

    #[test]
    fn parses_uid_from_cookie() {
        let cookie = "SESSDATA=abc; DedeUserID=12345; bili_jct=xyz";
        assert_eq!(parse_uid_from_cookie(cookie), 12345);
        assert_eq!(parse_uid_from_cookie("SESSDATA=abc"), 0);
        assert_eq!(parse_uid_from_cookie(""), 0);
    }

    #[test]
    fn builds_cookie_string() {
        let cookies = vec![
            Cookie::new("SESSDATA", "abc%2Cdef", ".bilibili.com"),
            Cookie::new("DedeUserID", "12345", ".bilibili.com"),
            Cookie::new("empty", "", ".bilibili.com"),
        ];
        assert_eq!(
            cookies_to_string(&cookies),
            "SESSDATA=abc%2Cdef; DedeUserID=12345"
        );
        assert!(check_login_done(&cookies));
        assert_eq!(uid_from_cookies(&cookies), 12345);

        // SESSDATA 太短视为未登录（长度要大于 5）
        let short = vec![Cookie::new("SESSDATA", "abc", ".bilibili.com")];
        assert!(!check_login_done(&short));
    }
}
