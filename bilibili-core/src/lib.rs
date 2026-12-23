//! 哔哩哔哩弹幕悬浮窗的核心逻辑层。
//!
//! 模块划分：
//!
//! | 模块 | 职责 |
//! | --- | --- |
//! | [`protocol`] | 弹幕包编解码（`make_packet` / `parse_packet`） |
//! | [`wbi`] | WBI 签名（mixin key / 参数签名） |
//! | [`api`] | 房间信息 / 弹幕服务器 / WBI 密钥接口 |
//! | [`room`] | 房间号解析 / cookie 处理 |
//! | [`edge_login`] | Edge CDP 扫码登录与取 cookie |
//! | [`danmu_client`] | WebSocket 主循环（连接 / 认证 / 心跳 / 重连） |
//! | [`json_wire`] | 接口要求的 JSON 序列化格式 |
//!
//! UI 部分在 `bilibili-ui` crate 中用 Win32 GDI 自绘。

pub mod api;
pub mod config;
pub mod cookie_store;
pub mod danmu_client;
pub mod edge_login;
pub mod json_wire;
pub mod log;
pub mod protocol;
pub mod room;
pub mod wbi;

pub use danmu_client::{DanmuClient, DanmuEvent};
pub use room::{extract_room_id, parse_uid_from_cookie};
