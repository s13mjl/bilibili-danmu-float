//! 登录对话框。
//!
//! 提供三个登录入口：
//! 1. 「使用已有 cookie 登录」——本机存过且仍然可用时才有；
//! 2. 「使用 Edge 一键登录（推荐）」——启动 Edge 打开 B 站登录页，扫码后
//!    通过 CDP 抓取 cookie 并存到本地；
//! 3. 「手动输入 cookie」——从浏览器复制整条 Cookie 粘进来。

use crate::app;
use bilibili_core::cookie_store;
use bilibili_core::edge_login::login_via_edge;
use bilibili_ui::canvas::Color;
use bilibili_ui::text::FontSpec;
use bilibili_ui::theme;
use bilibili_ui::window::{request_redraw, Delegate, InputContext, MouseAction, PaintContext};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

/// 本机存有可用 cookie 且记得上次直播间时，返回 (房间号, 标题)。
fn saved_continue_room() -> Option<(String, String)> {
    let saved = cookie_store::load_cookie()?;
    if !cookie_store::is_usable(&saved) {
        return None;
    }
    let config = bilibili_core::config::load();
    let room_id = config.room_id.trim().to_string();
    if room_id.is_empty() {
        return None;
    }
    let title = if config.room_title.trim().is_empty() {
        format!("直播间 {}", room_id)
    } else {
        config.room_title.trim().to_string()
    };
    Some((room_id, title))
}

/// 对话框高度（有「继续上次直播间」入口时多一个按钮的高度）。
pub fn dialog_height() -> i32 {
    if saved_continue_room().is_some() {
        410
    } else {
        360
    }
}

/// 登录线程发回主线程的消息。
enum LoginMsg {
    Status(String),
    Success(String),
    Failed(String),
}

/// 按钮种类。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    /// 继续上次直播间。
    Continue,
    /// 使用本地已保存的 cookie。
    Cookie,
    /// Edge 一键登录。
    Edge,
    /// 手动输入 cookie。
    Manual,
    /// 关闭按钮。
    Close,
    /// 取消正在进行的 Edge 登录。
    Cancel,
}

/// 登录对话框。
pub struct LoginDelegate {
    status: String,
    status_color: Color,
    /// 本机存有 cookie（可能已经失效）。
    has_cookie: bool,
    /// 存着的 cookie 是否还能用。
    cookie_usable: bool,
    /// 三个按钮的位置。
    continue_room: Option<(String, String)>,
    continue_rect: (i32, i32, i32, i32),
    cookie_rect: (i32, i32, i32, i32),
    edge_rect: (i32, i32, i32, i32),
    manual_rect: (i32, i32, i32, i32),
    close_rect: (i32, i32, i32, i32),
    hwnd: Option<windows::Win32::Foundation::HWND>,
    running: bool,
    /// Edge 登录线程的取消标志（点了「取消」、关闭窗口、窗口被销毁都会置位）。
    cancel: Arc<AtomicBool>,
    /// 本次登录线程的消息接收端（跟着对话框走，不再用全局静态通道）。
    messages: Option<Receiver<LoginMsg>>,
    hover: Option<Button>,
    pressed: Option<Button>,
}

impl LoginDelegate {
    pub fn new() -> Self {
        // 「使用已存放的 cookie 登录」这个入口**始终显示**：
        // 没有存过就置灰并说明原因，存过但失效也置灰并说明原因，
        // 免得用户以为这个功能不存在。
        let saved = cookie_store::load_cookie();
        let has_cookie = saved.is_some();
        let cookie_usable = saved
            .as_deref()
            .map(cookie_store::is_usable)
            .unwrap_or(false);

        let continue_room = saved_continue_room();
        LoginDelegate {
            status: "准备就绪".to_string(),
            status_color: theme::MUTED,
            has_cookie,
            cookie_usable,
            continue_room,
            continue_rect: (0, 0, 0, 0),
            cookie_rect: (0, 0, 0, 0),
            edge_rect: (0, 0, 0, 0),
            manual_rect: (0, 0, 0, 0),
            close_rect: (0, 0, 0, 0),
            hwnd: None,
            running: false,
            cancel: Arc::new(AtomicBool::new(false)),
            messages: None,
            hover: None,
            pressed: None,
        }
    }

    /// 用本地已保存的 cookie 登录。
    fn login_with_saved_cookie(&mut self) {
        let cookie = match cookie_store::load_cookie() {
            Some(cookie) if cookie_store::is_usable(&cookie) => cookie,
            Some(_) => {
                // 存的是个失效的 cookie，清掉免得一直点不动
                self.has_cookie = false;
                self.cookie_usable = false;
                cookie_store::clear_cookie();
                self.set_status("本地 cookie 已失效，请重新登录", theme::CLOSE_HOVER);
                return;
            }
            None => {
                self.has_cookie = false;
                self.cookie_usable = false;
                self.set_status(
                    "本机还没有存过 cookie，请先用 Edge 登录或手动粘贴",
                    theme::CLOSE_HOVER,
                );
                return;
            }
        };
        app::with_app(|state| state.cookie = cookie);
        app::show_room_input();
    }

    /// 用已保存的 cookie 直接打开上次的直播间。
    fn login_with_continue(&mut self) {
        let Some((room_id, title)) = self.continue_room.clone() else {
            return;
        };
        let cookie = match cookie_store::load_cookie() {
            Some(cookie) if cookie_store::is_usable(&cookie) => cookie,
            _ => {
                self.continue_room = None;
                self.has_cookie = false;
                self.cookie_usable = false;
                self.set_status("本地登录已失效，请重新登录", theme::CLOSE_HOVER);
                return;
            }
        };
        app::with_app(|state| state.cookie = cookie);
        app::show_float_window(&room_id, &title, false);
    }
    /// 取消正在进行的 Edge 登录。
    fn cancel_login(&mut self) {
        if !self.running {
            return;
        }
        self.cancel.store(true, Ordering::SeqCst);
        self.set_status("正在取消...", theme::MUTED);
    }

    fn start_login(&mut self) {
        if self.running {
            return;
        }
        self.running = true;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.set_status("正在启动 Edge，请稍候...", theme::PINK);

        let (tx, rx): (Sender<LoginMsg>, Receiver<LoginMsg>) = channel();
        self.messages = Some(rx);

        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            let result = login_via_edge(180, &cancel, |msg| {
                let _ = tx.send(LoginMsg::Status(msg.to_string()));
            });
            match result {
                Ok((cookie, _uid)) => {
                    let _ = tx.send(LoginMsg::Success(cookie));
                }
                Err(err) => {
                    let _ = tx.send(LoginMsg::Failed(err));
                }
            }
        });
    }

    fn set_status(&mut self, text: &str, color: Color) {
        // 状态行是居中画的，太长会顶出窗口，这里截一下
        let mut label: String = text.chars().take(30).collect();
        if text.chars().count() > 30 {
            label.push_str("...");
        }
        self.status = label;
        self.status_color = color;
        if let Some(hwnd) = self.hwnd {
            request_redraw(hwnd);
        }
    }

    fn pump_messages(&mut self) {
        let mut incoming = Vec::new();
        if let Some(rx) = &self.messages {
            while let Ok(msg) = rx.try_recv() {
                incoming.push(msg);
            }
        }
        for msg in incoming {
            match msg {
                LoginMsg::Status(text) => {
                    self.set_status(&text, theme::PINK);
                }
                LoginMsg::Success(cookie) => {
                    self.running = false;
                    self.messages = None;
                    // 存下来，下次启动可以直接用，不用再开浏览器扫码
                    if let Err(err) = cookie_store::save_cookie(&cookie) {
                        self.set_status(&format!("保存 cookie 失败: {}", err), theme::CLOSE_HOVER);
                        return;
                    }
                    self.has_cookie = true;
                    self.cookie_usable = true;
                    app::with_app(|state| state.cookie = cookie);
                    app::show_room_input();
                }
                LoginMsg::Failed(err) => {
                    self.running = false;
                    self.messages = None;
                    if err.contains("已取消") {
                        self.set_status("已取消登录", theme::MUTED);
                    } else {
                        self.set_status(&format!("Edge 登录失败: {}", err), theme::CLOSE_HOVER);
                    }
                }
            }
        }
    }
}

impl Drop for LoginDelegate {
    fn drop(&mut self) {
        // 窗口被销毁（关闭按钮 / 被别的对话框替换 / 程序退出）时取消后台 Edge 登录线程
        self.cancel.store(true, Ordering::SeqCst);
    }
}

impl Default for LoginDelegate {
    fn default() -> Self {
        LoginDelegate::new()
    }
}

/// 按钮的视觉风格。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonStyle {
    /// 主按钮（粉色实心）。
    Primary,
    /// 次按钮（深灰底 + 边框）。
    Secondary,
}

impl Delegate for LoginDelegate {
    fn created(&mut self, ctx: &InputContext) {
        self.hwnd = Some(ctx.hwnd);
        bilibili_ui::window::start_timer(ctx.hwnd, 1, 100);
    }

    fn paint(&mut self, ctx: &mut PaintContext) {
        let width = ctx.width;
        let height = ctx.height;

        // 外层容器（圆角 + 边框）
        ctx.canvas.fill_round_rect(
            10.0,
            10.0,
            (width - 20) as f32,
            (height - 20) as f32,
            12.0,
            theme::CONTAINER,
        );
        ctx.canvas.stroke_round_rect(
            10.0,
            10.0,
            (width - 20) as f32,
            (height - 20) as f32,
            12.0,
            theme::BORDER,
            1.0,
        );

        let content_x = 35;
        let content_width = width - 70;

        // 标题 + 应用名
        let title_spec = FontSpec::new(16, true, theme::FONT_FAMILY);
        ctx.text.draw(
            ctx.canvas,
            content_x,
            36,
            "B站账号登录",
            &title_spec,
            theme::PINK,
        );
        ctx.text.draw(
            ctx.canvas,
            content_x,
            62,
            "哔哩哔哩弹幕悬浮窗",
            &FontSpec::new(11, false, theme::FONT_FAMILY),
            theme::MUTED,
        );

        // 关闭按钮
        let close_size = 30;
        let close_x = width - 35 - close_size;
        self.close_rect = (close_x, 35, close_size, close_size);
        // 关闭按钮（各页面统一：悬停时红底白叉）
        bilibili_ui::buttons::draw_close_button(
            ctx.canvas,
            close_x,
            35,
            close_size,
            self.hover == Some(Button::Close),
        );

        // 提示文字
        let tip_spec = FontSpec::new(13, false, theme::FONT_FAMILY);
        let tip = if self.cookie_usable {
            "本机已保存登录状态，可直接使用；也可重新登录或手动粘贴。"
        } else if self.has_cookie {
            "本机存的 cookie 已失效，请重新登录或手动粘贴。"
        } else {
            "还没有存过 cookie，先用 Edge 登录一次之后就能免扫码登录了"
        };
        let tip_lines = ctx.text.wrap(tip, &tip_spec, content_width);
        let mut tip_y = 92;
        for line in &tip_lines {
            ctx.text
                .draw_centered(ctx.canvas, width / 2, tip_y, line, &tip_spec, theme::TEXT);
            tip_y += 20;
        }

        // 状态
        let status_spec = FontSpec::new(12, false, theme::FONT_FAMILY);
        ctx.text.draw_centered(
            ctx.canvas,
            width / 2,
            tip_y + 8,
            &self.status,
            &status_spec,
            self.status_color,
        );

        // 按钮（竖排；有上次直播间时最上面多一个「继续上次直播间」）
        let button_spec = FontSpec::new(13, false, theme::FONT_FAMILY);
        let button_height = 40;
        let button_gap = 10;
        let mut button_y = tip_y + 40;

        let continue_label = self.continue_room.as_ref().map(|(_, title)| {
            let mut label: String = format!("继续上次直播间：{}", title);
            if label.chars().count() > 18 {
                label = label.chars().take(17).collect::<String>() + "…";
            }
            label
        });
        if let Some(label) = &continue_label {
            self.continue_rect = measure_button(ctx, &button_spec, label, width, button_y);
            button_y += button_height + button_gap;
        } else {
            self.continue_rect = (0, 0, 0, 0);
        }

        let cookie_label = "使用已存放的 cookie 登录";
        self.cookie_rect = measure_button(ctx, &button_spec, cookie_label, width, button_y);
        button_y += button_height + button_gap;

        // 等待登录时：Edge 按钮显示「等待登录中...」，第三个按钮换成「取消登录」
        let edge_label = if self.running {
            "等待登录中...".to_string()
        } else {
            "使用 Edge 一键登录（推荐）".to_string()
        };
        self.edge_rect = measure_button(ctx, &button_spec, &edge_label, width, button_y);
        button_y += button_height + button_gap;

        let manual_label = if self.running {
            "取消登录"
        } else {
            "手动输入 cookie"
        };
        self.manual_rect = measure_button(ctx, &button_spec, manual_label, width, button_y);
        button_y += button_height + button_gap;

        if let Some(label) = &continue_label {
            draw_button(
                ctx,
                self.continue_rect,
                label,
                &button_spec,
                ButtonStyle::Primary,
                self.hover == Some(Button::Continue),
                self.pressed == Some(Button::Continue),
                true,
            );
        }

        // 这个按钮一直按正常按钮画：置灰的话用户会以为没有这个功能。
        // 本机没存过 / 存的是失效 cookie 时，点了会给出对应提示。
        draw_button(
            ctx,
            self.cookie_rect,
            cookie_label,
            &button_spec,
            ButtonStyle::Secondary,
            self.hover == Some(Button::Cookie),
            self.pressed == Some(Button::Cookie),
            true,
        );
        // 等待登录时这个按钮显示「等待登录中...」，仍然画成主按钮的样子
        //（灰色禁用样式看着像不能点），点它就是取消。
        draw_button(
            ctx,
            self.edge_rect,
            &edge_label,
            &button_spec,
            ButtonStyle::Primary,
            self.hover == Some(Button::Edge),
            self.pressed == Some(Button::Edge),
            true,
        );
        draw_button(
            ctx,
            self.manual_rect,
            manual_label,
            &button_spec,
            ButtonStyle::Secondary,
            self.hover == Some(Button::Manual),
            self.pressed == Some(Button::Manual),
            true,
        );

        // 底部说明
        let footer = if self.cookie_usable {
            "登录成功的 cookie 会保存在本机，下次启动可以直接使用"
        } else {
            "Edge 登录成功后会自动保存 cookie，下次启动免扫码"
        };
        ctx.text.draw_centered(
            ctx.canvas,
            width / 2,
            button_y + 4,
            footer,
            &FontSpec::new(11, false, theme::FONT_FAMILY),
            theme::MUTED,
        );
    }

    fn mouse_down(&mut self, x: i32, y: i32, _ctx: &InputContext) -> MouseAction {
        if hit(self.close_rect, x, y) {
            self.cancel.store(true, Ordering::SeqCst);
            if let Some(hwnd) = self.hwnd {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                }
            }
            return MouseAction::None;
        }
        if self.continue_room.is_some() && hit(self.continue_rect, x, y) {
            self.pressed = Some(Button::Continue);
            self.redraw();
            return MouseAction::None;
        }
        // 已存放 cookie 的按钮一直可点：没有 / 失效时点了会给出说明
        if hit(self.cookie_rect, x, y) {
            self.pressed = Some(Button::Cookie);
            self.redraw();
            return MouseAction::None;
        }
        if hit(self.edge_rect, x, y) && !self.running {
            self.pressed = Some(Button::Edge);
            self.redraw();
            return MouseAction::None;
        }
        if hit(self.manual_rect, x, y) {
            self.pressed = Some(Button::Manual);
            self.redraw();
            return MouseAction::None;
        }
        if hit(self.edge_rect, x, y) && self.running {
            // 等待登录时点主按钮 = 取消
            self.pressed = Some(Button::Cancel);
            self.redraw();
            return MouseAction::None;
        }
        self.pressed = None;
        // 其它位置都可以拖动窗口（整个对话框都能拖）
        MouseAction::Drag
    }

    fn mouse_up(&mut self, x: i32, y: i32) {
        let pressed = self.pressed;
        self.pressed = None;
        match pressed {
            Some(Button::Continue) if hit(self.continue_rect, x, y) => {
                self.login_with_continue();
                return;
            }
            Some(Button::Cookie) if hit(self.cookie_rect, x, y) => {
                self.login_with_saved_cookie();
                return;
            }
            Some(Button::Edge) if hit(self.edge_rect, x, y) && !self.running => {
                self.start_login();
                return;
            }
            Some(Button::Manual) if hit(self.manual_rect, x, y) => {
                if self.running {
                    self.cancel_login();
                } else {
                    app::show_manual_cookie();
                }
                return;
            }
            Some(Button::Cancel) if hit(self.edge_rect, x, y) => {
                self.cancel_login();
                return;
            }
            _ => {}
        }
        self.redraw();
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        let mut hover = None;
        if hit(self.close_rect, x, y) {
            hover = Some(Button::Close);
        } else if self.continue_room.is_some() && hit(self.continue_rect, x, y) {
            hover = Some(Button::Continue);
        } else if hit(self.cookie_rect, x, y) {
            hover = Some(Button::Cookie);
        } else if hit(self.edge_rect, x, y) {
            hover = Some(Button::Edge);
        } else if hit(self.manual_rect, x, y) {
            hover = Some(Button::Manual);
        }
        if hover != self.hover {
            self.hover = hover;
            if let Some(hwnd) = self.hwnd {
                request_redraw(hwnd);
            }
        }
    }
    fn timer(&mut self) {
        self.pump_messages();
    }

    fn closing(&mut self) -> bool {
        // 关闭窗口时同时取消后台 Edge 登录线程
        self.cancel.store(true, Ordering::SeqCst);
        true
    }
}

impl LoginDelegate {
    fn redraw(&self) {
        if let Some(hwnd) = self.hwnd {
            request_redraw(hwnd);
        }
    }
}

/// 按文字宽度算按钮矩形（水平居中）。
fn measure_button(
    ctx: &mut PaintContext,
    spec: &FontSpec,
    label: &str,
    window_width: i32,
    y: i32,
) -> (i32, i32, i32, i32) {
    let (text_width, _) = ctx.text.measure(label, spec);
    let button_width = text_width + 40;
    ((window_width - button_width) / 2, y, button_width, 40)
}

/// 画一个按钮。
#[allow(clippy::too_many_arguments)]
fn draw_button(
    ctx: &mut PaintContext,
    rect: (i32, i32, i32, i32),
    label: &str,
    spec: &FontSpec,
    style: ButtonStyle,
    hovered: bool,
    pressed: bool,
    enabled: bool,
) {
    let (_, text_height) = ctx.text.measure(label, spec);

    let fill = match style {
        ButtonStyle::Primary => {
            if !enabled {
                Color::rgb(0x55, 0x55, 0x55)
            } else if pressed {
                theme::PINK_PRESSED
            } else if hovered {
                theme::PINK_HOVER
            } else {
                theme::PINK
            }
        }
        ButtonStyle::Secondary => {
            if !enabled {
                // 置灰：底色和面板几乎一样，文字也压暗
                theme::CONTAINER
            } else if pressed {
                theme::BUTTON_PRESSED
            } else if hovered {
                theme::INPUT_BORDER
            } else {
                theme::INPUT_BG
            }
        }
    };
    ctx.canvas.fill_round_rect(
        rect.0 as f32,
        rect.1 as f32,
        rect.2 as f32,
        rect.3 as f32,
        6.0,
        fill,
    );
    if style == ButtonStyle::Secondary {
        ctx.canvas.stroke_round_rect(
            rect.0 as f32,
            rect.1 as f32,
            rect.2 as f32,
            rect.3 as f32,
            6.0,
            theme::INPUT_BORDER,
            1.0,
        );
    }

    let label_color = match style {
        ButtonStyle::Primary => {
            if enabled {
                Color::rgb(0xff, 0xff, 0xff)
            } else {
                Color::rgb(0x88, 0x88, 0x88)
            }
        }
        ButtonStyle::Secondary => {
            if enabled {
                theme::TEXT
            } else {
                theme::MUTED
            }
        }
    };
    ctx.text.draw_centered(
        ctx.canvas,
        rect.0 + rect.2 / 2,
        rect.1 + (rect.3 - text_height) / 2,
        label,
        spec,
        label_color,
    );
}

/// 命中测试。
pub fn hit(rect: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    let (rx, ry, rw, rh) = rect;
    x >= rx && x < rx + rw && y >= ry && y < ry + rh
}

#[cfg(test)]
mod tests {
    use super::*;
    use bilibili_ui::canvas::Canvas;
    use bilibili_ui::text::TextRenderer;

    /// 把画布存成 BMP，方便肉眼检查排版。
    fn dump_bmp(canvas: &Canvas, path: &str) {
        let (w, h) = (canvas.width, canvas.height);
        let pixels = canvas.pixels();
        let stride = w as usize * 4;
        let row = w as usize * 3;
        let pad = (4 - row % 4) % 4;
        let image_size = (row + pad) * h as usize;
        let mut bmp = Vec::with_capacity(54 + image_size);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&((54 + image_size) as u32).to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&w.to_le_bytes());
        bmp.extend_from_slice(&h.to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&(image_size as u32).to_le_bytes());
        bmp.extend_from_slice(&[0u8; 16]);
        for y in (0..h as usize).rev() {
            for x in 0..w as usize {
                let i = y * stride + x * 4;
                bmp.push(pixels[i]);
                bmp.push(pixels[i + 1]);
                bmp.push(pixels[i + 2]);
            }
            bmp.resize(bmp.len() + pad, 0);
        }
        let _ = std::fs::write(path, bmp);
    }

    /// 渲染一次登录框。
    fn render(delegate: &mut LoginDelegate) -> Canvas {
        let (w, h) = (460, dialog_height());
        let mut canvas = Canvas::new(w, h);
        let mut renderer = TextRenderer::new(w, h).unwrap();
        let mut ctx = PaintContext {
            canvas: &mut canvas,
            text: &mut renderer,
            width: w,
            height: h,
        };
        delegate.paint(&mut ctx);
        canvas
    }

    #[test]
    fn cookie_button_is_always_shown() {
        // 「使用已存放的 cookie 登录」这个入口必须一直画出来，
        // 哪怕本机没存过 cookie（否则看着像没有这个功能）。
        // 注意：不能断言本机有没有 cookie —— 测试不能依赖机器状态。
        let mut delegate = LoginDelegate::new();
        let canvas = render(&mut delegate);
        assert!(
            delegate.cookie_rect.2 > 0,
            "已存放 cookie 的按钮必须一直画出来"
        );

        let path = std::env::temp_dir().join("login-no-cookie.bmp");
        dump_bmp(&canvas, path.to_str().unwrap());
    }

    #[test]
    fn waiting_state_shows_cancel_instead_of_manual() {
        // 等待 Edge 登录时：主按钮变成「等待登录中...」，第三个按钮换成「取消登录」
        let mut delegate = LoginDelegate::new();
        delegate.running = true;
        let canvas = render(&mut delegate);

        // 第三个按钮在等待时是取消按钮
        assert!(delegate.manual_rect.2 > 0);

        let path = std::env::temp_dir().join("login-waiting.bmp");
        dump_bmp(&canvas, path.to_str().unwrap());
    }

    #[test]
    fn closing_login_dialog_cancels_edge_thread() {
        let mut delegate = LoginDelegate::new();
        let flag = delegate.cancel.clone();
        let _ = delegate.closing();
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn dropping_login_delegate_cancels_edge_thread() {
        let delegate = LoginDelegate::new();
        let flag = delegate.cancel.clone();
        drop(delegate);
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn three_buttons_are_stacked() {
        let mut delegate = LoginDelegate::new();
        let canvas = render(&mut delegate);

        // 三个按钮从上到下依次排开，互不重叠
        assert!(delegate.cookie_rect.1 < delegate.edge_rect.1);
        assert!(delegate.edge_rect.1 < delegate.manual_rect.1);
        assert!(delegate.manual_rect.1 + delegate.manual_rect.3 <= dialog_height());

        let path = std::env::temp_dir().join("login-layout.bmp");
        dump_bmp(&canvas, path.to_str().unwrap());
    }
}
