//! 配色与尺寸常量。

use crate::canvas::Color;

/// B 站粉。
pub const PINK: Color = Color::rgb(0xfb, 0x72, 0x99);
/// B 站蓝（`main.py` 版本使用）。
pub const BLUE: Color = Color::rgb(0x00, 0xa1, 0xd6);
/// 蓝色确认按钮悬停色（对应 `main.py` 的 `#confirmBtn:hover`）。
pub const BLUE_HOVER: Color = Color::rgb(0x00, 0xb5, 0xe5);
/// 蓝色确认按钮按下色（对应 `main.py` 的 `#confirmBtn:pressed`）。
pub const BLUE_PRESSED: Color = Color::rgb(0x00, 0x89, 0xb3);
/// 粉色确认按钮悬停色（对应 `danmu_float.py` 的 `#confirmBtn:hover`）。
pub const PINK_HOVER: Color = Color::rgb(0xfc, 0x8b, 0xab);
/// 粉色确认按钮按下色（对应 `danmu_float.py` 的 `#confirmBtn:pressed`）。
pub const PINK_PRESSED: Color = Color::rgb(0xe5, 0x5a, 0x85);
/// 次按钮（深灰底）按下色。
pub const BUTTON_PRESSED: Color = Color::rgb(0x33, 0x33, 0x33);
/// 面板底色。
pub const CONTAINER: Color = Color::rgb(0x2b, 0x2b, 0x2b);
/// 面板边框 / 按钮底色。
pub const BORDER: Color = Color::rgb(0x3d, 0x3d, 0x3d);
/// 输入框底色。
pub const INPUT_BG: Color = Color::rgb(0x3d, 0x3d, 0x3d);
/// 输入框边框。
pub const INPUT_BORDER: Color = Color::rgb(0x4d, 0x4d, 0x4d);
/// 主文字色。
pub const TEXT: Color = Color::rgb(0xe0, 0xe0, 0xe0);
/// 弹幕正文色。
pub const MESSAGE: Color = Color::rgb(0xf5, 0xf5, 0xf5);
/// 标题文字色。
pub const TITLE: Color = Color::rgb(0xff, 0xff, 0xff);
/// 次要文字色。
pub const MUTED: Color = Color::rgb(0x88, 0x88, 0x88);
/// 计数文字色。
pub const COUNT: Color = Color::rgb(0xaa, 0xaa, 0xaa);
/// 滑块槽 / 滚动条颜色。
pub const GROOVE: Color = Color::rgb(0x4d, 0x4d, 0x4d);
/// 关闭按钮悬停。
pub const CLOSE_HOVER: Color = Color::rgb(0xff, 0x6b, 0x6b);
/// 滚动区域背景（半透明）。
pub const SCROLL_BG: Color = Color::rgba(30, 30, 30, 220);
/// 弹幕卡片背景（半透明白）。
pub const CARD_BG: Color = Color::rgba(255, 255, 255, 10);
/// 弹幕卡片边框（半透明白）。
pub const CARD_BORDER: Color = Color::rgba(255, 255, 255, 18);
/// 弹幕卡片悬停背景。
pub const CARD_HOVER: Color = Color::rgba(255, 255, 255, 18);
/// 弹幕卡片悬停边框。
pub const CARD_HOVER_BORDER: Color = Color::rgba(251, 114, 153, 80);

/// 窗口圆角半径。
pub const RADIUS_WINDOW: f32 = 10.0;
/// 标题栏高度。
pub const TITLE_BAR_HEIGHT: i32 = 40;
/// 底栏高度。
pub const BOTTOM_BAR_HEIGHT: i32 = 28;
/// 尺寸手柄区域高度。
pub const GRIP_HEIGHT: i32 = 20;
/// 标题栏按钮尺寸。
pub const BUTTON_SIZE: i32 = 32;
/// 关闭按钮尺寸（对话框）。
pub const DIALOG_CLOSE_SIZE: i32 = 30;
/// 透明度滑块宽度。
pub const OPACITY_SLIDER_WIDTH: i32 = 60;
/// 文本选区高亮色。
pub const SELECTION: Color = Color::rgba(0, 161, 214, 120);
/// 透明度滑块最小值。
pub const OPACITY_MIN: i32 = 30;
/// 透明度滑块最大值。
pub const OPACITY_MAX: i32 = 100;

/// 弹幕列表区左右边距。
pub const LIST_MARGIN: i32 = 5;
/// 弹幕卡片左右外边距。
pub const CARD_MARGIN_X: i32 = 4;
/// 弹幕卡片上下外边距。
pub const CARD_MARGIN_Y: i32 = 2;
/// 卡片内边距。
pub const CARD_PADDING_X: i32 = 10;
pub const CARD_PADDING_Y: i32 = 6;
/// 卡片内元素间距。
pub const CARD_SPACING: i32 = 8;
/// 用户名胶囊高度。
pub const NAME_HEIGHT: i32 = 18;
/// 用户名胶囊最大宽度。
pub const NAME_MAX_WIDTH: i32 = 120;
/// 用户名胶囊左右内边距。
pub const NAME_PADDING: i32 = 8;

/// 中文字体。
pub const FONT_FAMILY: &str = "Microsoft YaHei UI";
/// Emoji 字体。
pub const FONT_EMOJI: &str = "Segoe UI Emoji";
