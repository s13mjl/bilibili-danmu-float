//! 弹幕悬浮窗。
//!
//! 无边框置顶窗口：标题栏（标题 / 状态 / 透明度滑块 / 最小化 / 关闭）、
//! 弹幕列表（圆角卡片 + 用户名胶囊）、底栏（计数 / 清空）、右下角尺寸手柄，
//! 外加系统托盘与快捷键。

use crate::app;
use crate::login_dialog::hit;
use bilibili_core::danmu_client::{DanmuEvent, RetryKind};
use bilibili_core::protocol::LiveEvent;
use bilibili_ui::canvas::Color;
use bilibili_ui::text::{FontSpec, TextRenderer};
use bilibili_ui::theme;
use bilibili_ui::tray::{ContextMenu, TrayIcon};
use bilibili_ui::window::{
    request_redraw, Delegate, InputContext, MouseAction, PaintContext, ResizeDirection,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDBLCLK, WM_RBUTTONUP};

#[cfg(test)]
fn test_events() -> std::sync::mpsc::Receiver<DanmuEvent> {
    std::sync::mpsc::channel().1
}

/// 托盘菜单命令。
const CMD_SHOW: u32 = 1001;
const CMD_HIDE: u32 = 1002;
const CMD_CLEAR: u32 = 1003;
const CMD_QUIT: u32 = 1004;
const CMD_RICH: u32 = 1005;
const CMD_LOCK: u32 = 1006;
const CMD_SWITCH_ROOM: u32 = 1007;
const CMD_PAUSE: u32 = 1008;
const CMD_TOPMOST: u32 = 1009;

/// 全局热键编号：Ctrl+Alt+L 切换鼠标穿透。
pub(crate) const HOTKEY_LOCK_ID: u32 = 1;

/// 最大保留弹幕条数。
const MAX_ITEMS: usize = 200;
/// 缩放区：角的边长（比边缘厚，角上才看得到对角光标、也才拖得动）。
const CORNER_SIZE: i32 = 20;
/// 缩放区：边缘的厚度。
const EDGE_SIZE: i32 = 8;
/// 滚动条占的宽度。
const SCROLLBAR_WIDTH: i32 = 8;
/// 滚动条右边留出的空隙，用来放水平缩放热区。
const SCROLLBAR_GAP: i32 = 10;

/// 一条弹幕。
struct DanmuItem {
    username: String,
    text: String,
    color: Color,
    // 布局缓存
    name_width: i32,
    lines: Vec<String>,
    height: i32,
    offset: i32,
}

impl DanmuItem {
    fn new(username: String, text: String, color: Color) -> Self {
        DanmuItem {
            username,
            text,
            color,
            name_width: 0,
            lines: Vec::new(),
            height: 0,
            offset: 0,
        }
    }
}

/// 弹幕悬浮窗。
pub struct FloatDelegate {
    room_id: String,
    room_title: String,
    items: Vec<DanmuItem>,
    danmu_count: u32,
    status: String,
    opacity: i32,
    scroll: i32,
    content_height: i32,
    hover_item: Option<usize>,
    hot: Option<&'static str>,
    dragging_slider: bool,
    slider_rect: (i32, i32, i32, i32),
    min_rect: (i32, i32, i32, i32),
    close_rect: (i32, i32, i32, i32),
    clear_rect: (i32, i32, i32, i32),
    tray: Option<TrayIcon>,
    hwnd: Option<HWND>,
    dirty_layout: bool,
    /// 上次排版时用的宽度。竖向缩放不改变宽度，没必要重排（重排一次很贵）。
    layout_width: i32,
    /// 滚动条手柄的位置（绘制时算好，拖动时用）。
    scrollbar_handle: (i32, i32, i32, i32),
    /// 正在拖动滚动条。
    dragging_scrollbar: bool,
    /// 拖动滚动条时鼠标相对手柄顶部的偏移。
    scrollbar_grab: i32,
    /// 是否已经提示过重新登录。
    login_prompted: bool,
    /// 本窗口专属的弹幕事件通道（每个悬浮窗只消费自己房间的事件）。
    events: std::sync::mpsc::Receiver<DanmuEvent>,
    /// 是否在列表里显示礼物 / 醒目留言 / 上舰 / 进场（默认只显示弹幕）。
    show_rich: bool,
    /// 是否置顶。
    topmost: bool,
    /// 本次鼠标交互（拖动 / 缩放窗口）结束后需要保存配置。
    save_on_mouse_up: bool,
    /// 鼠标穿透锁定状态。
    locked: bool,
    /// 暂停滚动：新弹幕先攒着，恢复时一起插入列表顶部。
    paused: bool,
    paused_queue: Vec<(String, String, Color)>,
}

impl FloatDelegate {
    pub fn new(
        room_id: String,
        room_title: String,
        demo: bool,
        events: std::sync::mpsc::Receiver<DanmuEvent>,
    ) -> Self {
        let mut delegate = FloatDelegate {
            room_id,
            room_title,
            items: Vec::new(),
            danmu_count: 0,
            status: "连接中...".to_string(),
            opacity: theme::OPACITY_MAX,
            scroll: 0,
            content_height: 0,
            hover_item: None,
            hot: None,
            dragging_slider: false,
            slider_rect: (0, 0, 0, 0),
            min_rect: (0, 0, 0, 0),
            close_rect: (0, 0, 0, 0),
            clear_rect: (0, 0, 0, 0),
            tray: None,
            hwnd: None,
            dirty_layout: true,
            layout_width: -1,
            scrollbar_handle: (0, 0, 0, 0),
            dragging_scrollbar: false,
            scrollbar_grab: 0,
            login_prompted: false,
            events,
            show_rich: false,
            topmost: true,
            save_on_mouse_up: false,
            locked: false,
            paused: false,
            paused_queue: Vec::new(),
        };

        if demo {
            // 演示模式：注入示例弹幕，便于离线查看界面
            let samples = [
                ("超级无敌大帅哥", "这个直播间也太好看了吧！", "#00a1d6"),
                ("bilibili_user", "前排围观，主播加油鸭~", "#fb7299"),
                ("路过的观众", "666666666666", "#7c3aed"),
                (
                    "测试用户",
                    "这是一条比较长的测试弹幕，用来验证自动换行的效果是否正确",
                    "#22c55e",
                ),
                ("A", "短", "#f59e0b"),
            ];
            for (name, text, color) in samples {
                delegate.push_danmu(
                    name.to_string(),
                    text.to_string(),
                    Color::from_hex(color).unwrap_or(theme::BLUE),
                );
            }
        }

        delegate
    }

    /// 应用启动时保存的配置（透明度 / 置顶 / 富事件开关）。
    pub fn apply_config(&mut self, config: &bilibili_core::config::Config) {
        self.opacity = config.opacity.clamp(theme::OPACITY_MIN, theme::OPACITY_MAX);
        self.topmost = config.topmost;
        self.show_rich = config.show_rich;
    }

    /// 把当前窗口状态写回配置文件（保留其他字段）。
    fn save_config_now(&self) {
        // 单元测试会创建临时窗口，不能覆盖用户真实配置
        if cfg!(test) {
            return;
        }
        let mut config = bilibili_core::config::load();
        config.room_id = self.room_id.clone();
        config.room_title = self.room_title.clone();
        if let Some(hwnd) = self.hwnd {
            let mut rect = windows::Win32::Foundation::RECT::default();
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect);
            }
            if rect.right > rect.left && rect.bottom > rect.top {
                config.window = Some(bilibili_core::config::WindowConfig {
                    x: rect.left,
                    y: rect.top,
                    width: window_width(hwnd),
                    height: window_height(hwnd),
                });
            }
        }
        config.opacity = self.opacity;
        config.topmost = self.topmost;
        config.show_rich = self.show_rich;
        let _ = bilibili_core::config::save(&config);
    }

    fn redraw(&self) {
        if let Some(hwnd) = self.hwnd {
            if self.is_visible_on_screen() {
                request_redraw(hwnd);
            }
        }
    }

    /// 窗口当前是否真的显示在屏幕上（隐藏到托盘 / 最小化都算不可见）。
    fn is_visible_on_screen(&self) -> bool {
        match self.hwnd {
            Some(hwnd) => unsafe {
                windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool()
                    && !windows::Win32::UI::WindowsAndMessaging::IsIconic(hwnd).as_bool()
            },
            None => false,
        }
    }

    /// 当前窗口的尺寸。
    fn size(&self) -> (i32, i32) {
        let width = self.hwnd.map(window_width).unwrap_or(400);
        let height = self.hwnd.map(window_height).unwrap_or(600);
        (width, height)
    }

    /// 鼠标停在哪个位置可以往哪个方向缩放窗口。
    ///
    /// 这里自己划缩放区，而不是交给框架的边缘规则，原因有两个：
    ///
    /// - 右边那一列是**滚动条**，要是也算缩放区，滚动条就点不动了
    ///   （系统会当成非客户区，压根不把鼠标事件发给我们的委托）；
    /// - 角上的光标必须是**对角**的缩放箭头，边缘规则只会给出「左/右/上/下」
    ///   这四种，角上就永远看不到 ↙↘。
    fn resize_zone(&self, x: i32, y: i32) -> ResizeDirection {
        let (width, height) = self.size();

        // 标题栏上的按钮优先，不能被缩放区抢走
        if hit(self.close_rect, x, y) || hit(self.min_rect, x, y) {
            return ResizeDirection::None;
        }
        // 滚动条自己占的那一条不做缩放区（它往里挪了，右边留出了空隙给
        // 水平缩放热区，所以只有滚动条本体需要排除）
        let (list_top, list_bottom) = self.list_area(height);
        if x >= width - SCROLLBAR_GAP - SCROLLBAR_WIDTH
            && x < width - SCROLLBAR_GAP
            && y >= list_top
            && y <= list_bottom
        {
            return ResizeDirection::None;
        }

        // 四个角：对角缩放箭头（角区够大，光标才「贴着边缘」显示）
        if x < CORNER_SIZE && y < CORNER_SIZE {
            return ResizeDirection::TopLeft;
        }
        if x >= width - CORNER_SIZE && y < CORNER_SIZE {
            return ResizeDirection::TopRight;
        }
        if x < CORNER_SIZE && y >= height - CORNER_SIZE {
            return ResizeDirection::BottomLeft;
        }
        if x >= width - CORNER_SIZE && y >= height - CORNER_SIZE {
            return ResizeDirection::BottomRight;
        }

        // 四条边：↔ / ↕
        if x < EDGE_SIZE {
            return ResizeDirection::Left;
        }
        if x >= width - EDGE_SIZE {
            return ResizeDirection::Right;
        }
        if y < EDGE_SIZE {
            return ResizeDirection::Top;
        }
        if y >= height - EDGE_SIZE {
            return ResizeDirection::Bottom;
        }
        ResizeDirection::None
    }

    /// 追加一条弹幕。
    fn push_danmu(&mut self, username: String, text: String, color: Color) {
        if self.paused {
            // 暂停滚动：照常接收并计数，弹幕先排队，恢复时再插入列表
            self.danmu_count += 1;
            self.paused_queue.push((username, text, color));
            if self.paused_queue.len() > MAX_ITEMS {
                self.paused_queue.remove(0);
            }
            return;
        }
        self.insert_item(username, text, color);
        self.danmu_count += 1;
    }

    fn insert_item(&mut self, username: String, text: String, color: Color) {
        self.items.insert(0, DanmuItem::new(username, text, color));
        while self.items.len() > MAX_ITEMS {
            self.items.pop();
        }
        self.dirty_layout = true;
    }

    /// 暂停 / 继续滚动。
    fn set_paused(&mut self, paused: bool) {
        if paused == self.paused {
            return;
        }
        if paused {
            self.paused = true;
            return;
        }
        self.paused = false;
        // 恢复滚动：把暂停期间攒下的弹幕按到达顺序插回列表顶部
        let queued = std::mem::take(&mut self.paused_queue);
        for (username, text, color) in queued {
            self.insert_item(username, text, color);
        }
        self.redraw();
    }

    /// 切换鼠标穿透锁定。
    fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
        if let Some(hwnd) = self.hwnd {
            bilibili_ui::window::set_click_through(hwnd, locked);
        }
        if locked {
            self.hot = None;
            self.hover_item = None;
            self.dragging_slider = false;
            self.dragging_scrollbar = false;
            if let Some(tray) = &self.tray {
                tray.show_balloon(
                    "哔哩哔哩弹幕悬浮窗",
                    "已锁定鼠标穿透，按 Ctrl+Alt+L 或托盘菜单解锁",
                );
            }
        }
    }

    /// 清空弹幕。
    fn clear_danmu(&mut self) {
        self.items.clear();
        self.danmu_count = 0;
        self.scroll = 0;
        self.dirty_layout = true;
        self.redraw();
    }

    /// 重新计算所有弹幕的排版。
    fn layout_items(&mut self, text: &mut bilibili_ui::text::TextRenderer, width: i32) {
        let name_spec = FontSpec::new(11, true, theme::FONT_FAMILY);
        let msg_spec = FontSpec::new(14, false, theme::FONT_FAMILY);
        let (_, line_height) = text.measure("Ag", &msg_spec);
        let line_height = line_height.max(14);

        let inner = width
            - 2 * theme::LIST_MARGIN
            - 2 * theme::CARD_MARGIN_X
            - 2
            - 2 * theme::CARD_PADDING_X;

        let mut offset = 0i32;
        for item in self.items.iter_mut() {
            let (name_width, _) = text.measure(&item.username, &name_spec);
            item.name_width = (name_width + 2 * theme::NAME_PADDING).min(theme::NAME_MAX_WIDTH);

            let text_width = (inner - item.name_width - theme::CARD_SPACING).max(20);
            item.lines = text.wrap(&item.text, &msg_spec, text_width);

            let content = (item.lines.len() as i32 * line_height).max(theme::NAME_HEIGHT);
            item.height = content + 2 * theme::CARD_PADDING_Y + 2;
            item.offset = offset;
            offset += item.height + 6;
        }
        self.content_height = offset;
        self.layout_width = width;
        self.dirty_layout = false;
    }

    /// 列表区域几何。
    fn list_area(&self, height: i32) -> (i32, i32) {
        let top = theme::TITLE_BAR_HEIGHT;
        let bottom = height - theme::BOTTOM_BAR_HEIGHT - theme::GRIP_HEIGHT;
        (top, bottom)
    }

    /// 滚动条手柄的高度。
    fn scrollbar_handle_height(&self, visible: i32) -> i32 {
        if self.content_height <= 0 {
            return visible;
        }
        let ratio = visible as f32 / self.content_height as f32;
        ((visible as f32 * ratio).max(20.0) as i32).min(visible)
    }

    /// 把鼠标的纵向位置换算成滚动量（拖滚动条用）。
    fn scroll_to(&mut self, y: i32) {
        let height = self.hwnd.map(window_height).unwrap_or(600);
        let (list_top, list_bottom) = self.list_area(height);
        let visible = list_bottom - list_top;
        let max_scroll = (self.content_height - visible).max(0);
        if max_scroll <= 0 {
            return;
        }
        let handle_height = self.scrollbar_handle_height(visible);
        let track = (visible - handle_height).max(1);
        let offset = (y - list_top).clamp(0, track);
        self.scroll = ((offset as f32 / track as f32) * max_scroll as f32).round() as i32;
        self.redraw();
    }

    /// 滚轮滚动。
    fn scroll_by(&mut self, delta: i32, height: i32) {
        let (_, bottom) = self.list_area(height);
        let visible = bottom - theme::TITLE_BAR_HEIGHT;
        let max_scroll = (self.content_height - visible).max(0);
        self.scroll = (self.scroll + delta).clamp(0, max_scroll);
        self.redraw();
    }

    /// 透明度滑块位置换算。
    fn slider_value_from_x(&self, x: i32) -> i32 {
        let (sx, _sy, sw, _sh) = self.slider_rect;
        if sw <= 12 {
            return theme::OPACITY_MAX;
        }
        let ratio = ((x - sx) as f32 / (sw - 12) as f32).clamp(0.0, 1.0);
        theme::OPACITY_MIN
            + (ratio * (theme::OPACITY_MAX - theme::OPACITY_MIN) as f32).round() as i32
    }

    fn set_opacity_value(&mut self, value: i32) {
        let value = value.clamp(theme::OPACITY_MIN, theme::OPACITY_MAX);
        // 值没变就别重绘：拖滑块时鼠标每动一下都会走到这里，
        // 不做这个判断就是白画一遍（还容易闪）。
        if value == self.opacity {
            return;
        }
        self.opacity = value;
        let opacity = self.opacity as f32 / 100.0;
        if let Some(hwnd) = self.hwnd {
            // 窗口整体透明度（画布合成时统一乘上去）
            bilibili_ui::window::set_window_opacity(hwnd, opacity);
        } else {
            self.redraw();
        }
    }

    /// 处理托盘菜单。
    fn show_tray_menu(&mut self) {
        let hwnd = match self.hwnd {
            Some(hwnd) => hwnd,
            None => return,
        };
        let menu = match ContextMenu::new() {
            Some(menu) => menu,
            None => return,
        };
        menu.add_item(CMD_SHOW, "显示");
        menu.add_item(CMD_HIDE, "隐藏");
        menu.add_separator();
        menu.add_item(CMD_CLEAR, "清空弹幕");
        menu.add_check_item(CMD_PAUSE, "暂停滚动", self.paused);
        menu.add_check_item(CMD_RICH, "显示礼物 / 醒目留言", self.show_rich);
        menu.add_check_item(CMD_TOPMOST, "始终置顶", self.topmost);
        menu.add_item(
            CMD_LOCK,
            if self.locked {
                "解锁（关闭鼠标穿透）"
            } else {
                "锁定（鼠标穿透）"
            },
        );
        menu.add_separator();
        menu.add_item(CMD_SWITCH_ROOM, "切换直播间...");
        menu.add_separator();
        menu.add_item(CMD_QUIT, "退出");
        menu.show(hwnd);
    }

    /// 关闭到托盘。
    fn hide_to_tray(&mut self) {
        self.save_config_now();
        if let Some(hwnd) = self.hwnd {
            // 隐藏后停掉定时器：事件留在通道里，恢复显示时再统一消费补一帧
            bilibili_ui::window::stop_timer(hwnd, 1);
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
        }
        if let Some(tray) = &self.tray {
            tray.show_balloon(
                "哔哩哔哩弹幕悬浮窗",
                "程序已最小化到系统托盘，双击图标可恢复显示",
            );
        }
    }

    /// 从托盘恢复显示：重新起定时器，消费积压的事件并补画一帧。
    fn show_from_tray(&mut self) {
        if let Some(hwnd) = self.hwnd {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::SW_SHOW,
                );
            }
            bilibili_ui::window::start_timer(hwnd, 1, 50);
            self.pump_events();
            self.redraw();
        }
    }

    /// 从本窗口的弹幕通道取事件。
    fn pump_events(&mut self) {
        let events: Vec<DanmuEvent> = self.events.try_iter().collect();
        if events.is_empty() {
            return;
        }

        let mut need_relogin = false;
        for event in events {
            if self.handle_event(event) {
                need_relogin = true;
            }
        }

        // 只有明确的鉴权失败才清本地 cookie 并提示重新登录；
        // 网络抖动 / 重试类状态不动 cookie。
        if need_relogin && !self.login_prompted {
            self.login_prompted = true;
            bilibili_core::cookie_store::clear_cookie();
            self.status = "登录已失效，请重新扫码登录".to_string();
            app::show_login();
        }
        self.redraw();
    }

    /// 处理单条事件，返回是否表示「登录态已失效，需要重新登录」。
    fn handle_event(&mut self, event: DanmuEvent) -> bool {
        match event {
            DanmuEvent::Status(text) => {
                self.status = text;
                false
            }
            DanmuEvent::Retrying {
                kind,
                attempt,
                max,
                wait_secs,
            } => {
                self.status = retry_status(kind, attempt, max, wait_secs);
                false
            }
            DanmuEvent::Connected => {
                self.status = "已连接".to_string();
                false
            }
            DanmuEvent::Disconnected => {
                self.status = "连接已断开".to_string();
                false
            }
            DanmuEvent::AuthFailed { reason } => {
                self.status = reason;
                true
            }
            DanmuEvent::GaveUp { reason } => {
                self.status = reason;
                false
            }
            DanmuEvent::Live(event) => {
                self.handle_live_event(event);
                false
            }
        }
    }

    /// 处理一条直播事件：弹幕总是显示，礼物 / SC 等按开关决定。
    fn handle_live_event(&mut self, event: LiveEvent) {
        match event {
            LiveEvent::Danmu {
                username,
                text,
                color,
            } => {
                let color = Color::from_hex(&color).unwrap_or(theme::BLUE);
                self.push_danmu(username, text, color);
            }
            other if self.show_rich => {
                if let Some((username, text, color)) = format_rich_event(&other) {
                    let color = Color::from_hex(color).unwrap_or(theme::BLUE);
                    self.push_danmu(username, text, color);
                }
            }
            _ => {}
        }
    }
}

/// 把礼物 / SC / 上舰 / 进场事件格式化成一条列表项。
fn format_rich_event(event: &LiveEvent) -> Option<(String, String, &'static str)> {
    match event {
        LiveEvent::Gift {
            username,
            gift_name,
            num,
        } => Some((
            username.clone(),
            format!("投喂 {} ×{}", gift_name, num),
            "#f59e0b",
        )),
        LiveEvent::SuperChat {
            username,
            text,
            price,
        } => Some((
            username.clone(),
            format!("醒目留言 ¥{}：{}", price, text),
            "#ef4444",
        )),
        LiveEvent::Guard {
            username,
            guard_name,
            num,
        } => Some((
            username.clone(),
            format!("开通 {} ×{}", guard_name, num),
            "#a855f7",
        )),
        LiveEvent::Enter { username } => {
            Some((username.clone(), "进入直播间".to_string(), "#22c55e"))
        }
        LiveEvent::Danmu { .. } => None,
    }
}

/// 重试类事件对应的状态文案。
fn retry_status(kind: RetryKind, attempt: u32, max: u32, wait_secs: u64) -> String {
    let what = match kind {
        RetryKind::FetchInfo => "获取失败",
        RetryKind::NoServer => "无可用服务器",
        RetryKind::AllServersFailed => "所有服务器连接失败",
    };
    format!("{}，{}秒后重试 ({}/{})", what, wait_secs, attempt, max)
}

impl Delegate for FloatDelegate {
    fn created(&mut self, ctx: &InputContext) {
        self.hwnd = Some(ctx.hwnd);

        // 窗口图标由 Window::new 统一设置（大小图标各一份），这里只管托盘图标
        if let Some(icon) = bilibili_ui::icons::app_icon(32) {
            self.tray = TrayIcon::new(ctx.hwnd, icon, "哔哩哔哩弹幕悬浮窗");
        }

        bilibili_ui::window::start_timer(ctx.hwnd, 1, 50);
        // 全局热键 Ctrl+Alt+L：切换鼠标穿透（锁定时窗口点不到，必须留热键 / 托盘入口）
        let registered = unsafe {
            use windows::Win32::UI::Input::KeyboardAndMouse::{
                RegisterHotKey, MOD_ALT, MOD_CONTROL,
            };
            RegisterHotKey(
                Some(ctx.hwnd),
                HOTKEY_LOCK_ID as i32,
                MOD_CONTROL | MOD_ALT,
                0x4C,
            )
            .is_ok()
        };
        if !registered {
            bilibili_core::log::log(
                "全局热键 Ctrl+Alt+L 注册失败（可能被占用），可用托盘菜单切换鼠标穿透",
            );
        }
        self.save_config_now();
    }

    fn paint(&mut self, ctx: &mut PaintContext) {
        let width = ctx.width;
        let height = ctx.height;

        // 只有弹幕变了、或者窗口宽度变了才重排：竖向缩放不改变折行结果，
        // 每次 WM_SIZE 都重排 200 条弹幕会把缩放拖成 PPT。
        if self.dirty_layout || self.layout_width != width {
            self.layout_items(ctx.text, width);
        }

        // 整体背景（圆角）
        ctx.canvas.fill_round_rect(
            0.0,
            0.0,
            width as f32,
            height as f32,
            theme::RADIUS_WINDOW,
            theme::CONTAINER,
        );

        let (list_top, list_bottom) = self.list_area(height);

        // 弹幕列表背景
        ctx.canvas
            .fill_rect(0, list_top, width, list_bottom - list_top, theme::SCROLL_BG);

        self.paint_title(ctx, width);
        self.paint_list(ctx, list_top, list_bottom, width);
        self.paint_bottom(ctx, list_bottom, width);
    }

    fn mouse_down(&mut self, x: i32, y: i32, _ctx: &InputContext) -> MouseAction {
        // 滚动条手柄：拖动它来滚动弹幕列表
        if hit(self.scrollbar_handle, x, y) {
            self.dragging_scrollbar = true;
            self.scrollbar_grab = y - self.scrollbar_handle.1;
            self.redraw();
            return MouseAction::None;
        }

        if hit(self.close_rect, x, y) {
            self.hide_to_tray();
            return MouseAction::None;
        }
        if hit(self.min_rect, x, y) {
            if let Some(hwnd) = self.hwnd {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE,
                    );
                }
            }
            return MouseAction::None;
        }
        if hit(self.slider_rect, x, y) {
            self.dragging_slider = true;
            let value = self.slider_value_from_x(x);
            self.set_opacity_value(value);
            return MouseAction::None;
        }
        if hit(self.clear_rect, x, y) {
            self.clear_danmu();
            return MouseAction::None;
        }

        // 缩放区（四个角 + 四条边）
        if self.resize_zone(x, y) != ResizeDirection::None {
            self.save_on_mouse_up = true;
            return MouseAction::Resize;
        }

        // 标题栏拖动
        if y < theme::TITLE_BAR_HEIGHT {
            self.save_on_mouse_up = true;
            return MouseAction::Drag;
        }

        MouseAction::None
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        if self.dragging_scrollbar {
            self.scroll_to(y - self.scrollbar_grab);
            return;
        }
        if self.dragging_slider {
            let value = self.slider_value_from_x(x);
            self.set_opacity_value(value);
            return;
        }

        // 悬停状态
        let mut hot: Option<&'static str> = None;
        if hit(self.close_rect, x, y) {
            hot = Some("close");
        } else if hit(self.min_rect, x, y) {
            hot = Some("min");
        } else if hit(self.clear_rect, x, y) {
            hot = Some("clear");
        }

        let hover = self.hit_item(x, y);
        if hot != self.hot || hover != self.hover_item {
            self.hot = hot;
            self.hover_item = hover;
            self.redraw();
        }
    }

    fn mouse_up(&mut self, _x: i32, _y: i32) {
        let should_save = self.save_on_mouse_up || self.dragging_slider;
        self.dragging_slider = false;
        self.dragging_scrollbar = false;
        self.save_on_mouse_up = false;
        if should_save {
            // 拖动 / 缩放 / 调透明度松手后保存位置、尺寸与透明度
            self.save_config_now();
        }
    }

    fn wheel(&mut self, delta: i32) {
        let height = self.hwnd.map(window_height).unwrap_or(600);
        // 每格约 30 像素
        self.scroll_by(-delta / 120 * 30, height);
    }

    fn key_down(&mut self, vk: u32, ctrl: bool) -> bool {
        if !ctrl {
            return false;
        }
        match vk {
            0x57 => {
                // Ctrl+W：关闭到托盘
                self.hide_to_tray();
                true
            }
            0x4D => {
                // Ctrl+M：最小化
                if let Some(hwnd) = self.hwnd {
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                            hwnd,
                            windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE,
                        );
                    }
                }
                true
            }
            0x4C => {
                // Ctrl+L：清空弹幕
                self.clear_danmu();
                true
            }
            _ => false,
        }
    }

    fn command(&mut self, id: u32, _code: u32) {
        match id {
            CMD_SHOW => self.show_from_tray(),
            CMD_HIDE => self.hide_to_tray(),
            CMD_CLEAR => self.clear_danmu(),
            CMD_RICH => {
                self.show_rich = !self.show_rich;
                self.save_config_now();
                self.redraw();
            }
            CMD_PAUSE => {
                let paused = !self.paused;
                self.set_paused(paused);
            }
            CMD_TOPMOST => {
                self.topmost = !self.topmost;
                if let Some(hwnd) = self.hwnd {
                    bilibili_ui::window::set_window_topmost(hwnd, self.topmost);
                }
                self.save_config_now();
            }
            CMD_LOCK => {
                let locked = !self.locked;
                self.set_locked(locked);
            }
            CMD_SWITCH_ROOM => {
                app::switch_room();
            }
            CMD_QUIT => {
                self.save_config_now();
                // 取出来在借用区外停掉，避免在全局状态借用期间 join 线程
                let client = app::with_app(|state| state.client.take());
                if let Some(mut client) = client {
                    client.stop();
                }
                if let Some(hwnd) = self.hwnd {
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                    }
                }
            }
            _ => {}
        }
    }

    fn tray_notify(&mut self, event: u32) {
        if event == WM_LBUTTONDBLCLK {
            let visible = self
                .hwnd
                .map(|h| unsafe {
                    windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(h).as_bool()
                })
                .unwrap_or(false);
            if visible {
                self.hide_to_tray();
            } else {
                self.show_from_tray();
            }
        } else if event == WM_RBUTTONUP {
            self.show_tray_menu();
        }
    }

    fn resize_direction(&self, x: i32, y: i32) -> ResizeDirection {
        self.resize_zone(x, y)
    }

    fn hotkey(&mut self, id: u32) {
        if id == HOTKEY_LOCK_ID {
            let locked = !self.locked;
            self.set_locked(locked);
        }
    }

    fn timer(&mut self) {
        self.pump_events();
    }

    fn closing(&mut self) -> bool {
        // 关闭时隐藏到托盘，不退出程序
        self.hide_to_tray();
        false
    }

    fn resized(&mut self, _width: i32, _height: i32) {
        self.dirty_layout = true;
    }
}

impl Drop for FloatDelegate {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd {
            bilibili_ui::window::unregister_hotkey(hwnd, HOTKEY_LOCK_ID as i32);
        }
    }
}

impl FloatDelegate {
    fn paint_title(&mut self, ctx: &mut PaintContext, width: i32) {
        let title_spec = FontSpec::new(13, true, theme::FONT_FAMILY);
        let status_spec = FontSpec::new(11, false, theme::FONT_FAMILY);

        // 右侧控件（滑块 + 最小化 + 关闭）先占位：窗口变窄时它们必须还在，
        // 标题和状态只能让路，否则就会压到滑块上。
        let slider_width = theme::OPACITY_SLIDER_WIDTH;
        let slider_x = width - 10 - theme::BUTTON_SIZE * 2 - 8 - 8 - slider_width;
        let slider_y = theme::TITLE_BAR_HEIGHT / 2;
        // 命中区比看上去那条细槽高得多：槽只有 4px 高、手柄才 12px，
        // 照着可见部分去点很难点中，这里把整个标题栏高度都算进去。
        self.slider_rect = (slider_x, 4, slider_width, theme::TITLE_BAR_HEIGHT - 8);

        // 标题这一侧能用的宽度：左边距 10，跟滑块之间再留 8 的空隙
        let limit = (slider_x - 10 - 8).max(0);
        let full = format!("\u{1F4AC} {}", self.room_title);
        let (full_width, _) = ctx.text.measure(&full, &title_spec);
        let (status_width, _) = ctx.text.measure(&self.status, &status_spec);
        let plan = plan_title(limit, full_width, status_width);

        let mut title_width = 0;
        if plan.max_title_width > 0 {
            let title = ellipsize(ctx.text, &full, &title_spec, plan.max_title_width);
            if !title.is_empty() {
                title_width = ctx.text.measure(&title, &title_spec).0;
                ctx.text
                    .draw(ctx.canvas, 10, 13, &title, &title_spec, theme::TITLE);
            }
        }

        // 状态（「已连接」这类补充信息）只在真的有地方的时候才画
        if plan.show_status && title_width > 0 {
            let status_x = 10 + title_width + 8;
            ctx.text.draw(
                ctx.canvas,
                status_x,
                15,
                &self.status,
                &status_spec,
                theme::PINK,
            );
        }

        ctx.canvas.fill_round_rect(
            slider_x as f32,
            (slider_y - 2) as f32,
            slider_width as f32,
            4.0,
            2.0,
            theme::GROOVE,
        );
        let ratio = (self.opacity - theme::OPACITY_MIN) as f32
            / (theme::OPACITY_MAX - theme::OPACITY_MIN) as f32;
        let handle_x = slider_x as f32 + ratio * (slider_width - 12) as f32 + 6.0;
        ctx.canvas
            .fill_circle(handle_x, slider_y as f32, 6.0, theme::PINK);

        // 最小化 / 关闭按钮
        let close_x = width - 10 - theme::BUTTON_SIZE;
        let min_x = close_x - theme::BUTTON_SIZE;
        self.min_rect = (min_x, 4, theme::BUTTON_SIZE, theme::BUTTON_SIZE);
        self.close_rect = (close_x, 4, theme::BUTTON_SIZE, theme::BUTTON_SIZE);

        let button_spec = FontSpec::new(14, false, theme::FONT_FAMILY);
        if self.hot == Some("min") {
            ctx.canvas.fill_round_rect(
                min_x as f32,
                4.0,
                theme::BUTTON_SIZE as f32,
                theme::BUTTON_SIZE as f32,
                4.0,
                theme::BORDER,
            );
        }
        ctx.text.draw_centered(
            ctx.canvas,
            min_x + theme::BUTTON_SIZE / 2,
            12,
            "—",
            &button_spec,
            theme::TEXT,
        );
        // 关闭按钮（各页面统一：悬停时红底白叉）
        bilibili_ui::buttons::draw_close_button(
            ctx.canvas,
            close_x,
            4,
            theme::BUTTON_SIZE,
            self.hot == Some("close"),
        );
    }

    fn paint_list(&mut self, ctx: &mut PaintContext, list_top: i32, list_bottom: i32, width: i32) {
        let name_spec = FontSpec::new(11, true, theme::FONT_FAMILY);
        let msg_spec = FontSpec::new(14, false, theme::FONT_FAMILY);
        let (_, line_height) = ctx.text.measure("Ag", &msg_spec);
        let line_height = line_height.max(14);

        let card_x = theme::LIST_MARGIN + theme::CARD_MARGIN_X;
        let card_width = width - 2 * theme::LIST_MARGIN - 2 * theme::CARD_MARGIN_X;

        ctx.canvas
            .set_clip(0, list_top, width, list_bottom - list_top);

        // 只画看得到的那几条：items 最多留 200 条，而列表里一次只看得见十几条，
        // 原来每条都要克隆一遍用户名 / 正文 / 折行结果（一帧几百次分配），
        // 纯属白忙。item 的 offset 是递增的，所以从「第一条可见」开始，
        // 一旦越过列表下沿就可以直接 break。
        let first_visible = self
            .items
            .iter()
            .position(|item| {
                list_top + theme::LIST_MARGIN + theme::CARD_MARGIN_Y + item.offset - self.scroll
                    + item.height
                    >= list_top
            })
            .unwrap_or(self.items.len());

        for index in first_visible..self.items.len() {
            let item = &self.items[index];
            let y =
                list_top + theme::LIST_MARGIN + theme::CARD_MARGIN_Y + item.offset - self.scroll;
            if y > list_bottom {
                break;
            }
            let height = item.height;
            let name_width = item.name_width;
            let color = item.color;

            let hovered = self.hover_item == Some(index);
            let bg = if hovered {
                theme::CARD_HOVER
            } else {
                theme::CARD_BG
            };
            let border = if hovered {
                theme::CARD_HOVER_BORDER
            } else {
                theme::CARD_BORDER
            };

            ctx.canvas.fill_round_rect(
                card_x as f32,
                y as f32,
                card_width as f32,
                height as f32,
                10.0,
                bg,
            );
            ctx.canvas.stroke_round_rect(
                card_x as f32,
                y as f32,
                card_width as f32,
                height as f32,
                10.0,
                border,
                1.0,
            );

            // 用户名胶囊
            let content_x = card_x + 1 + theme::CARD_PADDING_X;
            let content_y = y + 1 + theme::CARD_PADDING_Y;
            ctx.canvas.fill_round_rect(
                content_x as f32,
                content_y as f32,
                name_width as f32,
                theme::NAME_HEIGHT as f32,
                9.0,
                color,
            );
            // 垂直居中要用实测的行高：胶囊高 18px，而 11px 粗体的实际行高
            // 比 12px 大，写死 12 会把文字压到胶囊下沿（看着偏下）。
            let (_, name_height) = ctx.text.measure("Ag", &name_spec);
            ctx.text.draw_centered(
                ctx.canvas,
                content_x + name_width / 2,
                content_y + (theme::NAME_HEIGHT - name_height) / 2,
                &item.username,
                &name_spec,
                Color::rgb(0xff, 0xff, 0xff),
            );

            // 弹幕正文
            let text_x = content_x + name_width + theme::CARD_SPACING;
            let block_height = item.lines.len() as i32 * line_height;
            let text_y = content_y + (theme::NAME_HEIGHT.max(block_height) - block_height) / 2;
            for (line_index, line) in item.lines.iter().enumerate() {
                ctx.text.draw(
                    ctx.canvas,
                    text_x,
                    text_y + line_index as i32 * line_height,
                    line,
                    &msg_spec,
                    theme::MESSAGE,
                );
            }
        }

        ctx.canvas.clear_clip();

        // 滚动条
        let visible = list_bottom - list_top;
        self.scrollbar_handle = (0, 0, 0, 0);
        if self.content_height > visible && visible > 0 {
            let bar_width = SCROLLBAR_WIDTH;
            // 往里挪 SCROLLBAR_GAP，右边空出来给水平缩放热区
            let bar_x = width - bar_width - SCROLLBAR_GAP;
            let handle_height = self.scrollbar_handle_height(visible);
            let max_scroll = (self.content_height - visible).max(1);
            let handle_y = list_top
                + (self.scroll as f32 / max_scroll as f32 * (visible - handle_height) as f32)
                    as i32;
            ctx.canvas.fill_round_rect(
                bar_x as f32,
                handle_y as f32,
                bar_width as f32,
                handle_height as f32,
                4.0,
                theme::GROOVE,
            );
            // 记下手柄位置，鼠标按在它上面才能拖动
            self.scrollbar_handle = (bar_x, handle_y, bar_width, handle_height);
        }
    }

    fn paint_bottom(&mut self, ctx: &mut PaintContext, bottom_top: i32, width: i32) {
        let count_spec = FontSpec::new(11, false, theme::FONT_FAMILY);
        ctx.text.draw(
            ctx.canvas,
            10,
            bottom_top + (theme::BOTTOM_BAR_HEIGHT - 13) / 2,
            &format!("弹幕: {}", self.danmu_count),
            &count_spec,
            theme::COUNT,
        );

        // 清空按钮
        let button_spec = FontSpec::new(11, false, theme::FONT_FAMILY);
        let (text_width, text_height) = ctx.text.measure("清空", &button_spec);
        let button_width = text_width + 16;
        let button_height = 22;
        let button_x = width - 10 - button_width;
        let button_y = bottom_top + (theme::BOTTOM_BAR_HEIGHT - button_height) / 2;
        self.clear_rect = (button_x, button_y, button_width, button_height);

        ctx.canvas.fill_round_rect(
            button_x as f32,
            button_y as f32,
            button_width as f32,
            button_height as f32,
            3.0,
            if self.hot == Some("clear") {
                theme::GROOVE
            } else {
                theme::BORDER
            },
        );
        ctx.text.draw_centered(
            ctx.canvas,
            button_x + button_width / 2,
            button_y + (button_height - text_height) / 2,
            "清空",
            &button_spec,
            theme::TEXT,
        );
    }

    /// 命中某个弹幕卡片。
    fn hit_item(&self, x: i32, y: i32) -> Option<usize> {
        let height = self.hwnd.map(window_height).unwrap_or(600);
        let width = self.hwnd.map(window_width).unwrap_or(400);
        let (list_top, _list_bottom) = self.list_area(height);
        let card_x = theme::LIST_MARGIN + theme::CARD_MARGIN_X;
        let card_width = width - 2 * theme::LIST_MARGIN - 2 * theme::CARD_MARGIN_X;

        for (index, item) in self.items.iter().enumerate() {
            let item_y =
                list_top + theme::LIST_MARGIN + theme::CARD_MARGIN_Y + item.offset - self.scroll;
            if x >= card_x && x < card_x + card_width && y >= item_y && y < item_y + item.height {
                return Some(index);
            }
        }
        None
    }
}

/// 标题最多占多宽（再宽就截断）。
const TITLE_MAX_WIDTH: i32 = 200;
/// 标题窄到这个宽度以下就没有信息量了，干脆不画。
const TITLE_MIN_WIDTH: i32 = 32;
/// 标题与状态之间的空隙。
const TITLE_STATUS_GAP: i32 = 8;

/// 标题栏左侧「标题 + 状态」的排版计划。
///
/// 标题栏右边是滑块和两个按钮，它们是不能让路的；窗口一变窄，左侧就得
/// 按优先级退让：先丢掉状态，再把标题截断，最后连标题都不画。
struct TitlePlan {
    /// 标题最多能占多宽（0 表示不画）。
    max_title_width: i32,
    /// 标题右边是否还放得下状态。
    show_status: bool,
}

fn plan_title(limit: i32, full_width: i32, status_width: i32) -> TitlePlan {
    if limit < TITLE_MIN_WIDTH {
        return TitlePlan {
            max_title_width: 0,
            show_status: false,
        };
    }
    let title_width = full_width.min(TITLE_MAX_WIDTH);
    if title_width + TITLE_STATUS_GAP + status_width <= limit {
        return TitlePlan {
            max_title_width: title_width,
            show_status: true,
        };
    }
    // 放不下状态了：标题截断吃掉全部可用宽度
    TitlePlan {
        max_title_width: limit.min(TITLE_MAX_WIDTH),
        show_status: false,
    }
}

/// 按宽度逐字裁剪，被裁掉的部分用省略号表示。
fn ellipsize(text: &mut TextRenderer, s: &str, spec: &FontSpec, max_width: i32) -> String {
    if text.measure(s, spec).0 <= max_width {
        return s.to_string();
    }
    let mut chars: Vec<char> = s.chars().collect();
    loop {
        if chars.is_empty() {
            return String::new();
        }
        chars.pop();
        let candidate: String = chars.iter().chain(std::iter::once(&'…')).collect();
        if text.measure(&candidate, spec).0 <= max_width {
            return candidate;
        }
    }
}

/// 窗口宽度（逻辑像素）。
fn window_width(hwnd: HWND) -> i32 {
    bilibili_ui::window::window_logical_size(hwnd).0
}

/// 窗口高度（逻辑像素）。
fn window_height(hwnd: HWND) -> i32 {
    bilibili_ui::window::window_logical_size(hwnd).1
}

#[cfg(test)]
mod slider_tests {
    use super::*;
    use bilibili_ui::canvas::Canvas;
    use bilibili_ui::text::TextRenderer;
    use bilibili_ui::window::{InputContext, PaintContext};

    /// 只有明确的鉴权失败才需要重新登录；网络重试 / 放弃连接都不能清 cookie。
    #[test]
    fn only_auth_failure_requires_relogin() {
        let mut delegate =
            FloatDelegate::new("1".to_string(), "测试".to_string(), false, test_events());

        assert!(!delegate.handle_event(DanmuEvent::Status("正在登录".to_string())));
        assert!(!delegate.handle_event(DanmuEvent::Retrying {
            kind: RetryKind::FetchInfo,
            attempt: 1,
            max: 3,
            wait_secs: 5,
        }));
        assert_eq!(delegate.status, "获取失败，5秒后重试 (1/3)");
        assert!(!delegate.login_prompted);

        assert!(!delegate.handle_event(DanmuEvent::Retrying {
            kind: RetryKind::AllServersFailed,
            attempt: 2,
            max: 3,
            wait_secs: 10,
        }));
        assert_eq!(delegate.status, "所有服务器连接失败，10秒后重试 (2/3)");

        assert!(!delegate.handle_event(DanmuEvent::GaveUp {
            reason: "连接失败：请检查房间号或网络".to_string(),
        }));
        assert!(!delegate.login_prompted);

        assert!(delegate.handle_event(DanmuEvent::AuthFailed {
            reason: "认证失败: {\"code\":-101}".to_string(),
        }));
    }

    /// 用通道注入事件，`pump_events` 不应在借用区内重入全局状态导致 panic。
    #[test]
    fn pump_events_handles_retrying_without_panicking() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(DanmuEvent::Retrying {
            kind: RetryKind::FetchInfo,
            attempt: 1,
            max: 3,
            wait_secs: 5,
        })
        .unwrap();
        tx.send(DanmuEvent::Live(LiveEvent::Danmu {
            username: "u".to_string(),
            text: "hi".to_string(),
            color: "#ffffff".to_string(),
        }))
        .unwrap();

        let mut delegate = FloatDelegate::new("1".to_string(), "测试".to_string(), false, rx);
        delegate.pump_events();

        assert_eq!(delegate.status, "获取失败，5秒后重试 (1/3)");
        assert_eq!(delegate.items.len(), 1);
        assert!(!delegate.login_prompted);
    }

    /// 礼物等富事件默认不显示，打开开关后才进入列表。
    #[test]
    fn rich_events_hidden_by_default_and_shown_when_enabled() {
        let mut delegate =
            FloatDelegate::new("1".to_string(), "测试".to_string(), false, test_events());
        delegate.handle_live_event(LiveEvent::Gift {
            username: "土豪".to_string(),
            gift_name: "辣条".to_string(),
            num: 2,
        });
        assert!(delegate.items.is_empty(), "默认只显示弹幕");

        delegate.show_rich = true;
        delegate.handle_live_event(LiveEvent::Gift {
            username: "土豪".to_string(),
            gift_name: "辣条".to_string(),
            num: 2,
        });
        delegate.handle_live_event(LiveEvent::SuperChat {
            username: "老板".to_string(),
            text: "加油".to_string(),
            price: 30,
        });
        assert_eq!(delegate.items.len(), 2);
        assert!(delegate.items[0].text.contains("醒目留言"));
        assert!(delegate.items[1].text.contains("辣条"));
    }

    /// 暂停滚动：新弹幕先排队，继续后再插入顶部。
    #[test]
    fn pause_queues_danmu_until_resumed() {
        let mut delegate =
            FloatDelegate::new("1".to_string(), "测试".to_string(), false, test_events());
        delegate.set_paused(true);
        delegate.handle_live_event(LiveEvent::Danmu {
            username: "a".to_string(),
            text: "1".to_string(),
            color: "#ffffff".to_string(),
        });
        delegate.handle_live_event(LiveEvent::Danmu {
            username: "b".to_string(),
            text: "2".to_string(),
            color: "#ffffff".to_string(),
        });
        assert!(delegate.items.is_empty(), "暂停时列表不应变化");
        assert_eq!(delegate.danmu_count, 2, "暂停时仍应计数");

        delegate.set_paused(false);
        assert_eq!(delegate.items.len(), 2);
        assert_eq!(delegate.items[0].text, "2");
        assert_eq!(delegate.items[1].text, "1");
    }

    /// 热键切换鼠标穿透：锁定时窗口加上 WS_EX_TRANSPARENT，解锁后去掉。
    #[test]
    fn hotkey_toggles_click_through_style() {
        use bilibili_ui::window::{Window, WindowOptions};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TRANSPARENT,
        };

        let window = Window::new(
            Box::new(FloatDelegate::new(
                "1".to_string(),
                "测试".to_string(),
                false,
                test_events(),
            )),
            WindowOptions {
                title: "probe".to_string(),
                width: 400,
                height: 600,
                x: 0,
                y: 0,
                topmost: false,
                taskbar: false,
                visible: false,
                min_width: 250,
                min_height: 300,
                resize_border: 0,
            },
        )
        .expect("window");

        let mut delegate =
            FloatDelegate::new("1".to_string(), "测试".to_string(), false, test_events());
        delegate.hwnd = Some(window.hwnd);
        let mask = WS_EX_TRANSPARENT.0 as isize;
        let ex = || unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) };
        assert_eq!(ex() & mask, 0);

        delegate.hotkey(HOTKEY_LOCK_ID);
        assert!(delegate.locked);
        assert_ne!(ex() & mask, 0, "锁定时应加上 WS_EX_TRANSPARENT");

        delegate.hotkey(HOTKEY_LOCK_ID);
        assert!(!delegate.locked);
        assert_eq!(ex() & mask, 0, "解锁后应去掉 WS_EX_TRANSPARENT");
        window.destroy();
    }

    /// 隐藏 / 最小化时弹幕照收，但不能向窗口请求重绘。
    #[test]
    fn hidden_window_keeps_receiving_but_does_not_redraw() {
        use bilibili_ui::window::{Window, WindowOptions};
        use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE};

        let window = Window::new(
            Box::new(FloatDelegate::new(
                "1".to_string(),
                "测试".to_string(),
                false,
                test_events(),
            )),
            WindowOptions {
                title: "probe".to_string(),
                width: 400,
                height: 600,
                x: 0,
                y: 0,
                topmost: false,
                taskbar: false,
                visible: false,
                min_width: 250,
                min_height: 300,
                resize_border: 0,
            },
        )
        .expect("window");

        let (tx, rx) = std::sync::mpsc::channel();
        let mut delegate = FloatDelegate::new("1".to_string(), "测试".to_string(), false, rx);
        delegate.hwnd = Some(window.hwnd);
        tx.send(DanmuEvent::Live(LiveEvent::Danmu {
            username: "u".to_string(),
            text: "hi".to_string(),
            color: "#ffffff".to_string(),
        }))
        .unwrap();
        delegate.pump_events();
        assert_eq!(delegate.items.len(), 1, "隐藏时弹幕仍应写入列表");

        let posted = unsafe {
            let mut msg = MSG::default();
            PeekMessageW(
                &mut msg,
                Some(window.hwnd),
                bilibili_ui::window::WM_APP_REDRAW,
                bilibili_ui::window::WM_APP_REDRAW,
                PM_REMOVE,
            )
            .as_bool()
        };
        assert!(!posted, "隐藏 / 最小化时不应请求重绘");
        window.destroy();
    }

    /// 渲染一次，再模拟「按下 -> 移动」，看透明度有没有跟着变。
    /// 缩放区：四个角 + 几条边，右边的滚动条那一条不算。
    #[test]
    fn resize_zones_cover_corners_and_edges() {
        let mut delegate =
            FloatDelegate::new("1".to_string(), "测试".to_string(), false, test_events());
        let mut canvas = Canvas::new(400, 600);
        let mut renderer = TextRenderer::new(400, 600).unwrap();
        {
            let mut ctx = PaintContext {
                canvas: &mut canvas,
                text: &mut renderer,
                width: 400,
                height: 600,
            };
            delegate.paint(&mut ctx);
        }

        // 左上角 → 左上
        assert_eq!(
            delegate.resize_zone(3, 3),
            ResizeDirection::TopLeft,
            "左上角应该能缩放"
        );
        // 左下角 → 左下
        assert_eq!(
            delegate.resize_zone(3, 596),
            ResizeDirection::BottomLeft,
            "左下角应该能缩放"
        );
        // 右下角（手柄）→ 右下
        assert_eq!(
            delegate.resize_zone(397, 597),
            ResizeDirection::BottomRight,
            "右下角手柄应该能缩放"
        );
        // 左边 → 左
        assert_eq!(
            delegate.resize_zone(2, 300),
            ResizeDirection::Left,
            "左边缘应该能缩放"
        );
        // 下边 → 下
        assert_eq!(
            delegate.resize_zone(200, 597),
            ResizeDirection::Bottom,
            "下边缘应该能缩放"
        );
        // 右边留出来的空隙是水平缩放区
        assert_eq!(
            delegate.resize_zone(397, 300),
            ResizeDirection::Right,
            "右边缘应该能水平缩放"
        );
        // 滚动条自己占的那一条不能是缩放区
        assert_eq!(
            delegate.resize_zone(385, 300),
            ResizeDirection::None,
            "滚动条那一列不能是缩放区"
        );
        // 标题栏的按钮不能是缩放区
        assert_eq!(
            delegate.resize_zone(delegate.close_rect.0 + 4, delegate.close_rect.1 + 4),
            ResizeDirection::None,
            "关闭按钮不能被缩放区抢走"
        );
    }

    /// 标题栏窄了要会自动退让：放不下状态就先丢状态，再窄就截断标题。
    #[test]
    fn title_plan_gives_way_to_slider_and_buttons() {
        // 地方够：标题（>200 也按 200 算）+ 状态都能放下
        let plan = plan_title(400, 260, 50);
        assert_eq!(plan.max_title_width, TITLE_MAX_WIDTH);
        assert!(plan.show_status, "宽度充足时状态应该显示");

        // 只放得下标题：状态让位
        let plan = plan_title(200, 200, 50);
        assert!(!plan.show_status, "放不下时状态应该先隐藏");
        assert_eq!(plan.max_title_width, 200, "标题最多占满可用宽度");

        // 很窄：标题截断（可用宽度都给它）
        let plan = plan_title(82, 260, 60);
        assert!(!plan.show_status);
        assert_eq!(plan.max_title_width, 82);

        // 极窄：连标题都不画，只留滑块和按钮
        let plan = plan_title(12, 260, 60);
        assert_eq!(plan.max_title_width, 0);
        assert!(!plan.show_status);
    }

    /// 窗口缩到最窄时，标题 / 状态不能压到右侧的滑块与按钮上。
    #[test]
    fn narrow_window_hides_text_instead_of_overlapping() {
        let mut delegate = FloatDelegate::new(
            "1".to_string(),
            "【主舞台】PGL新加坡Major 这是一段很长的直播间标题".to_string(),
            false,
            test_events(),
        );
        delegate.status = "已连接".to_string();

        let (width, height) = (250, 400);
        let mut canvas = Canvas::new(width, height);
        let mut renderer = TextRenderer::new(width, height).unwrap();
        {
            let mut ctx = PaintContext {
                canvas: &mut canvas,
                text: &mut renderer,
                width,
                height,
            };
            delegate.paint(&mut ctx);
        }

        let slider_x = delegate.slider_rect.0;
        assert!(slider_x > 60, "滑块应该在右边，实际 x = {}", slider_x);

        // 标题最多画到 slider_x - 18（左边距 10 + 空隙 8），
        // 这段空隙里不该有任何文字像素（文字只会是 Title / Pink，都不是背景色）
        let bg = [
            theme::CONTAINER.b,
            theme::CONTAINER.g,
            theme::CONTAINER.r,
            255,
        ];
        let gap_start = slider_x - 7;
        let gap_end = slider_x - 1;
        for y in 6..34 {
            for x in gap_start..gap_end {
                let index = ((y * width + x) * 4) as usize;
                let pixel = &canvas.pixels()[index..index + 4];
                assert_eq!(
                    pixel, bg,
                    "标题栏 ({}, {}) 被文字压住了：滑块左边不该有内容",
                    x, y
                );
            }
        }
    }

    /// 临时：把标题栏按不同宽度渲染成 bmp，人工看一眼有没有压字。
    #[test]
    #[ignore]
    fn dump_title_bar_snapshots() {
        for width in [400, 340, 300, 250] {
            let mut delegate = FloatDelegate::new(
                "1".to_string(),
                "【主舞台】PGL新加坡Major".to_string(),
                false,
                test_events(),
            );
            delegate.status = "已连接".to_string();
            for i in 0..12 {
                delegate.push_danmu(
                    format!("观众{}", i),
                    "这是一条测试弹幕".to_string(),
                    theme::BLUE,
                );
            }
            delegate.dirty_layout = true;
            let height = 220;
            let mut canvas = Canvas::new(width, height);
            let mut renderer = TextRenderer::new(width, height).unwrap();
            {
                let mut ctx = PaintContext {
                    canvas: &mut canvas,
                    text: &mut renderer,
                    width,
                    height,
                };
                delegate.paint(&mut ctx);
            }
            let path = format!("{}/titlebar_{}.bmp", std::env::temp_dir().display(), width);
            write_bmp(&path, &canvas, (0xf0, 0xf0, 0xf0));
            eprintln!("wrote {}", path);
        }
    }

    /// 把预乘 alpha 的画布合成到纯色背景上，存成 24 位 BMP（便于看图）。
    fn write_bmp(path: &str, canvas: &Canvas, bg: (u8, u8, u8)) {
        let (w, h) = (canvas.width, canvas.height);
        let row = ((w * 3 + 3) / 4 * 4) as usize;
        let mut out = vec![0u8; row * h as usize];
        let pixels = canvas.pixels();
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let a = pixels[i + 3] as f32 / 255.0;
                let comp = |src: u8, dst: u8| (src as f32 + dst as f32 * (1.0 - a)) as u8;
                let b = comp(pixels[i], bg.2);
                let g = comp(pixels[i + 1], bg.1);
                let r = comp(pixels[i + 2], bg.0);
                let o = (h - 1 - y) as usize * row + x as usize * 3;
                out[o] = b;
                out[o + 1] = g;
                out[o + 2] = r;
            }
        }
        let mut file = Vec::new();
        file.extend_from_slice(b"BM");
        file.extend_from_slice(&(14u32 + 40 + out.len() as u32).to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&(14u32 + 40).to_le_bytes());
        file.extend_from_slice(&40u32.to_le_bytes());
        file.extend_from_slice(&w.to_le_bytes());
        file.extend_from_slice(&h.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&24u16.to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&(out.len() as u32).to_le_bytes());
        for _ in 0..4 {
            file.extend_from_slice(&0u32.to_le_bytes());
        }
        file.extend_from_slice(&out);
        std::fs::write(path, file).unwrap();
    }

    /// 滚动条手柄可以拖着滚动弹幕列表。
    #[test]
    fn scrollbar_can_be_dragged() {
        let mut delegate =
            FloatDelegate::new("1".to_string(), "测试".to_string(), false, test_events());
        let mut canvas = Canvas::new(400, 600);
        let mut renderer = TextRenderer::new(400, 600).unwrap();
        {
            let mut ctx = PaintContext {
                canvas: &mut canvas,
                text: &mut renderer,
                width: 400,
                height: 600,
            };
            delegate.paint(&mut ctx);
        }

        // 没有内容时没有滚动条
        assert_eq!(delegate.scrollbar_handle.2, 0);

        // 塞足够多的弹幕，让列表能滚
        for i in 0..80 {
            delegate.push_danmu(
                format!("用户{}", i),
                format!("这是第 {} 条测试弹幕", i),
                theme::BLUE,
            );
        }
        delegate.dirty_layout = true;
        {
            let mut ctx = PaintContext {
                canvas: &mut canvas,
                text: &mut renderer,
                width: 400,
                height: 600,
            };
            delegate.paint(&mut ctx);
        }

        let handle = delegate.scrollbar_handle;
        assert!(handle.2 > 0, "应该画出滚动条");
        assert!(handle.3 > 0, "应该画出手柄");

        let ctx = InputContext {
            hwnd: HWND(std::ptr::null_mut()),
        };
        // 按在手柄上
        let action = delegate.mouse_down(handle.0 + 2, handle.1 + 2, &ctx);
        assert!(
            delegate.dragging_scrollbar,
            "按下滚动条手柄后应该进入拖动状态"
        );
        assert_eq!(action, MouseAction::None);

        // 往下拖，滚动量应该变大
        delegate.mouse_move(handle.0 + 2, handle.1 + 60);
        assert!(delegate.scroll > 0, "拖动滚动条应该让列表滚动");
    }

    /// 按住左键不动，光标不应该从缩放箭头变成别的样子。
    #[test]
    fn cursor_keeps_resize_arrow_while_holding_button() {
        let _desktop_guard = bilibili_ui::window::DESKTOP_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

        // 把隐藏窗口挪到「真实鼠标」的位置，让探针和真实场景一致
        let mut real = POINT { x: 0, y: 0 };
        unsafe {
            let _ = GetCursorPos(&mut real);
        }
        let (wx, wy) = (real.x - 200, real.y - 597);
        use bilibili_ui::window::Window;
        use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetCursor, LoadCursorW, SendMessageW, IDC_SIZENS, WM_LBUTTONDOWN,
        };

        let window = Window::new(
            Box::new(FloatDelegate::new(
                "1".to_string(),
                "测试".to_string(),
                false,
                test_events(),
            )),
            bilibili_ui::window::WindowOptions {
                title: "probe".to_string(),
                width: 400,
                height: 600,
                x: wx,
                y: wy,
                topmost: false,
                taskbar: false,
                visible: false,
                min_width: 250,
                min_height: 300,
                resize_border: 0,
            },
        )
        .expect("window");

        unsafe {
            // 发完消息后把队列泵一遍，保证消息真的被处理过
            fn pump() {
                unsafe {
                    loop {
                        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
                        let ok = windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                            &mut msg,
                            None,
                            0,
                            0,
                            windows::Win32::UI::WindowsAndMessaging::PM_REMOVE,
                        )
                        .as_bool();
                        if !ok {
                            break;
                        }
                        let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                        let _ = windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
                    }
                }
            }

            let sizens = LoadCursorW(None, IDC_SIZENS)
                .map(|c| c.0 as usize)
                .unwrap_or(0);

            // 1) 先把光标明确设成竖直缩放箭头（基线）
            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(
                LoadCursorW(None, IDC_SIZENS).unwrap(),
            ));
            let before = GetCursor().0 as usize;
            eprintln!("按住前 cursor = {} (SIZENS={})", before, sizens);
            assert_eq!(before, sizens, "基线：应该是竖直缩放光标");

            // 2) 在窗口底边按下左键（不移动）
            let lparam = LPARAM(((597u32) << 16 | (200u32 & 0xffff)) as isize);
            eprintln!("窗口位置 = ({}, {})", wx, wy);
            SendMessageW(window.hwnd, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lparam));
            pump();
            let after = GetCursor().0 as usize;
            eprintln!("按住后 cursor = {} (SIZENS={})", after, sizens);

            assert_eq!(after, sizens, "按住左键后光标不应该变成别的样子");
        }
    }

    #[test]
    fn slider_drag_changes_opacity() {
        let mut delegate =
            FloatDelegate::new("1".to_string(), "测试".to_string(), false, test_events());
        let mut canvas = Canvas::new(400, 600);
        let mut renderer = TextRenderer::new(400, 600).unwrap();
        {
            let mut ctx = PaintContext {
                canvas: &mut canvas,
                text: &mut renderer,
                width: 400,
                height: 600,
            };
            delegate.paint(&mut ctx);
        }

        let slider = delegate.slider_rect;
        println!("slider_rect = {:?}", slider);
        assert!(slider.2 > 0, "滑块位置没算出来");

        let ctx = InputContext {
            hwnd: HWND(std::ptr::null_mut()),
        };

        // 按在滑块最左边（应该把透明度拉到最小）
        let action = delegate.mouse_down(slider.0 + 2, slider.1 + slider.3 / 2, &ctx);
        println!(
            "mouse_down -> {:?}, dragging_slider={}",
            action, delegate.dragging_slider
        );
        assert!(delegate.dragging_slider, "按下后没有进入拖动状态");

        let before = delegate.opacity;
        delegate.mouse_move(slider.0 + 2, slider.1 + slider.3 / 2);
        println!("opacity: {} -> {}", before, delegate.opacity);

        // 再往右拖
        delegate.mouse_move(slider.0 + slider.2 - 4, slider.1 + slider.3 / 2);
        println!("opacity after drag right: {}", delegate.opacity);

        assert_ne!(delegate.opacity, before, "拖动滑块没有改变透明度");
    }
}

#[cfg(test)]
mod paint_bench {
    use super::*;
    use bilibili_ui::canvas::Canvas;
    use bilibili_ui::text::TextRenderer;
    use bilibili_ui::window::PaintContext;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn paint_cost() {
        let mut delegate = FloatDelegate::new(
            "1".to_string(),
            "【主舞台】PGL新加坡Major".to_string(),
            false,
            test_events(),
        );
        delegate.status = "已连接".to_string();
        for i in 0..200 {
            delegate.push_danmu(
                format!("观众{}", i),
                "这是一条测试弹幕，稍微长一点点内容".to_string(),
                theme::BLUE,
            );
        }
        delegate.dirty_layout = true;
        let (width, height) = (400, 600);
        let mut canvas = Canvas::new(width, height);
        let mut renderer = TextRenderer::new(width, height).unwrap();

        // 首次（含排版）
        let t0 = Instant::now();
        {
            let mut ctx = PaintContext {
                canvas: &mut canvas,
                text: &mut renderer,
                width,
                height,
            };
            delegate.paint(&mut ctx);
        }
        eprintln!("首次 paint（含 layout）: {:?}", t0.elapsed());

        // 单独测一次排版（换宽度时的开销）
        let mut renderer2 = TextRenderer::new(width, height).unwrap();
        for w in [380, 360, 340] {
            let t = Instant::now();
            delegate.layout_items(&mut renderer2, w);
            eprintln!("layout_items({}) 一次: {:?}", w, t.elapsed());
        }
        delegate.dirty_layout = true;

        let mut total = std::time::Duration::ZERO;
        let n = 20;
        for _ in 0..n {
            let t = Instant::now();
            {
                let mut ctx = PaintContext {
                    canvas: &mut canvas,
                    text: &mut renderer,
                    width,
                    height,
                };
                delegate.paint(&mut ctx);
            }
            total += t.elapsed();
        }
        eprintln!("平均 paint: {:?}", total / n);
    }
}

#[cfg(test)]
mod resize_bench {
    use super::*;
    use bilibili_ui::window::{Window, WindowOptions};
    use std::time::Instant;
    use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetCursorPos, PeekMessageW, SendMessageW, SetWindowPos, TranslateMessage,
        MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_NOZORDER, WM_LBUTTONDOWN, WM_LBUTTONUP,
    };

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

    #[test]
    #[ignore]
    fn resize_step_cost() {
        unsafe {
            let mut real = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut real);
            let mut delegate = FloatDelegate::new(
                "1".to_string(),
                "【主舞台】PGL新加坡Major".to_string(),
                false,
                test_events(),
            );
            for i in 0..200 {
                delegate.push_danmu(
                    format!("观众{}", i),
                    "这是一条测试弹幕，稍微长一点点内容".to_string(),
                    theme::BLUE,
                );
            }
            delegate.status = "已连接".to_string();
            let window = Window::new(
                Box::new(delegate),
                WindowOptions {
                    title: "bench".to_string(),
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

            // 在右边缘按下 -> 进入缩放（走真实的缩放状态）
            SendMessageW(
                window.hwnd,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(LPARAM(((300 << 16) | 397) as isize)),
            );
            pump();

            // 用 SetWindowPos 一步步改宽度，模拟拖右边缘
            let mut worst = std::time::Duration::ZERO;
            let mut total = std::time::Duration::ZERO;
            let mut n = 0u32;
            for step in 0..80 {
                let w = 250 + step * 3;
                let t = Instant::now();
                let _ = SetWindowPos(
                    window.hwnd,
                    None,
                    0,
                    0,
                    w,
                    600,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                pump();
                let d = t.elapsed();
                total += d;
                worst = worst.max(d);
                n += 1;
            }
            // 松手
            let t = Instant::now();
            SendMessageW(
                window.hwnd,
                WM_LBUTTONUP,
                Some(WPARAM(0)),
                Some(LPARAM(((300 << 16) | 397) as isize)),
            );
            pump();
            eprintln!(
                "缩放每步: 平均 {:?}, 最慢 {:?}; 松手 {:?}",
                total / n,
                worst,
                t.elapsed()
            );
            window.destroy();
        }
    }
}
