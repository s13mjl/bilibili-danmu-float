//! 分层（半透明）无边框窗口基础设施。
//!
//! 窗口用 `WS_POPUP | WS_EX_LAYERED` 创建，内容由 [`crate::canvas::Canvas`] 自绘，
//! 通过 `UpdateLayeredWindow` 逐像素合成到桌面。
//!
//! 窗口状态（画布、文本渲染器、委托）都放在一个全局注册表里，窗口过程按
//! `GWLP_USERDATA` 里的 key 取用；所有访问都发生在 UI 线程。

use crate::canvas::Canvas;
use crate::text::{DibSurface, TextRenderer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Graphics::Gdi::{
    GetDC, GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, ReleaseDC, SetBkColor, SetTextColor,
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, IsIconic, LoadCursorW, MessageBoxW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT,
    HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_IBEAM, IDYES,
    MA_ACTIVATE, MB_ICONQUESTION, MB_YESNO, MESSAGEBOX_STYLE, MINMAXINFO, MSG, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_MINIMIZE, SW_SHOW, ULW_ALPHA,
    WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_HOTKEY, WM_IME_CHAR, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE,
    WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SETICON, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP,
};

/// 鼠标按下的处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// 不处理。
    None,
    /// 开始拖动窗口。
    Drag,
    /// 开始调整窗口大小。
    Resize,
}

/// 绘制上下文。
pub struct PaintContext<'a> {
    pub canvas: &'a mut Canvas,
    pub text: &'a mut TextRenderer,
    pub width: i32,
    pub height: i32,
}

/// 输入事件上下文。
#[derive(Debug, Clone, Copy)]
pub struct InputContext {
    pub hwnd: HWND,
}

/// 缩放方向：鼠标停在窗口的哪个位置可以往哪个方向拖。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeDirection {
    /// 不是缩放区。
    None,
    /// 左边缘。
    Left,
    /// 右边缘。
    Right,
    /// 上边缘。
    Top,
    /// 下边缘。
    Bottom,
    /// 左上角。
    TopLeft,
    /// 右上角。
    TopRight,
    /// 左下角。
    BottomLeft,
    /// 右下角。
    BottomRight,
}

impl ResizeDirection {
    /// 这个方向对应的鼠标光标。
    pub fn cursor(self) -> windows::core::PCWSTR {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDC_ARROW, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE,
        };
        match self {
            ResizeDirection::None => IDC_ARROW,
            ResizeDirection::Left | ResizeDirection::Right => IDC_SIZEWE,
            ResizeDirection::Top | ResizeDirection::Bottom => IDC_SIZENS,
            ResizeDirection::TopLeft | ResizeDirection::BottomRight => IDC_SIZENWSE,
            ResizeDirection::TopRight | ResizeDirection::BottomLeft => IDC_SIZENESW,
        }
    }
}

/// 窗口行为委托。
pub trait Delegate {
    /// 窗口创建完成。
    fn created(&mut self, _ctx: &InputContext) {}
    /// 绘制。
    fn paint(&mut self, _ctx: &mut PaintContext) {}
    /// 鼠标按下，返回是否由窗口框架处理（拖动/缩放）。
    fn mouse_down(&mut self, _x: i32, _y: i32, _ctx: &InputContext) -> MouseAction {
        MouseAction::None
    }
    /// 鼠标移动。
    fn mouse_move(&mut self, _x: i32, _y: i32) {}
    /// 鼠标释放。
    fn mouse_up(&mut self, _x: i32, _y: i32) {}
    /// 鼠标滚轮。
    fn wheel(&mut self, _delta: i32) {}
    /// 键盘按下，返回 true 表示已处理。
    fn key_down(&mut self, _vk: u32, _ctrl: bool) -> bool {
        false
    }
    /// 输入了一个字符（普通按键 / 输入法提交），返回 true 表示已处理。
    fn char_input(&mut self, _ch: char) -> bool {
        false
    }
    /// 鼠标是否停在文本输入区域（用于把光标换成 I 形）。
    fn wants_text_cursor(&self, _x: i32, _y: i32) -> bool {
        false
    }
    /// 鼠标停在「可以拖动改变大小」的区域时，往哪个方向拖。
    ///
    /// 委托可以自己划定缩放区（比如右下角手柄、四个角），框架会按这个方向
    /// 显示对应的缩放光标，并在拖动时只改该改的那几条边。
    ///
    /// 返回 `None` 表示这里不是缩放区；框架**不会**再用自己的边缘规则兜底 ——
    /// 委托说了算，免得窗口上别的控件（滚动条、按钮）被误判成缩放区。
    fn resize_direction(&self, _x: i32, _y: i32) -> ResizeDirection {
        ResizeDirection::None
    }
    /// 菜单 / 托盘命令。
    fn command(&mut self, _id: u32, _code: u32) {}
    /// 托盘图标回调（事件见 WM_TRAY_*）。
    fn tray_notify(&mut self, _event: u32) {}
    /// 全局热键触发（id 为 RegisterHotKey 时传入的编号）。
    fn hotkey(&mut self, _id: u32) {}
    /// 定时器。
    fn timer(&mut self) {}
    /// 关闭请求，返回 false 表示阻止关闭。
    fn closing(&mut self) -> bool {
        true
    }
    /// 窗口尺寸变化。
    fn resized(&mut self, _width: i32, _height: i32) {}
}

/// 窗口创建参数。
#[derive(Debug, Clone)]
pub struct WindowOptions {
    pub title: String,
    pub width: i32,
    pub height: i32,
    pub x: i32,
    pub y: i32,
    /// 是否置顶。
    pub topmost: bool,
    /// 是否出现在任务栏。
    pub taskbar: bool,
    /// 初始是否显示。
    pub visible: bool,
    /// 最小宽度 / 最小高度。
    pub min_width: i32,
    pub min_height: i32,
    /// 边缘可拖拽缩放的厚度（像素）；0 表示不可缩放。
    pub resize_border: i32,
}

impl Default for WindowOptions {
    fn default() -> Self {
        WindowOptions {
            title: String::new(),
            width: 400,
            height: 600,
            x: 100,
            y: 100,
            topmost: true,
            taskbar: true,
            visible: true,
            min_width: 0,
            min_height: 0,
            resize_border: 0,
        }
    }
}

/// 逻辑像素 → 物理像素（四舍五入）。
fn logical_to_px(logical: i32, scale: f32) -> i32 {
    (logical as f32 * scale).round().max(1.0) as i32
}

/// 物理像素 → 逻辑像素（四舍五入，至少 1）。
fn physical_to_logical(physical: i32, scale: f32) -> i32 {
    if physical <= 0 {
        return 0;
    }
    ((physical as f32) / scale).round().max(1.0) as i32
}

/// 系统 DPI 对应的缩放因子（96 DPI = 1.0）。
fn system_scale() -> f32 {
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// 某个窗口当前所在显示器的 DPI 缩放因子。
fn window_scale(hwnd: HWND, fallback: f32) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        fallback
    } else {
        dpi as f32 / 96.0
    }
}

/// 某个显示器的 DPI 缩放因子。
fn monitor_scale(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> f32 {
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    let ok =
        unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok();
    if ok && dpi_x > 0 {
        dpi_x as f32 / 96.0
    } else {
        system_scale()
    }
}

/// 窗口的物理尺寸换算成逻辑尺寸。
pub fn window_logical_size(hwnd: HWND) -> (i32, i32) {
    let mut rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    let scale = with_state_by_hwnd(hwnd, |state| state.scale).unwrap_or_else(|| {
        let s = window_scale(hwnd, system_scale());
        if s > 0.0 {
            s
        } else {
            1.0
        }
    });
    (
        physical_to_logical(rect.right - rect.left, scale),
        physical_to_logical(rect.bottom - rect.top, scale),
    )
}

/// 按句柄找到窗口状态并访问。
fn with_state_by_hwnd<T>(hwnd: HWND, f: impl FnOnce(&mut WindowState) -> T) -> Option<T> {
    REGISTRY.with(|registry| {
        let mut guard = registry.borrow_mut();
        let map = guard.as_mut()?;
        for state in map.values_mut() {
            if state.hwnd == hwnd {
                return Some(f(state));
            }
        }
        None
    })
}

/// 把逻辑尺寸的窗口居中到鼠标所在显示器的工作区，返回物理屏幕坐标。
pub fn center_on_cursor_monitor(width: i32, height: i32) -> (i32, i32) {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let scale = monitor_scale(monitor);
            let w = logical_to_px(width, scale);
            let h = logical_to_px(height, scale);
            let work = info.rcWork;
            let work_w = work.right - work.left;
            let work_h = work.bottom - work.top;
            return (
                work.left + ((work_w - w) / 2).max(0),
                work.top + ((work_h - h) / 2).max(0),
            );
        }
    }
    // 兜底：主屏
    unsafe {
        let screen_w = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN,
        );
        let screen_h = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN,
        );
        ((screen_w - width) / 2, (screen_h - height) / 2)
    }
}

/// 给定物理屏幕矩形，是否至少有一部分落在某个显示器的可见工作区内。
pub fn rect_visible_on_any_monitor(x: i32, y: i32, width: i32, height: i32) -> bool {
    unsafe {
        let rect = RECT {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
        if monitor.0.is_null() {
            return false;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let work = info.rcWork;
        // 标题栏（顶部 40 逻辑像素）至少要有一部分在工作区内，用户才抓得到窗口
        let title_bottom = y + logical_to_px(40, monitor_scale(monitor));
        rect.left < work.right
            && rect.right > work.left
            && rect.top < work.bottom
            && title_bottom > work.top
    }
}

/// 校验保存的窗口位置是否仍在可见工作区内；可见时返回物理矩形 `(x, y, w, h)`。
pub fn restore_rect_if_visible(
    x: i32,
    y: i32,
    logical_width: i32,
    logical_height: i32,
) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let scale = monitor_scale(monitor);
        let phys_w = logical_to_px(logical_width, scale);
        let phys_h = logical_to_px(logical_height, scale);
        if rect_visible_on_any_monitor(x, y, phys_w, phys_h) {
            Some((x, y, phys_w, phys_h))
        } else {
            None
        }
    }
}

/// 一个窗口的全部运行时状态。
struct WindowState {
    hwnd: HWND,
    /// 委托在执行回调期间会被临时取出（避免回调里创建新窗口时重复借用）。
    delegate: Option<Box<dyn Delegate>>,
    canvas: Canvas,
    renderer: TextRenderer,
    surface: DibSurface,
    opacity: f32,
    /// 逻辑像素 → 物理像素的缩放因子（DPI / 96）。
    scale: f32,
    min_size: (i32, i32),
    dragging: Option<(i32, i32)>,
    resizing: Option<ResizeState>,
    /// 输入法一次可能送来一对代理项（高 + 低），这里缓存高代理项。
    pending_surrogate: Option<u16>,
    /// 边缘缩放厚度。
    resize_border: i32,
    /// 拖动（移动窗口）期间被押下的重绘请求。
    ///
    /// 一帧要几毫秒，拖动时每 50ms 被弹幕刷新撞上一次，窗口就只能一跳一跳地
    /// 追鼠标。移动窗口期间的内容一个字都没变，先记个标记，松手后统一补一帧。
    redraw_deferred: bool,
    /// 本窗口是否有尚未处理的重绘请求（每个窗口各管各的）。
    redraw_pending: bool,
}

thread_local! {
    /// 窗口状态注册表（只在 UI 线程访问）。
    static REGISTRY: RefCell<Option<HashMap<usize, WindowState>>> = const { RefCell::new(None) };
}

/// 访问某个窗口的状态。
fn with_state<T>(key: usize, f: impl FnOnce(&mut WindowState) -> T) -> Option<T> {
    REGISTRY.with(|registry| {
        let mut guard = registry.borrow_mut();
        let map = guard.as_mut()?;
        let state = map.get_mut(&key)?;
        Some(f(state))
    })
}
static NEXT_KEY: Mutex<usize> = Mutex::new(1);
/// 当前存活窗口数：归零时才退出消息循环。
///
/// 不能在 WM_DESTROY 里直接 PostQuitMessage —— 例如「登录成功」时是先创建
/// 房间输入框、再销毁登录框，销毁登录框会把整个应用带走（表现为登录成功后
/// 什么都没发生）。
static LIVE_WINDOWS: AtomicUsize = AtomicUsize::new(0);

/// 桌面相关测试（依赖真实鼠标位置 / 全局光标）串行化用的互斥锁。
///
/// 光标是全局资源：多个测试并行把隐藏窗口挪到鼠标下方会让彼此失败。
pub static DESKTOP_LOCK: Mutex<()> = Mutex::new(());

/// 自动遍历切后台调试：自绘分层窗口的句柄。
#[derive(Clone, Copy)]
pub struct Window {
    pub hwnd: HWND,
    key: usize,
}

impl Window {
    /// 创建窗口。
    pub fn new(delegate: Box<dyn Delegate>, options: WindowOptions) -> Option<Window> {
        register_window_class();

        let key = {
            let mut next = NEXT_KEY.lock().unwrap();
            let key = *next;
            *next += 1;
            key
        };

        let initial_scale = system_scale();
        let initial_w = logical_to_px(options.width, initial_scale);
        let initial_h = logical_to_px(options.height, initial_scale);
        let surface = DibSurface::new(initial_w, initial_h)?;
        let mut renderer = TextRenderer::new(initial_w, initial_h)?;
        renderer.set_scale(initial_scale);
        let mut canvas = Canvas::new(initial_w, initial_h);
        canvas.set_scale(initial_scale);
        REGISTRY.with(|registry| {
            let mut guard = registry.borrow_mut();
            guard.get_or_insert_with(HashMap::new).insert(
                key,
                WindowState {
                    hwnd: HWND(std::ptr::null_mut()),
                    delegate: Some(delegate),
                    canvas,
                    renderer,
                    surface,
                    opacity: 1.0,
                    scale: initial_scale,
                    min_size: (options.min_width, options.min_height),
                    dragging: None,
                    resizing: None,
                    pending_surrogate: None,
                    resize_border: options.resize_border,
                    redraw_deferred: false,
                    redraw_pending: false,
                },
            );
        });

        let class_name = to_wide("BilibiliFloatWindow");
        let title = to_wide(&options.title);

        let style = WS_POPUP;
        let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW;
        if options.taskbar {
            ex_style |= WS_EX_APPWINDOW;
        }

        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                style,
                options.x,
                options.y,
                initial_w,
                initial_h,
                None,
                None,
                Some(HINSTANCE(GetModuleHandleW(None).ok()?.0)),
                Some(key as *mut core::ffi::c_void),
            )
        }
        .ok()?;

        // 窗口句柄一拿到就登记：后续的绘制 / 重绘请求都要按句柄找到本窗口的状态
        let _ = with_state(key, |state| state.hwnd = hwnd);

        // 窗口创建后取它实际所在显示器的 DPI（PerMonitorV2 下可能与系统 DPI 不同）
        let scale = window_scale(hwnd, initial_scale);
        let phys_w = logical_to_px(options.width, scale);
        let phys_h = logical_to_px(options.height, scale);
        if (scale - initial_scale).abs() > 0.001 {
            let _ = with_state(key, |state| {
                state.scale = scale;
                state.canvas.set_scale(scale);
                state.renderer.set_scale(scale);
            });
        }

        if options.topmost {
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    options.x,
                    options.y,
                    phys_w,
                    phys_h,
                    SWP_SHOWWINDOW,
                );
            }
        } else if phys_w != initial_w || phys_h != initial_h {
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    options.x,
                    options.y,
                    phys_w,
                    phys_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        // 先画再显示：分层窗口不会自动收到 WM_PAINT，这里主动绘制一次。
        // 放在 ShowWindow 之前，窗口出现时就是画好的，不会闪一下空白。
        redraw_window(hwnd, key);

        if options.visible {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                // 尽力抢到前台，否则键盘输入不会送到本窗口。
                let _ = SetForegroundWindow(hwnd);
            }
            // Windows 启动进程时会先把光标换成「加载中」的沙漏，等程序把窗口
            // 显示出来才复位。鼠标不动就不会再触发 WM_SETCURSOR，沙漏会一直
            // 挂在屏幕上，所以这里主动按当前位置设一次。
            update_cursor_at_mouse(hwnd, key);
        }

        // 兜底再设一次窗口标题（任务栏 / Alt+Tab 显示的就是它）
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                hwnd,
                PCWSTR(title.as_ptr()),
            );
        }
        // 窗口图标（任务栏 / Alt+Tab）：大图标 32px、小图标 16px
        unsafe {
            if let Some(big) = crate::icons::app_icon(32) {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(1)),
                    Some(LPARAM(big.0 as isize)),
                );
            }
            if let Some(small) = crate::icons::app_icon(16) {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(0)),
                    Some(LPARAM(small.0 as isize)),
                );
            }
        }

        LIVE_WINDOWS.fetch_add(1, Ordering::SeqCst);

        Some(Window { hwnd, key })
    }

    /// 窗口整体透明度（0.0 - 1.0）。
    pub fn set_opacity(&self, opacity: f32) {
        let _ = with_state(self.key, |state| {
            state.opacity = opacity.clamp(0.0, 1.0);
        });
        self.redraw();
    }

    /// 当前透明度。
    pub fn opacity(&self) -> f32 {
        with_state(self.key, |state| state.opacity).unwrap_or(1.0)
    }

    /// 重绘窗口。
    pub fn redraw(&self) {
        redraw_window(self.hwnd, self.key);
    }

    /// 客户区尺寸（逻辑像素）。
    pub fn client_size(&self) -> (i32, i32) {
        window_logical_size(self.hwnd)
    }

    /// 窗口位置。
    pub fn position(&self) -> (i32, i32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        (rect.left, rect.top)
    }

    /// 移动窗口。
    pub fn move_to(&self, x: i32, y: i32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            let _ = SetWindowPos(self.hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// 设置置顶状态。
    pub fn set_topmost(&self, topmost: bool) {
        set_window_topmost(self.hwnd, topmost);
    }

    /// 显示 / 隐藏。
    pub fn show(&self, visible: bool) {
        unsafe {
            let _ = ShowWindow(self.hwnd, if visible { SW_SHOW } else { SW_HIDE });
        }
    }

    /// 最小化。
    pub fn minimize(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
        }
    }

    /// 关闭并销毁窗口。
    pub fn destroy(&self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// 设置窗口图标（同时设置大图标与小图标）。
    pub fn set_icon(&self, icon: windows::Win32::UI::WindowsAndMessaging::HICON) {
        unsafe {
            for which in [1u32, 0u32] {
                let _ = SendMessageW(
                    self.hwnd,
                    WM_SETICON,
                    Some(WPARAM(which as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }

    /// 设置最小尺寸。
    pub fn set_min_size(&self, width: i32, height: i32) {
        let _ = with_state(self.key, |state| state.min_size = (width, height));
    }
}

/// 拖动（移动窗口）期间要不要延后这次重绘。
///
/// **只对「移动」延后**：移动窗口不改变尺寸，内容一个字都没变，画一帧要几
/// 毫秒，期间每 50ms 被弹幕刷新撞一次就会让窗口一跳一跳地追鼠标。
///
/// 缩放（改尺寸）不能延后：分层窗口改尺寸后如果没重新提交画面，系统会把旧的
/// 画面按新窗口矩形拉伸显示 —— 看起来就是「边缘一直在动 / 边缘不完整」，所以
/// 每次尺寸变化都必须立刻重画（所以绘制本身必须够快）。
fn should_defer_paint(key: usize) -> bool {
    let dragging = with_state(key, |state| state.dragging.is_some()).unwrap_or(false);
    if dragging {
        let _ = with_state(key, |state| state.redraw_deferred = true);
        return true;
    }
    false
}

/// 重绘（拖动期间被押下就跳过）。
fn paint_if_idle(hwnd: HWND, key: usize) {
    if should_defer_paint(key) {
        return;
    }
    redraw_window(hwnd, key);
}

/// 重新绘制某个窗口。
fn redraw_window(hwnd: HWND, key: usize) {
    with_state(key, |state| {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return;
        }
        let scale = state.scale;
        let logical_width = physical_to_logical(width, scale);
        let logical_height = physical_to_logical(height, scale);

        if state.canvas.width != width || state.canvas.height != height {
            state.canvas.resize(width, height);
            state.renderer.resize_scratch(width, height);
            if let Some(surface) = DibSurface::new(width, height) {
                state.surface = surface;
            }
            if let Some(delegate) = state.delegate.as_mut() {
                delegate.resized(logical_width, logical_height);
            }
        }
        state.canvas.set_scale(scale);
        state.renderer.set_scale(scale);

        // 委托正在回调里（被借出）时不能画：拿不到委托就会画出一张空画布，
        // 提交上去窗口就闪一下空白。这种情况交给随后排队的重绘处理。
        if state.delegate.is_none() {
            return;
        }

        state.canvas.clear();
        {
            let WindowState {
                delegate,
                canvas,
                renderer,
                ..
            } = state;
            if let Some(delegate) = delegate.as_mut() {
                let mut ctx = PaintContext {
                    canvas,
                    text: renderer,
                    width: logical_width,
                    height: logical_height,
                };
                delegate.paint(&mut ctx);
            }
        }

        // 不透明时整画布乘一遍纯属浪费（一帧要过 100 万字节）
        let opacity = state.opacity;
        if opacity < 1.0 {
            state.canvas.apply_opacity(opacity);
        }

        let pixels = state.canvas.pixels();
        unsafe {
            let capacity = (state.surface.width * state.surface.height * 4) as usize;
            let len = pixels.len().min(capacity);
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), state.surface.bits, len);
            present(hwnd, &state.surface);
        }
    });
}

/// 订阅「鼠标离开本窗口」（WM_MOUSELEAVE）。
///
/// 需要在每次 WM_MOUSEMOVE 里都调一次，系统才会持续发送离开通知。
fn track_mouse_leave(hwnd: HWND) {
    unsafe {
        let mut tracking = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            dwHoverTime: 0,
            hwndTrack: hwnd,
        };
        let _ = TrackMouseEvent(&mut tracking);
    }
}

/// 按当前鼠标位置设置光标。
fn update_cursor_at_mouse(hwnd: HWND, key: usize) {
    unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point).is_err() {
            return;
        }
        let _ = ScreenToClient(hwnd, &mut point);
        // ScreenToClient 给的是物理像素，委托的界面坐标是逻辑像素
        let (x, y) = client_to_logical(key, point.x, point.y);
        update_cursor(hwnd, key, x, y);
    }
}

/// 客户区物理坐标 → 逻辑坐标。
fn client_to_logical(key: usize, x: i32, y: i32) -> (i32, i32) {
    let scale = with_state(key, |state| state.scale).unwrap_or(1.0);
    (
        (x as f32 / scale).floor() as i32,
        (y as f32 / scale).floor() as i32,
    )
}

/// 按鼠标所在的**客户区坐标**算出该显示什么光标，并设置。
///
/// 统一由这里决定，别的地方不要各自设光标：
///
/// - 委托划的缩放区 → 对应的缩放箭头。注意**不能**用 `return 0` 交给
///   `DefWindowProc`，它只会用窗口类里的箭头光标，不会按命中测试码换缩放箭头
///   （实测边缘区拿到的就是普通箭头）；
/// - 委托要求的文本光标区域 → I 形；
/// - 其余 → 箭头（顺手把系统启动程序时留下的「加载中」沙漏复位掉）。
fn update_cursor(hwnd: HWND, key: usize, client_x: i32, client_y: i32) {
    unsafe {
        // 正在缩放时，光标保持缩放箭头不变。
        // 拖动过程中鼠标会离开原来的缩放区（比如拖下边缘时窗口也在长），
        // 按位置重算的话光标会跳来跳去，甚至变成箭头。
        if let Some(state) = resize_state(key) {
            if state.direction != ResizeDirection::None {
                if let Ok(cursor) = LoadCursorW(None, state.direction.cursor()) {
                    let _ = SetCursor(Some(cursor));
                }
                return;
            }
        }

        // 委托自己划的缩放区（手柄 / 四个角 / 边缘）
        let direction = direction_at(hwnd, key, client_x, client_y);
        if direction != ResizeDirection::None {
            if let Ok(cursor) = LoadCursorW(None, direction.cursor()) {
                let _ = SetCursor(Some(cursor));
            }
            return;
        }

        // 委托要求的文本光标区域
        let wants_text = with_delegate(key, |delegate| {
            delegate.wants_text_cursor(client_x, client_y)
        })
        .unwrap_or(false);
        let cursor = if wants_text { IDC_IBEAM } else { IDC_ARROW };
        if let Ok(cursor) = LoadCursorW(None, cursor) {
            let _ = SetCursor(Some(cursor));
        }
    }
}

/// 鼠标在客户区某点时，往哪个方向能缩放窗口。
///
/// 委托说了算（`Delegate::resize_direction`）；委托没划缩放区时，才用框架
/// 自己的边缘规则（`resize_border`）。
fn direction_at(hwnd: HWND, key: usize, client_x: i32, client_y: i32) -> ResizeDirection {
    let from_delegate = with_delegate(key, |delegate| {
        delegate.resize_direction(client_x, client_y)
    })
    .unwrap_or(ResizeDirection::None);
    if from_delegate != ResizeDirection::None {
        return from_delegate;
    }

    // 框架的边缘规则：四周 `resize_border` 逻辑像素
    let (border, scale) =
        with_state(key, |state| (state.resize_border, state.scale)).unwrap_or((0, 1.0));
    if border <= 0 {
        return ResizeDirection::None;
    }
    let mut rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    let width = physical_to_logical(rect.right - rect.left, scale);
    let height = physical_to_logical(rect.bottom - rect.top, scale);
    let left = client_x;
    let top = client_y;
    // 窗口外的点当然不是缩放区（否则鼠标在别处时会算出个莫名其妙的角）
    if left < 0 || top < 0 || left >= width || top >= height {
        return ResizeDirection::None;
    }
    if left < border && top < border {
        ResizeDirection::TopLeft
    } else if left >= width - border && top < border {
        ResizeDirection::TopRight
    } else if left < border && top >= height - border {
        ResizeDirection::BottomLeft
    } else if left >= width - border && top >= height - border {
        ResizeDirection::BottomRight
    } else if left < border {
        ResizeDirection::Left
    } else if left >= width - border {
        ResizeDirection::Right
    } else if top < border {
        ResizeDirection::Top
    } else if top >= height - border {
        ResizeDirection::Bottom
    } else {
        ResizeDirection::None
    }
}

unsafe fn present(hwnd: HWND, surface: &DibSurface) {
    let hdc_dst = GetDC(Some(hwnd));

    let mut rect = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rect);
    let pos = POINT {
        x: rect.left,
        y: rect.top,
    };
    let size = SIZE {
        cx: surface.width,
        cy: surface.height,
    };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };

    // 直接用 DIB 自带的内存 DC（位图已经选在里面）
    let _ = UpdateLayeredWindow(
        hwnd,
        Some(hdc_dst),
        Some(&pos),
        Some(&size),
        Some(surface.dc),
        Some(&src),
        windows::Win32::Foundation::COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );

    let _ = ReleaseDC(Some(hwnd), hdc_dst);
}

/// 注册窗口类（只注册一次）。
fn register_window_class() {
    static REGISTERED: Mutex<bool> = Mutex::new(false);
    let mut registered = REGISTERED.lock().unwrap();
    if *registered {
        return;
    }

    let class_name = to_wide("BilibiliFloatWindow");
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None) }.unwrap_or_default().0);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        // 窗口类图标：任务栏在窗口创建瞬间就会取它，
        // 只发 WM_SETICON 的话任务栏可能先显示成默认图标。
        hIcon: crate::icons::app_icon(32).unwrap_or_default(),
        hIconSm: crate::icons::app_icon(16).unwrap_or_default(),
        ..Default::default()
    };
    unsafe {
        RegisterClassExW(&wc);
    }
    *registered = true;
}

/// 自定义消息：请求重绘。
pub const WM_APP_REDRAW: u32 = WM_APP + 1;
/// 自定义消息：托盘图标回调。
pub const WM_TRAY_NOTIFY: u32 = WM_APP + 2;

/// 请求重绘（可从任意线程调用）。
///
/// 重绘标记记在各自窗口的状态里，互不干扰。
pub fn request_redraw(hwnd: HWND) {
    let found = REGISTRY.with(|registry| {
        let mut guard = registry.borrow_mut();
        if let Some(map) = guard.as_mut() {
            for state in map.values_mut() {
                if state.hwnd == hwnd {
                    state.redraw_pending = true;
                    return true;
                }
            }
        }
        false
    });
    if found {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(hwnd),
                WM_APP_REDRAW,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// 窗口过程。
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let key = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;

    match msg {
        WM_NCCREATE => {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            let key = create.lpCreateParams as usize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, key as isize);
            // 必须交给 DefWindowProcW：窗口标题就是在这一步由系统从
            // CREATESTRUCT 里取出来设置的。自定义过程直接返回 TRUE 的话，
            // 窗口就没有名字（任务栏 / Alt+Tab 显示空白）。
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCDESTROY => {
            REGISTRY.with(|registry| {
                let mut guard = registry.borrow_mut();
                if let Some(map) = guard.as_mut() {
                    map.remove(&key);
                }
            });
            // 最后一个窗口没了才退出消息循环
            if LIVE_WINDOWS.fetch_sub(1, Ordering::SeqCst) == 1 {
                PostQuitMessage(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CTLCOLOREDIT => {
            // 输入框：#3d3d3d 底色 + 白色文字
            let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
            let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00ff_ffff));
            let _ = SetBkColor(hdc, windows::Win32::Foundation::COLORREF(0x003d_3d3d));
            LRESULT(input_brush() as isize)
        }
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            paint_if_idle(hwnd, key);
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CREATE => {
            with_delegate(key, |delegate| {
                delegate.created(&InputContext { hwnd });
            });
            LRESULT(0)
        }
        WM_APP_REDRAW => {
            let pending = with_state(key, |state| std::mem::take(&mut state.redraw_pending))
                .unwrap_or(false);
            if pending {
                paint_if_idle(hwnd, key);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            paint_if_idle(hwnd, key);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // 窗口被拖到另一块不同缩放的显示器：系统给出新的 DPI 和建议矩形
            let dpi = (wparam.0 & 0xffff) as u32;
            if dpi > 0 && lparam.0 != 0 {
                let scale = dpi as f32 / 96.0;
                let suggested = &*(lparam.0 as *const RECT);
                let _ = with_state(key, |state| {
                    state.scale = scale;
                    state.canvas.set_scale(scale);
                    state.renderer.set_scale(scale);
                });
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                redraw_window(hwnd, key);
            }
            LRESULT(0)
        }
        WM_TRAY_NOTIFY => {
            let event = (lparam.0 & 0xffff) as u32;
            with_delegate(key, |delegate| delegate.tray_notify(event));
            LRESULT(0)
        }
        WM_HOTKEY => {
            with_delegate(key, |delegate| delegate.hotkey(wparam.0 as u32));
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // 无边框置顶窗口默认不抢前台，点一下要先把自己变成前台窗口，
            // 否则键盘焦点在别的程序上，窗口收不到按键（输入框打不了字）。
            force_focus(hwnd);

            // 客户区物理坐标 → 逻辑坐标（委托的界面坐标一律是逻辑像素）
            let (x, y) = client_to_logical(
                key,
                (lparam.0 & 0xffff) as i32,
                ((lparam.0 >> 16) & 0xffff) as i32,
            );

            // 先捕获鼠标：否则拖动滑块 / 拖选文本时，鼠标一移出窗口就断了。
            let _ = SetCapture(hwnd);

            let action = with_delegate(key, |delegate| {
                let ctx = InputContext { hwnd };
                delegate.mouse_down(x, y, &ctx)
            })
            .unwrap_or(MouseAction::None);

            if action == MouseAction::Drag {
                let mut cursor = POINT { x: 0, y: 0 };
                let _ = GetCursorPos(&mut cursor);
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                set_drag(key, Some((cursor.x - rect.left, cursor.y - rect.top)));
                let _ = SetCapture(hwnd);
            } else if action == MouseAction::Resize {
                let mut cursor = POINT { x: 0, y: 0 };
                let _ = GetCursorPos(&mut cursor);
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                let direction = direction_at(hwnd, key, x, y);
                set_resize(
                    key,
                    Some(ResizeState {
                        start_x: cursor.x,
                        start_y: cursor.y,
                        left: rect.left,
                        top: rect.top,
                        width: rect.right - rect.left,
                        height: rect.bottom - rect.top,
                        direction,
                    }),
                );
                let _ = SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = client_to_logical(
                key,
                (lparam.0 & 0xffff) as i32,
                ((lparam.0 >> 16) & 0xffff) as i32,
            );

            if let Some((off_x, off_y)) = drag_state(key) {
                let mut cursor = POINT { x: 0, y: 0 };
                let _ = GetCursorPos(&mut cursor);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    cursor.x - off_x,
                    cursor.y - off_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            } else if let Some(state) = resize_state(key) {
                let mut cursor = POINT { x: 0, y: 0 };
                let _ = GetCursorPos(&mut cursor);
                let dx = cursor.x - state.start_x;
                let dy = cursor.y - state.start_y;
                let (min_w, min_h) = min_size(key);
                // 最小尺寸是逻辑像素，缩放计算用的是屏幕物理像素
                let scale = with_state(key, |s| s.scale).unwrap_or(1.0);
                let (left, top, width, height) = resize_rect(
                    state.direction,
                    (state.left, state.top, state.width, state.height),
                    dx,
                    dy,
                    (
                        logical_to_px(min_w, scale),
                        logical_to_px(min_h, scale),
                    ),
                );
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    left,
                    top,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }

            with_delegate(key, |delegate| delegate.mouse_move(x, y));
            // WM_SETCURSOR 只在「鼠标移动到本窗口」时才送，碰上某些情况（比如
            // 别的程序抓走了光标）可能收不到，所以移动时也主动设一次。
            // WM_MOUSEMOVE 的 lParam 就是客户区坐标，直接拿来用。
            update_cursor(hwnd, key, x, y);
            // 订阅「鼠标离开」：光标形状是全局的，离开我们窗口后如果没人复位，
            // 就会把缩放箭头带到系统托盘之类的界面上。
            track_mouse_leave(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = client_to_logical(
                key,
                (lparam.0 & 0xffff) as i32,
                ((lparam.0 >> 16) & 0xffff) as i32,
            );
            set_drag(key, None);
            set_resize(key, None);
            let _ = ReleaseCapture();
            with_delegate(key, |delegate| delegate.mouse_up(x, y));
            // 交互期间压下的重绘在这里补上：松手后画面立刻就是最新的
            let pending = with_state(key, |state| state.redraw_deferred).unwrap_or(false);
            if pending {
                let _ = with_state(key, |state| state.redraw_deferred = false);
                redraw_window(hwnd, key);
            }
            LRESULT(0)
        }
        0x0215 /* WM_CAPTURECHANGED */ => {
            // lParam 是「接过捕获的那个窗口」。如果还是自己（按下时会连着调两次
            // SetCapture），说明捕获没丢，别把刚记下的拖动状态抹掉。
            // 只有「捕获换到了别的窗口手上」才算真丢了：lParam 为空表示只是
            // 释放了捕获（比如隐藏窗口上 SetCapture 失败），这时候别动状态。
            let new_capture = HWND(lparam.0 as *mut core::ffi::c_void);
            if !new_capture.0.is_null() && new_capture != hwnd {
                // 捕获被别人抢走时（比如弹出系统菜单）可能收不到 WM_LBUTTONUP。
                // 不留状态的话，拖动标记会一直挂着，「重绘被压下」永远不解除，
                // 界面就再也不刷新了。
                set_drag(key, None);
                set_resize(key, None);
                let pending = with_state(key, |state| state.redraw_deferred).unwrap_or(false);
                if pending {
                    let _ = with_state(key, |state| state.redraw_deferred = false);
                    redraw_window(hwnd, key);
                }
            }
            LRESULT(0)
        }
        0x02A3 /* WM_MOUSELEAVE */ => {
            // 鼠标已经不在我们窗口上了，把光标复位成箭头，
            // 别把缩放箭头带到托盘 / 别的程序上。
            if let Ok(cursor) = LoadCursorW(None, IDC_ARROW) {
                let _ = SetCursor(Some(cursor));
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // 滚轮增量在 wParam 的高 16 位，是**有符号**的。
            // 直接 `& 0xffff` 会把「向下滚」的 -120 变成 65416，
            // 算出来的滚动量直接被夹到 0，看起来就是滚轮没反应。
            let delta = (wparam.0 >> 16) as u16 as i16 as i32;
            with_delegate(key, |delegate| delegate.wheel(delta));
            LRESULT(0)
        }
        WM_CHAR | WM_IME_CHAR => {
            // 控制字符（Ctrl+A 的 0x01、Backspace 的 0x08、Tab 等）不是文本，
            // 编辑操作由 WM_KEYDOWN 处理，这里直接丢弃，否则会被插进输入框。
            if (wparam.0 as u16) < 0x20 {
                return LRESULT(0);
            }
            // 输入法与普通按键都走这里；代理项需要配对。
            let unit = wparam.0 as u16;
            let ch = with_state(key, |state| {
                if let Some(high) = state.pending_surrogate.take() {
                    if (0xDC00..0xE000).contains(&unit) {
                        let code = 0x10000 + (((high as u32) - 0xD800) << 10) + ((unit as u32) - 0xDC00);
                        return char::from_u32(code);
                    }
                    return None;
                }
                if (0xD800..0xDC00).contains(&unit) {
                    state.pending_surrogate = Some(unit);
                    return None;
                }
                char::from_u32(unit as u32)
            })
            .flatten();

            if let Some(ch) = ch {
                with_delegate(key, |delegate| delegate.char_input(ch));
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            // 无边框窗口默认不能拖边缘改大小，这里手动返回缩放命中区，
            // 系统就会画出对应的缩放光标并接管拖动。
            let (border, scale) = with_state(key, |state| (state.resize_border, state.scale))
                .unwrap_or((0, 1.0));
            let border_px = (border as f32 * scale).round() as i32;
            LRESULT(resize_hit_test(hwnd, lparam, border_px) as isize)
        }
        WM_SETCURSOR => {
            // **WM_SETCURSOR 的 lParam 里是「命中测试码」，不是鼠标坐标！**
            // （鼠标坐标在 WM_NCHITTEST 的 lParam 里才是坐标。）
            // 把命中测试码当坐标用，算出来的客户区位置全是错的，光标就会在
            // 各个区域之间乱跳（表现就是滑动时闪烁出别的缩放光标）。
            // 这里的鼠标位置要用 GetCursorPos 取。
            update_cursor_at_mouse(hwnd, key);
            LRESULT(1)
        }
        WM_ACTIVATE => {
            // 窗口被激活时按鼠标当前位置重设光标：系统启动程序时留下的
            // 「加载中」沙漏只有鼠标移动时才会被复位，鼠标不动就一直挂着。
            if (wparam.0 & 0xffff) != WA_INACTIVE as usize {
                update_cursor_at_mouse(hwnd, key);
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => {
            // 点击窗口时把它激活，否则键盘焦点不在我们身上（输入框打不了字）。
            LRESULT(MA_ACTIVATE as isize)
        }
        WM_KEYDOWN => {
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16) & 0x8000 != 0;
            let handled =
                with_delegate(key, |delegate| delegate.key_down(wparam.0 as u32, ctrl)).unwrap_or(false);
            if handled {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as u32;
            let code = ((wparam.0 >> 16) & 0xffff) as u32;
            with_delegate(key, |delegate| delegate.command(id, code));
            LRESULT(0)
        }
        WM_TIMER => {
            with_delegate(key, |delegate| delegate.timer());
            LRESULT(0)
        }
        WM_CLOSE => {
            let allow = with_delegate(key, |delegate| delegate.closing()).unwrap_or(true);
            if allow {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let (min_w, min_h) = min_size(key);
            let scale = with_state(key, |state| state.scale).unwrap_or(1.0);
            mmi.ptMinTrackSize.x = logical_to_px(min_w, scale);
            mmi.ptMinTrackSize.y = logical_to_px(min_h, scale);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 调用委托回调。
///
/// 回调期间**不持有**注册表的借用：回调里经常会创建新窗口（例如登录成功后
/// 打开房间输入框），新窗口的 `WM_CREATE` 又要访问同一张表，如果这里还占着
/// 借用就会触发 `RefCell` 的重复借用 panic，界面线程直接死掉。
fn with_delegate<T>(key: usize, f: impl FnOnce(&mut dyn Delegate) -> T) -> Option<T> {
    // 先把委托取出来
    let mut delegate = REGISTRY.with(|registry| {
        let mut guard = registry.borrow_mut();
        let map = guard.as_mut()?;
        let state = map.get_mut(&key)?;
        state.delegate.take()
    })?;

    // 借用已释放，此刻回调里可以随意创建 / 销毁窗口
    let result = f(&mut *delegate);

    // 放回去
    REGISTRY.with(|registry| {
        let mut guard = registry.borrow_mut();
        if let Some(map) = guard.as_mut() {
            if let Some(state) = map.get_mut(&key) {
                state.delegate = Some(delegate);
            }
        }
    });

    Some(result)
}

fn set_drag(key: usize, value: Option<(i32, i32)>) {
    let _ = with_state(key, |state| state.dragging = value);
}

fn drag_state(key: usize) -> Option<(i32, i32)> {
    with_state(key, |state| state.dragging).flatten()
}

fn set_resize(key: usize, value: Option<ResizeState>) {
    let _ = with_state(key, |state| state.resizing = value);
}

fn resize_state(key: usize) -> Option<ResizeState> {
    with_state(key, |state| state.resizing).flatten()
}

/// 一次缩放拖动的起始状态。
#[derive(Debug, Clone, Copy)]
struct ResizeState {
    /// 按下时的鼠标屏幕坐标。
    start_x: i32,
    start_y: i32,
    /// 按下时窗口的左上角屏幕坐标。
    left: i32,
    top: i32,
    /// 按下时窗口的宽高。
    width: i32,
    height: i32,
    /// 往哪个方向缩。
    direction: ResizeDirection,
}

fn min_size(key: usize) -> (i32, i32) {
    with_state(key, |state| state.min_size).unwrap_or((0, 0))
}

/// 按拖动方向算出新的窗口位置与尺寸，并把结果夹到最小尺寸。
///
/// 拖某条边时只有那条边跟着鼠标走。缩到最小尺寸要停住，但**不能丢掉对边**：
/// 拖左边时窗口右边是固定的，如果只把宽度夹到最小值、`left` 还继续跟着鼠标走，
/// 窗口就会一边保持最小宽度、一边整体往右平移（看起来像「把窗口往右推」，
/// 而不是「缩到头了」）。所以被夹住的那条边要按不动的那条边反算回来。
///
/// 返回 `(left, top, width, height)`。
fn resize_rect(
    direction: ResizeDirection,
    rect: (i32, i32, i32, i32),
    dx: i32,
    dy: i32,
    min: (i32, i32),
) -> (i32, i32, i32, i32) {
    let (left0, top0, width0, height0) = rect;
    let (min_w, min_h) = min;
    let mut left = left0;
    let mut top = top0;
    let mut right = left0 + width0;
    let mut bottom = top0 + height0;
    match direction {
        ResizeDirection::None => {}
        ResizeDirection::Left => left += dx,
        ResizeDirection::Right => right += dx,
        ResizeDirection::Top => top += dy,
        ResizeDirection::Bottom => bottom += dy,
        ResizeDirection::TopLeft => {
            left += dx;
            top += dy;
        }
        ResizeDirection::TopRight => {
            right += dx;
            top += dy;
        }
        ResizeDirection::BottomLeft => {
            left += dx;
            bottom += dy;
        }
        ResizeDirection::BottomRight => {
            right += dx;
            bottom += dy;
        }
    }

    let mut width = (right - left).max(1);
    let mut height = (bottom - top).max(1);
    if width < min_w {
        width = min_w;
        // 拖的是左边那几条边：右边不动，把左边推回去
        if matches!(
            direction,
            ResizeDirection::Left | ResizeDirection::TopLeft | ResizeDirection::BottomLeft
        ) {
            left = right - min_w;
        }
    }
    if height < min_h {
        height = min_h;
        // 拖的是上边那几条边：下边不动，把上边推回去
        if matches!(
            direction,
            ResizeDirection::Top | ResizeDirection::TopLeft | ResizeDirection::TopRight
        ) {
            top = bottom - min_h;
        }
    }
    (left, top, width, height)
}

#[cfg(test)]
mod redraw_tests {
    use super::*;
    use std::cell::Cell;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };

    thread_local! {
        static PAINTS: Cell<u32> = const { Cell::new(0) };
    }

    struct Counter;

    impl Delegate for Counter {
        fn paint(&mut self, _ctx: &mut PaintContext) {
            PAINTS.with(|c| c.set(c.get() + 1));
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

    /// 逻辑尺寸按 DPI 换算成物理尺寸，逻辑尺寸本身保持不变。
    #[test]
    fn window_logical_size_survives_dpi_scaling() {
        let w = Window::new(
            Box::new(Counter),
            WindowOptions {
                title: "dpi".to_string(),
                width: 400,
                height: 600,
                visible: false,
                ..Default::default()
            },
        )
        .expect("window");
        assert_eq!(w.client_size(), (400, 600), "窗口逻辑尺寸应保持请求值");

        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(w.hwnd, &mut rect);
        }
        let phys_w = rect.right - rect.left;
        let phys_h = rect.bottom - rect.top;
        let scale = window_scale(w.hwnd, 1.0);
        assert_eq!(phys_w, logical_to_px(400, scale));
        assert_eq!(phys_h, logical_to_px(600, scale));
        w.destroy();
    }

    /// 两个窗口各请求一次重绘，都应该各画一帧（重绘标记不能全进程共用）。
    #[test]
    fn redraw_flags_are_per_window() {
        let a = Window::new(
            Box::new(Counter),
            WindowOptions {
                title: "a".to_string(),
                visible: false,
                ..Default::default()
            },
        )
        .expect("window a");
        let b = Window::new(
            Box::new(Counter),
            WindowOptions {
                title: "b".to_string(),
                visible: false,
                ..Default::default()
            },
        )
        .expect("window b");

        PAINTS.with(|c| c.set(0));
        request_redraw(a.hwnd);
        request_redraw(b.hwnd);
        unsafe {
            pump();
        }
        assert_eq!(
            PAINTS.with(|c| c.get()),
            2,
            "两个窗口各自请求重绘，都应该各画一帧"
        );

        a.destroy();
        b.destroy();
    }
}

#[cfg(test)]
mod resize_tests {
    use super::*;

    /// 拖左边往右缩，缩到最小宽度就停下，右边（另一条边）不能被推走。
    #[test]
    fn dragging_left_edge_stops_at_min_width() {
        // 窗口在 (100, 100)，宽 400、高 600，最小 250x300
        let start = (100, 100, 400, 600);
        let min = (250, 300);

        // 先正常缩一点：左边跟着走，右边不动
        let (left, _top, width, _height) = resize_rect(ResizeDirection::Left, start, 80, 0, min);
        assert_eq!((left, width), (180, 320), "拖左边应该只改左边");

        // 一直往右拖过头：宽度停在 250，右边仍是 500
        let (left, _top, width, _height) = resize_rect(ResizeDirection::Left, start, 600, 0, min);
        assert_eq!(width, 250, "宽度应该夹在最小值");
        assert_eq!(left + width, 500, "右边不能跟着一起往右跑");
        assert_eq!(left, 250, "左边应该停在「右边 - 最小宽度」");
    }

    /// 往下拖上边同理：不能把窗口整体往下推。
    #[test]
    fn dragging_top_edge_stops_at_min_height() {
        let start = (100, 100, 400, 600);
        let (_left, top, _width, height) =
            resize_rect(ResizeDirection::Top, start, 0, 900, (250, 300));
        assert_eq!(height, 300, "高度应该夹在最小值");
        assert_eq!(top + height, 700, "下边不能跟着一起往下跑");
    }

    /// 拖右下角缩小时，左上角是固定的，不应该出现位移。
    #[test]
    fn dragging_bottom_right_keeps_origin() {
        let (left, top, width, height) = resize_rect(
            ResizeDirection::BottomRight,
            (100, 100, 400, 600),
            -600,
            -900,
            (250, 300),
        );
        assert_eq!((left, top), (100, 100), "拖右下角时左上角不能被移动");
        assert_eq!((width, height), (250, 300), "尺寸应该夹在最小值");
    }
}

/// 设置窗口置顶状态。
pub fn set_window_topmost(hwnd: HWND, topmost: bool) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            }),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// 设置窗口是否鼠标穿透（点击、滚轮都落到下层窗口）。
pub fn set_click_through(hwnd: HWND, enabled: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, WS_EX_TRANSPARENT};

    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mask = WS_EX_TRANSPARENT.0 as isize;
        let ex = if enabled { ex | mask } else { ex & !mask };
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
    }
}

/// 注销全局热键。
pub fn unregister_hotkey(hwnd: HWND, id: i32) {
    unsafe {
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(Some(hwnd), id);
    }
}

/// 设置窗口整体透明度（0.0 - 1.0）。
pub fn set_window_opacity(hwnd: HWND, opacity: f32) {
    let key = REGISTRY.with(|registry| {
        let mut guard = registry.borrow_mut();
        let mut found = None;
        if let Some(map) = guard.as_mut() {
            for (key, state) in map.iter_mut() {
                if state.hwnd == hwnd {
                    state.opacity = opacity.clamp(0.0, 1.0);
                    found = Some(*key);
                    break;
                }
            }
        }
        found
    });
    if let Some(key) = key {
        // 这里必须走「排队重绘」而不是同步重绘：
        // 调用方往往是在委托的回调里调它的（比如拖动透明度滑块时），
        // 而回调期间委托是从注册表里**借出**的（见 with_delegate），
        // 这时同步重绘拿不到委托，只能画一张空画布再提交上去 ——
        // 窗口就会闪一下空白。
        let _ = key;
        request_redraw(hwnd);
    }
}

/// 设置窗口图标（任务栏 / 标题栏）。
pub fn set_window_icon(hwnd: HWND, icon: windows::Win32::UI::WindowsAndMessaging::HICON) {
    unsafe {
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(1)),
            Some(LPARAM(icon.0 as isize)),
        );
    }
}

/// 输入框背景画刷（#3d3d3d）。
fn input_brush() -> usize {
    use windows::Win32::Graphics::Gdi::CreateSolidBrush;
    static BRUSH: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BRUSH.get_or_init(|| unsafe {
        CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x003d_3d3d)).0 as usize
    })
}

/// 弹出一个「是 / 否」询问框，返回 true 表示用户选了「是」。
pub fn ask_question(hwnd: HWND, title: &str, message: &str) -> bool {
    let title_w = to_wide(title);
    let message_w = to_wide(message);
    unsafe {
        let result = MessageBoxW(
            Some(hwnd),
            PCWSTR(message_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_ICONQUESTION | MB_YESNO,
        );
        result == IDYES
    }
}

/// 启动定时器（WM_TIMER 会转发给 delegate 的 timer）。
pub fn start_timer(hwnd: HWND, id: usize, interval_ms: u32) {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(hwnd), id, interval_ms, None);
    }
}

/// 停止定时器。
pub fn stop_timer(hwnd: HWND, id: usize) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), id);
    }
}

/// 边缘缩放区命中测试：返回 `HTLEFT` 等常量，非缩放区返回 `HTCLIENT`。
fn resize_hit_test(hwnd: HWND, lparam: LPARAM, border: i32) -> i32 {
    if border <= 0 {
        return HTCLIENT as i32;
    }
    #[allow(unused_unsafe)]
    let screen_x = (lparam.0 & 0xffff) as i32;
    let screen_y = ((lparam.0 >> 16) & 0xffff) as i32;
    let mut rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let left = screen_x - rect.left;
    let top = screen_y - rect.top;

    let hit = if left < border && top < border {
        HTTOPLEFT
    } else if left >= width - border && top < border {
        HTTOPRIGHT
    } else if left < border && top >= height - border {
        HTBOTTOMLEFT
    } else if left >= width - border && top >= height - border {
        HTBOTTOMRIGHT
    } else if left < border {
        HTLEFT
    } else if left >= width - border {
        HTRIGHT
    } else if top < border {
        HTTOP
    } else if top >= height - border {
        HTBOTTOM
    } else {
        HTCLIENT
    };
    hit as i32
}

/// 强行把键盘焦点抢到本窗口。
///
/// `SetForegroundWindow` 负责把自己弄到前台（用户刚点过我们时系统会允许），
/// `SetFocus` 负责键盘焦点。
///
/// **不要用 `AttachThreadInput`**：那会把本线程的输入队列挂到前台线程上，
/// 前台线程一忙（比如正在等另一个窗口），本线程的输入队列也就跟着停摆，
/// Windows 判定「窗口无响应」并自动把光标换成「加载中」的沙漏 —— 表现就是
/// 按住鼠标左键不动，光标忽然变成了加载中。而且这个「窗口无响应」还会
/// 拖住后续所有鼠标消息，拖动直接就断了。
///
/// 我们自己的窗口就在本线程上，`SetFocus` 不需要跨线程那套操作。
fn force_focus(hwnd: HWND) {
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

/// 把已存在的悬浮窗（所有窗口）唤到前台：单实例时第二次启动用。
pub fn bring_windows_to_front() {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, SW_RESTORE};

    let class = to_wide("BilibiliFloatWindow");
    unsafe {
        let mut previous: Option<HWND> = None;
        loop {
            let hwnd = match FindWindowExW(None, previous, PCWSTR(class.as_ptr()), PCWSTR::null()) {
                Ok(h) if !h.0.is_null() => h,
                _ => break,
            };
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
            previous = Some(hwnd);
        }
    }
}

/// UTF-16 字符串。
pub fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 运行消息循环。
pub fn run_message_loop() {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 弹出一个模态提示框。
pub fn show_message(hwnd: HWND, title: &str, message: &str, kind: MessageBoxKind) {
    let title_w = to_wide(title);
    let message_w = to_wide(message);
    unsafe {
        let _ = MessageBoxW(
            Some(hwnd),
            PCWSTR(message_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            kind.flags(),
        );
    }
}

/// 消息框类型。
#[derive(Debug, Clone, Copy)]
pub enum MessageBoxKind {
    Info,
    Warning,
    Error,
    Question,
}

impl MessageBoxKind {
    fn flags(self) -> MESSAGEBOX_STYLE {
        use windows::Win32::UI::WindowsAndMessaging::{
            MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_YESNO,
        };
        match self {
            MessageBoxKind::Info => MB_ICONINFORMATION,
            MessageBoxKind::Warning => MB_ICONWARNING,
            MessageBoxKind::Error => MB_ICONERROR,
            MessageBoxKind::Question => MB_ICONQUESTION | MB_YESNO,
        }
    }
}
