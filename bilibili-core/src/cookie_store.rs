//! 登录 cookie 的本地持久化。
//!
//! 登录成功后把 cookie 存下来，下次启动直接复用，不必再开浏览器扫码。
//! 文件放在 `%LOCALAPPDATA%\bilibili-danmu\cookie.txt`（当前用户可读）。

use std::path::PathBuf;

/// cookie 文件名。
const FILE_NAME: &str = "cookie.txt";

/// cookie 文件路径。
pub fn cookie_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base)
        .join("bilibili-danmu")
        .join(FILE_NAME)
}

/// 保存 cookie。
pub fn save_cookie(cookie: &str) -> Result<(), String> {
    let path = cookie_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {}", e))?;
    }
    std::fs::write(&path, cookie).map_err(|e| format!("写入 cookie 失败: {}", e))
}

/// 读取已保存的 cookie；没有或内容为空时返回 `None`。
pub fn load_cookie() -> Option<String> {
    let path = cookie_path();
    let content = std::fs::read_to_string(path).ok()?;
    let cookie = content.trim().to_string();
    if cookie.is_empty() {
        None
    } else {
        Some(cookie)
    }
}

/// 删除已保存的 cookie。
pub fn clear_cookie() {
    let _ = std::fs::remove_file(cookie_path());
}

/// cookie 是否还有效（至少要有 SESSDATA 与 DedeUserID）。
pub fn is_usable(cookie: &str) -> bool {
    cookie.contains("SESSDATA") && cookie.contains("DedeUserID")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usability_check() {
        assert!(is_usable("SESSDATA=abc%2Cdef; DedeUserID=12345"));
        assert!(!is_usable("SESSDATA=abc"));
        assert!(!is_usable("DedeUserID=12345"));
        assert!(!is_usable(""));
    }
}
