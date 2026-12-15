//! 常用控件的画法（目前只有关闭按钮）。
//!
//! 关闭按钮在各个页面（登录框 / 输入房间号 / 弹幕悬浮窗）都要画，
//! 之前的实现各写各的：有的悬停时只把叉变红、有的才是红底白叉，
//! 反馈不统一。这里抽一个统一的画法给所有页面用。

use crate::canvas::Canvas;
use crate::theme;

/// 画关闭按钮（✕）。
///
/// - 平时：灰色的叉
/// - 悬停：红色圆角底 + 白色叉
///
/// 微软雅黑没有 ✕ 字形，所以用两条线画。
pub fn draw_close_button(canvas: &mut Canvas, x: i32, y: i32, size: i32, hovered: bool) {
    if hovered {
        canvas.fill_round_rect(
            x as f32,
            y as f32,
            size as f32,
            size as f32,
            4.0,
            theme::CLOSE_HOVER,
        );
    }

    let color = if hovered {
        crate::canvas::Color::rgb(0xff, 0xff, 0xff)
    } else {
        theme::MUTED
    };

    let cx = x as f32 + size as f32 / 2.0;
    let cy = y as f32 + size as f32 / 2.0;
    let arm = size as f32 * 0.2;
    canvas.stroke_line(cx - arm, cy - arm, cx + arm, cy + arm, 1.6, color);
    canvas.stroke_line(cx - arm, cy + arm, cx + arm, cy - arm, 1.6, color);
}
