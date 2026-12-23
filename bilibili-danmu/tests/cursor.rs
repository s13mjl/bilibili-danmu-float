//! 光标行为回归测试。
//!
//! `WM_SETCURSOR` 的 lParam 里是**命中测试码**、不是鼠标坐标，所以窗口框架
//! 是用 `GetCursorPos()` 取真实位置的。测试要复现真实场景，就不能伪造
//! 消息里的坐标 —— 而是把**隐藏窗口挪到真实鼠标下面**，让真实鼠标正好落在
//! 想要的客户区位置上（不显示窗口、不动鼠标）。
//!
//! 这里测的是窗口框架（bilibili-ui）的统一光标逻辑：
//! - 普通区域 → 箭头
//! - 委托要求文本光标的区域（输入框） → I 形
//! - 委托划的缩放区 → 对应的缩放箭头（↔ / ↕ / ↙↘ / ↗↙）

use bilibili_ui::window::{Delegate, ResizeDirection, Window, WindowOptions};
use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursor, GetCursorPos, LoadCursorW, SendMessageW, IDC_ARROW, IDC_IBEAM, IDC_SIZENESW,
    IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, WM_SETCURSOR,
};

/// 测试用委托：输入框区域报 I 形，自己划一块缩放区。
struct ProbeDelegate {
    input_rect: (i32, i32, i32, i32),
    grip: (i32, i32, i32, i32),
}

impl Delegate for ProbeDelegate {
    fn wants_text_cursor(&self, x: i32, y: i32) -> bool {
        let (rx, ry, rw, rh) = self.input_rect;
        x >= rx && x < rx + rw && y >= ry && y < ry + rh
    }

    fn resize_direction(&self, x: i32, y: i32) -> ResizeDirection {
        let (rx, ry, rw, rh) = self.grip;
        if x >= rx && x < rx + rw && y >= ry && y < ry + rh {
            ResizeDirection::BottomRight
        } else {
            ResizeDirection::None
        }
    }
}

/// 造一个隐藏窗口，让真实鼠标正好落在客户区的 `(cx, cy)` 上，发一条
/// WM_SETCURSOR，返回最后设置的光标。
fn cursor_at_client(cx: i32, cy: i32, delegate: Box<dyn Delegate>) -> usize {
    unsafe {
        let mut real = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut real);
        let window = Window::new(
            delegate,
            WindowOptions {
                title: "probe".to_string(),
                width: 480,
                height: 340,
                // 窗口挪到真实鼠标下面，让鼠标落在 (cx, cy)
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

        // WM_SETCURSOR 的 lParam 是命中测试码，这里传 0 即可 ——
        // 框架会自己去取真实鼠标位置。
        SendMessageW(
            window.hwnd,
            WM_SETCURSOR,
            Some(WPARAM(window.hwnd.0 as usize)),
            Some(LPARAM(0)),
        );
        GetCursor().0 as usize
    }
}

fn cursor_id(which: windows::core::PCWSTR) -> usize {
    unsafe { LoadCursorW(None, which).map(|c| c.0 as usize).unwrap_or(0) }
}

fn probe_delegate() -> Box<dyn Delegate> {
    Box::new(ProbeDelegate {
        input_rect: (35, 120, 410, 40),
        grip: (460, 320, 20, 20),
    })
}

#[test]
fn ibeam_over_the_text_input() {
    let _guard = bilibili_ui::window::DESKTOP_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let got = cursor_at_client(200, 140, probe_delegate());
    assert_eq!(got, cursor_id(IDC_IBEAM), "输入框上应该是 I 形光标");
}

#[test]
fn arrow_over_the_plain_area() {
    let _guard = bilibili_ui::window::DESKTOP_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let got = cursor_at_client(200, 90, probe_delegate());
    assert_eq!(got, cursor_id(IDC_ARROW), "普通区域应该是箭头");
}

#[test]
fn resize_arrow_over_the_grip() {
    let _guard = bilibili_ui::window::DESKTOP_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let got = cursor_at_client(470, 330, probe_delegate());
    assert_eq!(got, cursor_id(IDC_SIZENWSE), "手柄上应该是对角缩放光标");
}

/// 每种缩放方向对应哪一种光标。
#[test]
fn resize_direction_maps_to_the_right_cursor() {
    assert_eq!(ResizeDirection::Left.cursor(), IDC_SIZEWE);
    assert_eq!(ResizeDirection::Right.cursor(), IDC_SIZEWE);
    assert_eq!(ResizeDirection::Top.cursor(), IDC_SIZENS);
    assert_eq!(ResizeDirection::Bottom.cursor(), IDC_SIZENS);
    assert_eq!(ResizeDirection::TopLeft.cursor(), IDC_SIZENWSE);
    assert_eq!(ResizeDirection::BottomRight.cursor(), IDC_SIZENWSE);
    assert_eq!(ResizeDirection::TopRight.cursor(), IDC_SIZENESW);
    assert_eq!(ResizeDirection::BottomLeft.cursor(), IDC_SIZENESW);
    assert_eq!(ResizeDirection::None.cursor(), IDC_ARROW);
}
