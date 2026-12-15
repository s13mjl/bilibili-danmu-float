//! 运行日志。
//!
//! 窗口程序是 GUI 子系统（`#![windows_subsystem = "windows"]`），启动时不会
//! 弹控制台黑框，也就没有 stdout 可用，所以日志统一写文件。
//! 文件放在 exe 同目录（找不到就退回当前目录），文件名 `edge_login.log`。

use std::io::Write;
use std::path::PathBuf;

/// 日志文件名。
pub const LOG_FILE: &str = "edge_login.log";

/// 日志文件路径：放在 exe 同目录（找不到就退回当前目录）。
pub fn log_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(LOG_FILE)))
        .unwrap_or_else(|| PathBuf::from(LOG_FILE))
}

/// 写一行日志（同时尝试写文件）。
pub fn log(msg: &str) {
    let line = format!("[bilibili] {}", msg);
    // GUI 子系统下 stdout 可能不存在，写失败无所谓，忽略即可。
    println!("{}", line);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = writeln!(file, "{}", line);
    }
}
