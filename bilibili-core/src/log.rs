//! 运行日志。
//!
//! 窗口程序是 GUI 子系统（`#![windows_subsystem = "windows"]`），启动时不会
//! 弹控制台黑框，也就没有 stdout 可用，所以日志统一写文件。
//! 文件放在 `%LOCALAPPDATA%\bilibili-danmu\edge_login.log`（不依赖 exe 所在
//! 目录是否可写），每行带本地时间戳，文件超过 1 MB 自动轮转为 `edge_login.log.old`。

use std::io::Write;
use std::path::PathBuf;

/// 日志文件名。
pub const LOG_FILE: &str = "edge_login.log";
/// 单个日志文件的大小上限（1 MB），超过就轮转。
const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// 应用数据目录：`%LOCALAPPDATA%\bilibili-danmu`。
pub fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("bilibili-danmu")
}

/// 日志文件路径：放在应用数据目录下。
pub fn log_path() -> PathBuf {
    data_dir().join(LOG_FILE)
}

/// 当前本地时间，格式 `YYYY-MM-DD HH:MM:SS`。
fn timestamp_now() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;

    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// 组装一行日志（纯函数，便于测试）。
fn format_line(timestamp: &str, msg: &str) -> String {
    format!("[{}] [bilibili] {}", timestamp, msg)
}

/// 写一行日志（同时尝试写文件）。
pub fn log(msg: &str) {
    let line = format_line(&timestamp_now(), msg);
    // GUI 子系统下 stdout 可能不存在，写失败无所谓，忽略即可。
    println!("{}", line);
    let path = log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    rotate_if_needed(&path);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(file, "{}", line);
    }
}

/// 日志文件超过上限时轮转为 `.old`。
fn rotate_if_needed(path: &std::path::Path) {
    let too_big = std::fs::metadata(path)
        .map(|meta| meta.len() > MAX_LOG_BYTES)
        .unwrap_or(false);
    if !too_big {
        return;
    }
    let mut old = path.as_os_str().to_os_string();
    old.push(".old");
    let old = PathBuf::from(old);
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::rename(path, &old);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_line_has_timestamp_and_prefix() {
        let line = format_line("2026-12-24 09:30:05", "hello");
        assert_eq!(line, "[2026-12-24 09:30:05] [bilibili] hello");
    }

    #[test]
    fn log_path_is_under_app_data_dir() {
        let path = log_path();
        assert_eq!(path.file_name().unwrap(), "edge_login.log");
        assert_eq!(path.parent().unwrap(), data_dir());
        assert!(path.parent().unwrap().ends_with("bilibili-danmu"));
    }
}
