//! Win32 GDI 自绘 UI 组件库。
//!
//! - [`canvas`]：逐像素 alpha 的自绘画布（圆角矩形、圆形、边框）。
//! - [`text`]：基于 GDI 的文本渲染与度量（支持中文与 emoji 分段）。
//! - [`window`]：分层无边框窗口框架（拖动、缩放、快捷键、定时器）。
//! - [`tray`]：系统托盘图标、右键菜单与气泡提示。
//! - [`icons`]：粉红圆角方块 + 白色 "B" 的应用图标。
//! - [`theme`]：配色与尺寸常量。

pub mod buttons;
pub mod canvas;
pub mod clipboard;
pub mod icons;
pub mod text;
pub mod text_input;
pub mod theme;
pub mod tray;
pub mod window;

pub use canvas::{Canvas, Color};
pub use text::{FontSpec, TextRenderer};
pub use text_input::TextInput;
pub use tray::{ContextMenu, TrayIcon};
pub use window::{
    run_message_loop, Delegate, InputContext, MouseAction, PaintContext, Window, WindowOptions,
};
