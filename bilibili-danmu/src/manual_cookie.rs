//! 手动输入 Cookie 对话框。
//!
//! 用户从浏览器复制整条 Cookie 粘进来，保存后即可直接登录，之后启动
//! 不必再开浏览器扫码。

use crate::app;
use crate::login_dialog::hit;
use bilibili_ui::canvas::Color;
use bilibili_ui::text::FontSpec;
use bilibili_ui::text_input::TextInput;
use bilibili_ui::theme;
use bilibili_ui::window::{
    request_redraw, show_message, Delegate, InputContext, MessageBoxKind, MouseAction, PaintContext,
};
use windows::Win32::Foundation::HWND;

/// 对话框宽度。
pub const WIDTH: i32 = 560;
/// 对话框高度。
pub const HEIGHT: i32 = 300;
/// 定时器：插入光标闪烁。
const TIMER_CARET: usize = 1;

/// 手动输入 Cookie 对话框。
pub struct ManualCookieDelegate {
    hwnd: Option<HWND>,
    input: TextInput,
    caret_visible: bool,
    input_rect: (i32, i32, i32, i32),
    save_rect: (i32, i32, i32, i32),
    cancel_rect: (i32, i32, i32, i32),
    hover: Option<&'static str>,
    pressed: Option<&'static str>,
    /// 每个字符的像素宽度（绘制时缓存，鼠标定位用）。
    char_widths: Vec<i32>,
    /// 文本起点横坐标。
    text_x: i32,
}

impl ManualCookieDelegate {
    pub fn new() -> Self {
        ManualCookieDelegate {
            hwnd: None,
            input: TextInput::new(),
            caret_visible: true,
            input_rect: (0, 0, 0, 0),
            save_rect: (0, 0, 0, 0),
            cancel_rect: (0, 0, 0, 0),
            hover: None,
            pressed: None,
            char_widths: Vec::new(),
            text_x: 0,
        }
    }

    fn redraw(&self) {
        if let Some(hwnd) = self.hwnd {
            request_redraw(hwnd);
        }
    }

    /// 保存 cookie 并进入房间输入。
    fn save(&mut self) {
        let text = self.input.text().trim().to_string();
        if text.is_empty() {
            show_message(
                self.hwnd.unwrap_or(HWND(std::ptr::null_mut())),
                "提示",
                "请先粘贴 Cookie 内容。",
                MessageBoxKind::Warning,
            );
            return;
        }
        if !bilibili_core::cookie_store::is_usable(&text) {
            show_message(
                self.hwnd.unwrap_or(HWND(std::ptr::null_mut())),
                "提示",
                "Cookie 里缺少 SESSDATA 或 DedeUserID，请检查是否复制完整。\n\n\
                 正确的样子类似：SESSDATA=xxxx%2Cxxxx; DedeUserID=12345; bili_jct=xxxx",
                MessageBoxKind::Warning,
            );
            return;
        }

        if let Err(err) = bilibili_core::cookie_store::save_cookie(&text) {
            show_message(
                self.hwnd.unwrap_or(HWND(std::ptr::null_mut())),
                "提示",
                &format!("保存 cookie 失败：{}", err),
                MessageBoxKind::Warning,
            );
            return;
        }
        app::with_app(|state| state.cookie = text);
        app::show_room_input();
    }
}

impl Default for ManualCookieDelegate {
    fn default() -> Self {
        ManualCookieDelegate::new()
    }
}

impl Delegate for ManualCookieDelegate {
    fn created(&mut self, ctx: &InputContext) {
        self.hwnd = Some(ctx.hwnd);
        bilibili_ui::window::start_timer(ctx.hwnd, TIMER_CARET, 500);
    }

    fn paint(&mut self, ctx: &mut PaintContext) {
        let width = ctx.width;
        let height = ctx.height;

        // 容器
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

        // 标题
        ctx.text.draw(
            ctx.canvas,
            content_x,
            40,
            "手动输入 Cookie",
            &FontSpec::new(16, true, theme::FONT_FAMILY),
            theme::PINK,
        );
        ctx.text.draw(
            ctx.canvas,
            content_x,
            68,
            "哔哩哔哩弹幕悬浮窗",
            &FontSpec::new(11, false, theme::FONT_FAMILY),
            theme::MUTED,
        );

        // 说明
        ctx.text.draw(
            ctx.canvas,
            content_x,
            100,
            "从浏览器复制整条 Cookie，粘贴到下面的输入框（Ctrl+V）：",
            &FontSpec::new(13, false, theme::FONT_FAMILY),
            theme::TEXT,
        );

        // 输入框
        let input_y = 132;
        let input_h = 38;
        self.input_rect = (content_x, input_y, content_width, input_h);
        ctx.canvas.fill_round_rect(
            content_x as f32,
            input_y as f32,
            content_width as f32,
            input_h as f32,
            8.0,
            theme::INPUT_BG,
        );
        ctx.canvas.stroke_round_rect(
            content_x as f32,
            input_y as f32,
            content_width as f32,
            input_h as f32,
            8.0,
            theme::PINK,
            2.0,
        );

        let input_spec = FontSpec::new(13, false, theme::FONT_FAMILY);
        let (_, line_height) = ctx.text.measure("Ag", &input_spec);
        let text_x = content_x + 2 + 8;
        let text_y = input_y + (input_h - line_height.max(12)) / 2;
        // 缓存字符宽度，鼠标点击 / 拖动选区时要定位到具体字符
        self.char_widths = self.input.char_widths(ctx.text, &input_spec);
        self.text_x = text_x;
        self.input.draw(
            ctx.canvas,
            ctx.text,
            text_x,
            text_y,
            content_width - 20,
            &input_spec,
            Color::rgb(0xff, 0xff, 0xff),
            Color::rgb(0xff, 0xff, 0xff),
            theme::SELECTION,
            self.caret_visible,
        );

        // 按钮
        let button_spec = FontSpec::new(14, true, theme::FONT_FAMILY);
        let (save_w, save_h) = ctx.text.measure("保存并登录", &button_spec);
        let save_w = save_w + 48;
        let save_h = save_h + 18;
        let save_x = content_x + content_width - save_w;
        let cancel_w = save_w - 20;
        let cancel_x = save_x - cancel_w - 12;
        let button_y = input_y + input_h + 22;
        self.save_rect = (save_x, button_y, save_w, save_h);
        self.cancel_rect = (cancel_x, button_y, cancel_w, save_h);

        // 取消
        ctx.canvas.fill_round_rect(
            cancel_x as f32,
            button_y as f32,
            cancel_w as f32,
            save_h as f32,
            8.0,
            if self.hover == Some("cancel") {
                theme::INPUT_BORDER
            } else {
                theme::INPUT_BG
            },
        );
        ctx.text.draw_centered(
            ctx.canvas,
            cancel_x + cancel_w / 2,
            button_y + (save_h - 16) / 2,
            "取消",
            &button_spec,
            theme::TEXT,
        );

        // 保存
        ctx.canvas.fill_round_rect(
            save_x as f32,
            button_y as f32,
            save_w as f32,
            save_h as f32,
            8.0,
            match self.pressed {
                Some("save") => theme::PINK_PRESSED,
                _ => match self.hover {
                    Some("save") => theme::PINK_HOVER,
                    _ => theme::PINK,
                },
            },
        );
        ctx.text.draw_centered(
            ctx.canvas,
            save_x + save_w / 2,
            button_y + (save_h - 16) / 2,
            "保存并登录",
            &button_spec,
            Color::rgb(0xff, 0xff, 0xff),
        );
    }

    fn mouse_down(&mut self, x: i32, y: i32, _ctx: &InputContext) -> MouseAction {
        if hit(self.save_rect, x, y) {
            self.pressed = Some("save");
            self.redraw();
            return MouseAction::None;
        }
        if hit(self.cancel_rect, x, y) {
            self.pressed = Some("cancel");
            self.redraw();
            return MouseAction::None;
        }
        if hit(self.input_rect, x, y) {
            // 定位光标：按字符宽度换算
            let index = self.index_at(x);
            self.input.press_at(index);
            self.redraw();
            return MouseAction::None;
        }
        self.pressed = None;
        MouseAction::Drag
    }

    fn mouse_up(&mut self, x: i32, y: i32) {
        if self.input.is_dragging() {
            let index = self.index_at(x);
            self.input.drag_to(index);
            self.input.release();
        }
        let pressed = self.pressed;
        self.pressed = None;
        match pressed {
            Some("save") if hit(self.save_rect, x, y) => {
                self.save();
                return;
            }
            Some("cancel") if hit(self.cancel_rect, x, y) => {
                app::show_login();
                return;
            }
            _ => {}
        }
        self.redraw();
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        if self.input.is_dragging() {
            let index = self.index_at(x);
            self.input.drag_to(index);
            self.redraw();
            return;
        }
        let hover = if hit(self.save_rect, x, y) {
            Some("save")
        } else if hit(self.cancel_rect, x, y) {
            Some("cancel")
        } else {
            None
        };
        if hover != self.hover {
            self.hover = hover;
            self.redraw();
        }
    }

    fn char_input(&mut self, ch: char) -> bool {
        self.input.insert(ch);
        self.redraw();
        true
    }

    fn key_down(&mut self, vk: u32, ctrl: bool) -> bool {
        if vk == 0x0D {
            self.save();
            return true;
        }
        if self.input.handle_key(vk, ctrl, false) {
            self.redraw();
            return true;
        }
        false
    }

    fn wants_text_cursor(&self, x: i32, y: i32) -> bool {
        hit(self.input_rect, x, y)
    }

    fn timer(&mut self) {
        self.caret_visible = !self.caret_visible;
        self.redraw();
    }
}

impl ManualCookieDelegate {
    /// 横坐标 -> 字符索引（用缓存的字符宽度）。
    fn index_at(&self, x: i32) -> usize {
        self.input
            .index_at_x_with(&self.char_widths, x - self.text_x)
    }
}
