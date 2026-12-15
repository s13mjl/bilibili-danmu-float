//! B 站 WBI 签名。
//!
//! 由 img_key + sub_key 算出混淆密钥，再对参数排序、追加 `wts` 并算出 `w_rid`。

use md5::{Digest, Md5};

/// WBI 混淆密钥的重排表。
pub const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

/// 由 img_key / sub_key 计算 32 位的混淆密钥。
///
/// key 长度不足 64 字节时返回 `None`。
pub fn mixin_key(img_key: &str, sub_key: &str) -> Option<String> {
    let raw = format!("{}{}", img_key, sub_key);
    let bytes = raw.as_bytes();
    if bytes.len() < 64 {
        return None;
    }

    let mut key = String::with_capacity(32);
    for &index in MIXIN_KEY_ENC_TAB.iter() {
        key.push(bytes[index] as char);
    }
    key.chars().take(32).collect::<String>().into()
}

/// URL 编码（percent-encoding）。
///
/// 字母、数字和 `_.-~` 原样保留，其余按 UTF-8 字节转成 `%XX`（大写十六进制）。
pub fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        let c = byte as char;
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", byte));
        }
    }
    out
}

/// 计算 MD5 十六进制摘要（小写）。
pub fn md5_hex(data: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for byte in digest {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

/// 给参数追加 `wts` 与 `w_rid`，返回带签名的参数列表。
///
/// 原参数顺序保持不变，末尾依次追加 `wts`、`w_rid`。
pub fn sign_params(
    params: &[(String, String)],
    mixin_key: &str,
    wts: u64,
) -> Vec<(String, String)> {
    let mut signed: Vec<(String, String)> = params.to_vec();
    signed.push(("wts".to_string(), wts.to_string()));

    // 按 key 升序参与签名计算
    let mut sorted = signed.clone();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let query = sorted
        .iter()
        .map(|(k, v)| format!("{}={}", k, quote(v)))
        .collect::<Vec<_>>()
        .join("&");

    let w_rid = md5_hex(format!("{}{}", query, mixin_key).as_bytes());
    signed.push(("w_rid".to_string(), w_rid));
    signed
}

/// 用给定参数与签名拼出 query string（保持参数列表顺序）。
pub fn build_query(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", k, quote(v)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixin_key_follows_table() {
        let img = "7cd084941338484aae1ad9425b84077c";
        let sub = "4932caff0ff746eab6f01bf08b70ac45";
        let key = mixin_key(img, sub).unwrap();
        assert_eq!(key.len(), 32);
        // 按重排表逐字符取出的期望结果
        let expected: String = MIXIN_KEY_ENC_TAB
            .iter()
            .map(|&i| format!("{}{}", img, sub).chars().nth(i).unwrap())
            .collect();
        assert_eq!(key, expected.chars().take(32).collect::<String>());
    }

    #[test]
    fn quote_encoding_examples() {
        assert_eq!(quote("123456"), "123456");
        assert_eq!(quote("a b"), "a%20b");
        assert_eq!(quote("a/b?c=d&e"), "a%2Fb%3Fc%3Dd%26e");
        assert_eq!(quote("~-._"), "~-._");
        assert_eq!(quote("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn sign_params_appends_wts_and_wrid() {
        let params = vec![
            ("id".to_string(), "123456".to_string()),
            ("type".to_string(), "0".to_string()),
        ];
        let signed = sign_params(&params, "mixinkey", 1700000000);
        assert_eq!(signed.len(), 4);
        assert_eq!(signed[0].0, "id");
        assert_eq!(signed[2].0, "wts");
        assert_eq!(signed[2].1, "1700000000");
        assert_eq!(signed[3].0, "w_rid");
        assert_eq!(signed[3].1.len(), 32);
    }
}
