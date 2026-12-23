//! 直播间输入对话框。
//!
//! 输入框是**自绘**的：窗口是分层窗口（`WS_EX_LAYERED` + `UpdateLayeredWindow`），
//! 父窗口不再走 `WM_PAINT`，原生 `EDIT` 子控件既不会被绘制、也拿不到键盘焦点
//! （没有插入光标、敲不进字），所以文本、光标和输入法都由
//! [`bilibili_ui::text_input::TextInput`] 自己实现。

use crate::app;
use crate::login_dialog::hit;
use bilibili_core::api::get_room_info;
use bilibili_core::room::extract_room_id;
use bilibili_ui::canvas::Color;
use bilibili_ui::text::FontSpec;
use bilibili_ui::text_input::TextInput;
use bilibili_ui::theme;
use bilibili_ui::window::{
    ask_question, request_redraw, show_message, Delegate, InputContext, MessageBoxKind,
    MouseAction, PaintContext,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;

/// 输入框高度。
const INPUT_HEIGHT: i32 = 40;
/// 输入框边框宽度。
const INPUT_BORDER: i32 = 2;
/// 输入框内文字左右留白。
const INPUT_PADDING: i32 = 10;
/// 定时器：插入光标闪烁。
const TIMER_CARET: usize = 1;

/// 直播间输入对话框。
pub struct RoomDelegate {
    hwnd: Option<HWND>,
    input: TextInput,
    caret_visible: bool,
    button_rect: (i32, i32, i32, i32),
    close_rect: (i32, i32, i32, i32),
    input_rect: (i32, i32, i32, i32),
    hover: Option<&'static str>,
    pressed: Option<&'static str>,
    loading: bool,
    /// 后台取房间信息的结果通道（跟着对话框走，窗口关掉结果自然作废）。
    pending: Option<std::sync::mpsc::Receiver<(String, String, i64)>>,
    /// 每个字符的像素宽度（绘制时缓存，鼠标定位用）。
    char_widths: Vec<i32>,
    /// 文本起点横坐标。
    text_x: i32,
}

impl RoomDelegate {
    pub fn new() -> Self {
        RoomDelegate {
            hwnd: None,
            input: TextInput::new(),
            caret_visible: true,
            button_rect: (0, 0, 0, 0),
            close_rect: (0, 0, 0, 0),
            input_rect: (0, 0, 0, 0),
            hover: None,
            pressed: None,
            loading: false,
            pending: None,
            char_widths: Vec::new(),
            text_x: 0,
        }
    }

    fn confirm(&mut self) {
        if self.loading {
            return;
        }
        let text = self.input.text().to_string();

        let room_id = match extract_room_id(&text) {
            Some(id) => id,
            None => {
                show_message(
                    self.hwnd.unwrap_or(HWND(std::ptr::null_mut())),
                    "提示",
                    "请输入有效的直播间链接或房间号！\n\n\
                     支持的格式：\n\
                     • https://live.bilibili.com/123456\n\
                     • live.bilibili.com/123456\n\
                     • 123456",
                    MessageBoxKind::Warning,
                );
                return;
            }
        };

        // 房间信息放到后台线程取：同步请求会卡住界面（鼠标会变成「加载中」）
        self.loading = true;
        self.redraw();

        let (tx, rx) = std::sync::mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let info = get_room_info(&room_id);
            let room_id = if info.room_id.is_empty() {
                String::new()
            } else {
                info.room_id
            };
            // 窗口已关闭时接收端已被丢弃，发送失败直接忽略，不会串到别的对话框
            let _ = tx.send((room_id, info.title, info.live_status));
        });
    }

    fn redraw(&self) {
        if let Some(hwnd) = self.hwnd {
            request_redraw(hwnd);
        }
    }
}

impl Delegate for RoomDelegate {
    fn created(&mut self, ctx: &InputContext) {
        self.hwnd = Some(ctx.hwnd);
        // 插入光标闪烁。
        bilibili_ui::window::start_timer(ctx.hwnd, TIMER_CARET, 500);
    }

    fn paint(&mut self, ctx: &mut PaintContext) {
        let width = ctx.width;
        let height = ctx.height;

        // 容器（圆角 + 边框）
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
            "哔哩哔哩弹幕悬浮窗",
            &FontSpec::new(16, true, theme::FONT_FAMILY),
            theme::PINK,
        );

        // 关闭按钮
        let close_size = 30;
        let close_x = width - 35 - close_size;
        self.close_rect = (close_x, 35, close_size, close_size);
        draw_cross(ctx, close_x, 35, close_size, self.hover == Some("close"));

        // 输入说明
        ctx.text.draw(
            ctx.canvas,
            content_x,
            90,
            "请输入直播间链接或房间号：",
            &FontSpec::new(13, false, theme::FONT_FAMILY),
            theme::TEXT,
        );

        // 输入框（边框 + 文本 + 插入光标）
        let edit_y = 120;
        self.input_rect = (content_x, edit_y, content_width, INPUT_HEIGHT);
        ctx.canvas.fill_round_rect(
            content_x as f32,
            edit_y as f32,
            content_width as f32,
            INPUT_HEIGHT as f32,
            8.0,
            theme::INPUT_BG,
        );
        ctx.canvas.stroke_round_rect(
            content_x as f32,
            edit_y as f32,
            content_width as f32,
            INPUT_HEIGHT as f32,
            8.0,
            theme::PINK,
            INPUT_BORDER as f32,
        );

        let input_spec = FontSpec::new(13, false, theme::FONT_FAMILY);
        let (_, line_height) = ctx.text.measure("Ag", &input_spec);
        let text_x = content_x + INPUT_BORDER + INPUT_PADDING;
        let text_y = edit_y + (INPUT_HEIGHT - line_height.max(12)) / 2;
        let text_width = content_width - 2 * INPUT_BORDER - 2 * INPUT_PADDING;
        // 缓存下来，鼠标点击 / 拖动选区时要定位到具体字符
        self.char_widths = self.input.char_widths(ctx.text, &input_spec);
        self.text_x = text_x;
        self.input.draw(
            ctx.canvas,
            ctx.text,
            text_x,
            text_y,
            text_width,
            &input_spec,
            Color::rgb(0xff, 0xff, 0xff),
            Color::rgb(0xff, 0xff, 0xff),
            theme::SELECTION,
            self.caret_visible,
        );

        // 确认按钮（悬停 / 按下都有反馈）
        let button_spec = FontSpec::new(14, true, theme::FONT_FAMILY);
        let label = if self.loading {
            "加载中..."
        } else {
            "打开弹幕悬浮窗"
        };
        let (text_width, text_height) = ctx.text.measure(label, &button_spec);
        let button_width = text_width + 60;
        let button_x = content_x + content_width - button_width;
        let button_y = 185;
        self.button_rect = (button_x, button_y, button_width, 44);

        if !self.loading {
            let color = match self.pressed {
                Some("confirm") => theme::PINK_PRESSED,
                _ => match self.hover {
                    Some("confirm") => theme::PINK_HOVER,
                    _ => theme::PINK,
                },
            };
            ctx.canvas.fill_round_rect(
                button_x as f32,
                button_y as f32,
                button_width as f32,
                44.0,
                8.0,
                color,
            );
        }
        ctx.text.draw(
            ctx.canvas,
            button_x + 30,
            button_y + (44 - text_height) / 2,
            label,
            &button_spec,
            Color::rgb(0xff, 0xff, 0xff),
        );

        // 底部提示
        ctx.text.draw(
            ctx.canvas,
            content_x,
            button_y + 44 + 15,
            "只显示弹幕文字，不显示视频画面",
            &FontSpec::new(11, false, theme::FONT_FAMILY),
            theme::MUTED,
        );
    }

    fn mouse_down(&mut self, x: i32, y: i32, _ctx: &InputContext) -> MouseAction {
        // 点在输入框里：定位光标并开始拖动选择
        if hit(self.input_rect, x, y) {
            let index = self
                .input
                .index_at_x_with(&self.char_widths, x - self.text_x);
            self.input.press_at(index);
            self.redraw();
            return MouseAction::None;
        }
        if hit(self.close_rect, x, y) {
            if let Some(hwnd) = self.hwnd {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                }
            }
            return MouseAction::None;
        }
        if hit(self.button_rect, x, y) {
            self.pressed = Some("confirm");
            self.redraw();
            return MouseAction::None;
        }
        self.pressed = None;
        // 其它位置都可以拖动窗口（整个对话框都能拖）
        MouseAction::Drag
    }

    fn mouse_up(&mut self, x: i32, y: i32) {
        if self.input.is_dragging() {
            let index = self
                .input
                .index_at_x_with(&self.char_widths, x - self.text_x);
            self.input.drag_to(index);
            self.input.release();
            self.redraw();
        }
        if self.pressed == Some("confirm") && hit(self.button_rect, x, y) {
            self.pressed = None;
            self.confirm();
            return;
        }
        self.pressed = None;
        self.redraw();
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        // 正在拖动选择
        if self.input.is_dragging() {
            let index = self
                .input
                .index_at_x_with(&self.char_widths, x - self.text_x);
            self.input.drag_to(index);
            self.redraw();
            return;
        }

        let hover = if hit(self.close_rect, x, y) {
            Some("close")
        } else if hit(self.button_rect, x, y) {
            Some("confirm")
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
        if vk == VK_RETURN.0 as u32 {
            self.confirm();
            return true;
        }
        if self.input.handle_key(vk, ctrl, false) {
            self.redraw();
            return true;
        }
        false
    }

    fn wants_text_cursor(&self, x: i32, y: i32) -> bool {
        // 鼠标停在输入框上时用 I 形光标
        hit(self.input_rect, x, y)
    }

    fn timer(&mut self) {
        // 插入光标闪烁。
        self.caret_visible = !self.caret_visible;
        self.redraw();

        // 后台取到了房间信息
        let pending = self.pending.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some((room_id, title, live_status)) = pending {
            self.pending = None;
            self.loading = false;
            let room_id = if room_id.is_empty() {
                self.input.text().trim().to_string()
            } else {
                room_id
            };

            if live_status != 1 {
                let hwnd = self.hwnd.unwrap_or(HWND(std::ptr::null_mut()));
                let confirmed = ask_question(
                    hwnd,
                    "提示",
                    &format!("该直播间当前未开播，是否继续？\n\n房间: {}", title),
                );
                if !confirmed {
                    self.redraw();
                    return;
                }
            }

            app::show_float_window(&room_id, &title, false);
        }
    }
}

/// 画关闭按钮（各页面统一：悬停时红底白叉）。
fn draw_cross(ctx: &mut PaintContext, x: i32, y: i32, size: i32, hovered: bool) {
    bilibili_ui::buttons::draw_close_button(ctx.canvas, x, y, size, hovered);
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    use bilibili_ui::window::Window;
    use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursor, GetCursorPos, LoadCursorW, SendMessageW, IDC_ARROW, IDC_IBEAM, WM_SETCURSOR,
    };

    /// 造一个隐藏窗口，让**真实鼠标**正好落在客户区的 (cx, cy) 上，发一条
    /// WM_SETCURSOR，看最后落到什么光标。
    ///
    /// 注意：WM_SETCURSOR 的 lParam 里是命中测试码、不是鼠标坐标，框架是用
    /// GetCursorPos 取真实位置的，所以测试只能把窗口挪到真实鼠标下面，
    /// 不能伪造消息里的坐标。
    fn cursor_at(cx: i32, cy: i32) -> usize {
        unsafe {
            let mut real = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut real);
            let window = Window::new(
                Box::new(RoomDelegate::new()),
                bilibili_ui::window::WindowOptions {
                    title: "probe".to_string(),
                    width: 480,
                    height: 340,
                    x: real.x - cx,
                    y: real.y - cy,
                    topmost: false,
                    taskbar: false,
                    visible: false,
                    min_width: 0,
                    min_height: 0,
                    resize_border: 0,
                },
            )
            .expect("window");
            SendMessageW(
                window.hwnd,
                WM_SETCURSOR,
                Some(WPARAM(window.hwnd.0 as usize)),
                Some(LPARAM(0)),
            );
            GetCursor().0 as usize
        }
    }

    #[test]
    fn stale_room_result_is_not_reused_by_new_dialog() {
        let mut old = RoomDelegate::new();
        let (tx, rx) = std::sync::mpsc::channel();
        old.pending = Some(rx);

        tx.send(("111".to_string(), "旧房间".to_string(), 1))
            .unwrap();
        // 模拟加载中关掉对话框：旧委托被销毁，未消费的结果随接收端一起丢弃
        drop(old);

        let mut fresh = RoomDelegate::new();
        assert!(fresh.pending.is_none());
        fresh.timer();
        assert!(fresh.pending.is_none());
        assert!(!fresh.loading);
    }

    fn cursor_id(which: windows::core::PCWSTR) -> usize {
        unsafe { LoadCursorW(None, which).map(|c| c.0 as usize).unwrap_or(0) }
    }

    #[test]
    fn room_input_box_uses_ibeam_cursor() {
        let _desktop_guard = bilibili_ui::window::DESKTOP_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ibeam = cursor_id(IDC_IBEAM);
        let arrow = cursor_id(IDC_ARROW);

        // 输入框在 client (35,120) 410x40
        let over_input = cursor_at(200, 140);
        let over_plain = cursor_at(200, 90);

        assert_eq!(over_input, ibeam, "输入框上应该是 I 形光标");
        assert_eq!(over_plain, arrow, "普通区域应该是箭头");
    }
}
