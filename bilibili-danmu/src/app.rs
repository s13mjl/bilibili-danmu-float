//! 应用主流程：登录 → 输入房间 → 悬浮窗。

use crate::float_window::FloatDelegate;
use crate::login_dialog::LoginDelegate;
use crate::manual_cookie::ManualCookieDelegate;
use crate::room_dialog::RoomDelegate;
use bilibili_core::danmu_client::DanmuClient;
use bilibili_ui::window::{run_message_loop, Window};

/// 全局应用状态。
pub struct AppState {
    /// 登录得到的 cookie。
    pub cookie: String,
    /// 弹幕悬浮窗。
    pub float: Option<Window>,
    /// 登录对话框。
    pub login: Option<Window>,
    /// 手动输入 Cookie 对话框。
    pub manual_cookie: Option<Window>,
    /// 房间输入对话框。
    pub room_input: Option<Window>,
    /// 弹幕客户端。
    pub client: Option<DanmuClient>,
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            cookie: String::new(),
            float: None,
            login: None,
            manual_cookie: None,
            room_input: None,
            client: None,
        }
    }
}

thread_local! {
    /// 全局应用状态（只在 UI 线程访问）。
    static APP: std::cell::RefCell<Option<AppState>> = std::cell::RefCell::new(None);
}

/// 访问全局状态。
pub fn with_app<T>(f: impl FnOnce(&mut AppState) -> T) -> T {
    APP.with(|app| {
        let mut guard = app.borrow_mut();
        let state = guard.get_or_insert_with(AppState::default);
        f(state)
    })
}

/// 命令行参数。
#[derive(Debug, Default, Clone)]
pub struct Options {
    /// 直接打开某个房间（跳过扫码登录）。
    pub room: Option<String>,
    /// 演示模式：注入示例弹幕，便于离线查看界面。
    pub demo: bool,
    /// 只打开房间输入对话框（跳过扫码登录，便于调试界面）。
    pub input_only: bool,
}

/// 解析命令行参数。
pub fn parse_args() -> Options {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--room" | "-r" => {
                if let Some(room) = args.next() {
                    options.room = Some(room);
                }
            }
            "--demo" => options.demo = true,
            "--input" => options.input_only = true,
            _ => {}
        }
    }
    options
}

/// 启动应用。
pub fn run() {
    let options = parse_args();

    if options.input_only {
        // 只显示房间输入对话框（调试界面用）
        show_room_input();
    } else if let Some(room) = options.room {
        // 直接进入弹幕悬浮窗（跳过登录）
        show_float_window(&room, &format!("直播间 {}", room), options.demo);
    } else {
        // 第一个弹窗统一是登录框：
        // 本机存过可用 cookie 时会多一个「使用已有 cookie 登录」入口，
        // 否则就只显示 Edge 一键登录 + 手动输入 cookie。
        show_login();
    }

    // 关闭所有窗口时退出消息循环
    run_message_loop();
}

/// 对话框种类（用来收口各入口的窗口清理）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogKind {
    Login,
    ManualCookie,
    RoomInput,
}

/// 取出并销毁当前所有对话框，再把新窗口放进指定槽位。
///
/// 所有 `show_*` 都走这里，避免「先建新、后忘删旧」导致叠窗。
fn install_dialog(kind: DialogKind, window: Window) {
    let old = with_app(|app| {
        let login = app.login.take();
        let manual = app.manual_cookie.take();
        let room = app.room_input.take();
        match kind {
            DialogKind::Login => app.login = Some(window),
            DialogKind::ManualCookie => app.manual_cookie = Some(window),
            DialogKind::RoomInput => app.room_input = Some(window),
        }
        (login, manual, room)
    });
    destroy_dialogs(old);
}

fn destroy_dialogs(dialogs: (Option<Window>, Option<Window>, Option<Window>)) {
    if let Some(window) = dialogs.0 {
        window.destroy();
    }
    if let Some(window) = dialogs.1 {
        window.destroy();
    }
    if let Some(window) = dialogs.2 {
        window.destroy();
    }
}

/// 打开扫码登录对话框。
pub fn show_login() {
    // 三个按钮一直都在（没有存过 cookie 时「使用已存放的 cookie 登录」置灰），
    // 对话框高度固定。
    let height = crate::login_dialog::dialog_height();

    let (x, y) = center_position(460, height);
    let window = Window::new(
        Box::new(LoginDelegate::new()),
        bilibili_ui::window::WindowOptions {
            title: "哔哩哔哩弹幕悬浮窗 - 登录".to_string(),
            width: 460,
            height,
            x,
            y,
            topmost: true,
            taskbar: true,
            visible: true,
            min_width: 460,
            min_height: height,
            // 对话框大小固定，不用缩放热区
            resize_border: 0,
        },
    );

    if let Some(window) = window {
        install_dialog(DialogKind::Login, window);
    }
}
/// 打开「手动输入 Cookie」对话框。
pub fn show_manual_cookie() {
    let (x, y) = center_position(
        crate::manual_cookie::WIDTH,
        crate::manual_cookie::HEIGHT,
    );
    let window = Window::new(
        Box::new(ManualCookieDelegate::new()),
        bilibili_ui::window::WindowOptions {
            title: "哔哩哔哩弹幕悬浮窗 - 手动输入 Cookie".to_string(),
            width: crate::manual_cookie::WIDTH,
            height: crate::manual_cookie::HEIGHT,
            x,
            y,
            topmost: true,
            taskbar: true,
            visible: true,
            min_width: crate::manual_cookie::WIDTH,
            min_height: crate::manual_cookie::HEIGHT,
            resize_border: 6,
        },
    );

    if let Some(window) = window {
        install_dialog(DialogKind::ManualCookie, window);
    }
}

/// 登录成功后打开房间输入对话框。
pub fn show_room_input() {
    let (x, y) = center_position(480, 340);
    let window = Window::new(
        Box::new(RoomDelegate::new()),
        bilibili_ui::window::WindowOptions {
            title: "哔哩哔哩弹幕悬浮窗 - 输入直播间".to_string(),
            width: 480,
            height: 340,
            x,
            y,
            topmost: true,
            taskbar: true,
            visible: true,
            min_width: 480,
            min_height: 340,
            // 对话框大小固定，不用缩放热区
            resize_border: 0,
        },
    );

    if let Some(window) = window {
        install_dialog(DialogKind::RoomInput, window);
    }
}

/// 打开弹幕悬浮窗。
pub fn show_float_window(room_id: &str, title: &str, demo: bool) {
    let (x, y) = center_position(400, 600);
    let cookie = with_app(|app| app.cookie.clone());

    let (tx, rx) = std::sync::mpsc::channel();
    let mut client = DanmuClient::new(room_id, &cookie, tx);
    client.start();

    let window = Window::new(
        Box::new(FloatDelegate::new(
            room_id.to_string(),
            title.to_string(),
            demo,
            rx,
        )),
        bilibili_ui::window::WindowOptions {
            title: format!("哔哩哔哩弹幕悬浮窗 - {}", title),
            width: 400,
            height: 600,
            x,
            y,
            topmost: true,
            taskbar: true,
            visible: true,
            min_width: 250,
            min_height: 300,
            // 缩放区由弹幕窗自己划（四个角 + 几条边 + 右下角手柄），
            // 框架的边缘规则会把右边的滚动条也当成缩放区，滚动条就点不动了
            resize_border: 0,
        },
    );

    match window {
        Some(window) => {
            // 先换上新窗口 / 新连接，再把旧的收尾（借用区外销毁）
            let (old_float, old_client, old_dialogs) = with_app(|app| {
                let old_float = app.float.replace(window);
                let old_client = app.client.replace(client);
                let old_dialogs = (
                    app.login.take(),
                    app.manual_cookie.take(),
                    app.room_input.take(),
                );
                (old_float, old_client, old_dialogs)
            });
            if let Some(old) = old_float {
                old.destroy();
            }
            if let Some(mut old_client) = old_client {
                old_client.stop();
            }
            destroy_dialogs(old_dialogs);
        }
        None => {
            client.stop();
        }
    }
}

/// 屏幕中心位置。
pub fn center_position(width: i32, height: i32) -> (i32, i32) {
    unsafe {
        use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, HORZRES, VERTRES};

        let hdc = GetDC(None);
        let screen_w = GetDeviceCaps(Some(hdc), HORZRES);
        let screen_h = GetDeviceCaps(Some(hdc), VERTRES);
        let _ = windows::Win32::Graphics::Gdi::ReleaseDC(None, hdc);
        ((screen_w - width) / 2, (screen_h - height) / 2)
    }
}
