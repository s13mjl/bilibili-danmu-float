//! 交互（拖动 / 缩放）期间的重绘策略回归测试。
//!
//! 一帧要几毫秒，拖动时每 50ms 就被弹幕刷新撞一下，窗口只能一跳一跳地追鼠标
//! （看起来就是「拖动很卡、边缘一直在动，松手才回正」）。所以约定：
//!
//! - 拖动（移动窗口）：内容没变，期间重绘请求一律押后，松手后补一帧；
//! - 缩放（改尺寸）：**不能**押后。分层窗口改了尺寸却没重新提交画面时，
//!   系统会把旧画面拉伸到新的窗口矩形上（看起来就是边缘一直在动 / 边缘
//!   不完整），所以每次尺寸变化都必须立刻重画。

use bilibili_ui::window::{
    Delegate, InputContext, MouseAction, PaintContext, ResizeDirection, Window, WindowOptions,
};
use std::cell::Cell;
use std::time::Instant;
use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetCursorPos, PeekMessageW, SendMessageW, TranslateMessage, MSG, PM_REMOVE,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
};

thread_local! {
    static PAINTS: Cell<u32> = const { Cell::new(0) };
}

/// 只统计重绘次数的探针委托。
struct Probe;

impl Delegate for Probe {
    fn paint(&mut self, _ctx: &mut PaintContext) {
        PAINTS.with(|c| c.set(c.get() + 1));
    }
    fn mouse_down(&mut self, _x: i32, _y: i32, _ctx: &InputContext) -> MouseAction {
        MouseAction::Drag
    }
    fn resize_direction(&self, _x: i32, _y: i32) -> ResizeDirection {
        ResizeDirection::None
    }
}

unsafe fn pump() {
    loop {
        let mut msg = MSG::default();
        if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            break;
        }
        let _ = TranslateMessage(&msg);
        let _ = DispatchMessageW(&msg);
    }
}

fn at(x: i32, y: i32) -> LPARAM {
    LPARAM(((y << 16) | (x & 0xffff)) as isize)
}

#[test]
fn paints_are_deferred_while_dragging() {
    let _guard = bilibili_ui::window::DESKTOP_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut real = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut real);
        let window = Window::new(
            Box::new(Probe),
            WindowOptions {
                title: "probe".to_string(),
                width: 400,
                height: 600,
                x: real.x - 200,
                y: real.y - 20,
                topmost: false,
                taskbar: false,
                visible: false,
                min_width: 250,
                min_height: 300,
                resize_border: 0,
            },
        )
        .expect("window");

        // 基线：不在拖动时，请求重绘就能画出来
        PAINTS.with(|c| c.set(0));
        bilibili_ui::window::request_redraw(window.hwnd);
        pump();
        assert_eq!(PAINTS.with(|c| c.get()), 1, "空闲时请求重绘应该立刻画一帧");

        // 按下标题栏进入拖动
        SendMessageW(
            window.hwnd,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(at(200, 20)),
        );
        pump();

        // 拖动过程中（弹幕刷新 / 悬停变化）请求的重绘都要押后
        PAINTS.with(|c| c.set(0));
        for i in 0..5 {
            SendMessageW(
                window.hwnd,
                WM_MOUSEMOVE,
                Some(WPARAM(1)),
                Some(at(200 + i, 20)),
            );
            bilibili_ui::window::request_redraw(window.hwnd);
            pump();
        }
        assert_eq!(
            PAINTS.with(|c| c.get()),
            0,
            "拖动期间不该重绘：内容没变，画一帧就要几毫秒，窗口会跟不上鼠标"
        );

        // 松手后补一帧，画面立刻是新的
        SendMessageW(
            window.hwnd,
            WM_LBUTTONUP,
            Some(WPARAM(0)),
            Some(at(205, 20)),
        );
        pump();
        assert_eq!(
            PAINTS.with(|c| c.get()),
            1,
            "松手后应该把押下的重绘补上，且只补一帧"
        );

        // 松手之后恢复正常：请求重绘就画
        bilibili_ui::window::request_redraw(window.hwnd);
        pump();
        assert_eq!(PAINTS.with(|c| c.get()), 2, "拖动结束后应该恢复正常重绘");

        window.destroy();
    }
}

/// 缩放期间的重绘**不能**押后：分层窗口改尺寸后旧画面会被拉伸显示。
#[test]
fn resize_paints_immediately() {
    let _guard = bilibili_ui::window::DESKTOP_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut real = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut real);
        let window = Window::new(
            Box::new(GripProbe),
            WindowOptions {
                title: "probe".to_string(),
                width: 400,
                height: 600,
                x: real.x - 200,
                y: real.y - 300,
                topmost: false,
                taskbar: false,
                visible: false,
                min_width: 250,
                min_height: 300,
                resize_border: 0,
            },
        )
        .expect("window");

        // 在左边缘按下 -> 进入缩放
        SendMessageW(
            window.hwnd,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(at(3, 300)),
        );
        pump();

        // 每次请求都要立刻画（少一帧就会看到被拉伸的旧画面）
        PAINTS.with(|c| c.set(0));
        for _ in 0..5 {
            bilibili_ui::window::request_redraw(window.hwnd);
            pump();
        }
        assert_eq!(
            PAINTS.with(|c| c.get()),
            5,
            "缩放期间每次重绘请求都要立刻画，不能押后"
        );

        // 松手时没有押下的重绘，不该再补画一帧
        PAINTS.with(|c| c.set(0));
        SendMessageW(window.hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(at(3, 300)));
        pump();
        assert_eq!(
            PAINTS.with(|c| c.get()),
            0,
            "缩放没有押后的重绘，松手不用补帧"
        );

        window.destroy();
    }
}

/// 只把左边缘当成缩放区的探针。
struct GripProbe;

impl Delegate for GripProbe {
    fn paint(&mut self, _ctx: &mut PaintContext) {
        PAINTS.with(|c| c.set(c.get() + 1));
    }
    fn mouse_down(&mut self, x: i32, _y: i32, _ctx: &InputContext) -> MouseAction {
        if x < 8 {
            MouseAction::Resize
        } else {
            MouseAction::None
        }
    }
    fn resize_direction(&self, x: i32, _y: i32) -> ResizeDirection {
        if x < 8 {
            ResizeDirection::Left
        } else {
            ResizeDirection::None
        }
    }
}

/// 拖动时的消息处理必须足够便宜（几十微秒级），否则窗口同样跟不上鼠标。
#[test]
fn drag_messages_are_cheap() {
    let _guard = bilibili_ui::window::DESKTOP_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut real = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut real);
        let window = Window::new(
            Box::new(Probe),
            WindowOptions {
                title: "probe".to_string(),
                width: 400,
                height: 600,
                x: real.x - 200,
                y: real.y - 20,
                topmost: false,
                taskbar: false,
                visible: false,
                min_width: 250,
                min_height: 300,
                resize_border: 0,
            },
        )
        .expect("window");

        SendMessageW(
            window.hwnd,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(at(200, 20)),
        );
        pump();

        let mut worst = std::time::Duration::ZERO;
        for i in 0..60 {
            let t = Instant::now();
            SendMessageW(
                window.hwnd,
                WM_MOUSEMOVE,
                Some(WPARAM(1)),
                Some(at(200 + i, 20)),
            );
            pump();
            worst = worst.max(t.elapsed());
        }
        SendMessageW(
            window.hwnd,
            WM_LBUTTONUP,
            Some(WPARAM(0)),
            Some(at(260, 20)),
        );
        pump();

        assert!(
            worst < std::time::Duration::from_millis(5),
            "单条拖动消息最慢用到了 {:?}，太贵了",
            worst
        );
        window.destroy();
    }
}
