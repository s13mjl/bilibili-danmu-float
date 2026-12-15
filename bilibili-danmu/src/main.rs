//! 哔哩哔哩弹幕悬浮窗（Win32 GDI 自绘）。
//!
//! 流程：Edge 扫码登录 → 输入直播间 → 弹幕悬浮窗。
//!
//! GUI 子系统：不弹控制台黑框（否则双击 exe 会闪一个黑窗口，
//! 而且鼠标移到那个黑框上会变成「加载中」的沙漏光标）。

#![windows_subsystem = "windows"]

mod app;
mod float_window;
mod login_dialog;
mod manual_cookie;
mod room_dialog;

fn main() {
    app::run();
}
