//! 系统托盘图标、菜单与气泡提示。

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow,
    TrackPopupMenu, HICON, HMENU, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_COMMAND, WM_NULL,
};

/// 托盘图标。
pub struct TrayIcon {
    data: NOTIFYICONDATAW,
    added: bool,
}

impl TrayIcon {
    /// 创建并显示托盘图标。
    pub fn new(hwnd: HWND, icon: HICON, tip: &str) -> Option<TrayIcon> {
        let mut data = NOTIFYICONDATAW {
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: crate::window::WM_TRAY_NOTIFY,
            hIcon: icon,
            ..Default::default()
        };
        set_wide(&mut data.szTip, tip);

        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool();
        if !ok {
            return None;
        }

        let mut tray = TrayIcon { data, added: true };
        tray.set_version();
        Some(tray)
    }

    fn set_version(&mut self) {
        self.data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &self.data);
        }
    }

    /// 更新提示文字。
    pub fn set_tip(&mut self, tip: &str) {
        self.data.uFlags = NIF_TIP;
        set_wide(&mut self.data.szTip, tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data);
        }
    }

    /// 显示气泡提示。
    pub fn show_balloon(&self, title: &str, message: &str) {
        let mut data = self.data;
        data.uFlags = NIF_INFO;
        set_wide(&mut data.szInfoTitle, title);
        set_wide(&mut data.szInfo, message);
        data.dwInfoFlags = NIIF_INFO;
        data.Anonymous.uTimeout = 2000;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    /// 移除图标。
    pub fn remove(&mut self) {
        if self.added {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data);
            }
            self.added = false;
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

fn set_wide(target: &mut [u16], text: &str) {
    let encoded: Vec<u16> = text.encode_utf16().collect();
    for (i, slot) in target.iter_mut().enumerate() {
        *slot = encoded.get(i).copied().unwrap_or(0);
    }
}

/// 右键菜单构造器。
pub struct ContextMenu {
    menu: HMENU,
}

impl ContextMenu {
    /// 新建菜单。
    pub fn new() -> Option<ContextMenu> {
        let menu = unsafe { CreatePopupMenu() }.ok()?;
        Some(ContextMenu { menu })
    }

    /// 添加一项。
    pub fn add_item(&self, id: u32, text: &str) {
        let wide = crate::window::to_wide(text);
        unsafe {
            let _ = AppendMenuW(self.menu, MF_STRING, id as usize, PCWSTR(wide.as_ptr()));
        }
    }

    /// 添加一个可勾选的菜单项。
    pub fn add_check_item(&self, id: u32, text: &str, checked: bool) {
        let wide = crate::window::to_wide(text);
        let flags = if checked {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        unsafe {
            let _ = AppendMenuW(self.menu, flags, id as usize, PCWSTR(wide.as_ptr()));
        }
    }

    /// 添加分隔线。
    pub fn add_separator(&self) {
        unsafe {
            let _ = AppendMenuW(self.menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
    }

    /// 弹出菜单，选择结果以 WM_COMMAND 发送给 owner。
    pub fn show(self, owner: HWND) {
        unsafe {
            // TrackPopupMenu 要求窗口在前台
            let _ = SetForegroundWindow(owner);
            let mut cursor = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut cursor);
            let cmd = TrackPopupMenu(
                self.menu,
                TPM_LEFTALIGN | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                None,
                owner,
                None,
            );
            if cmd.0 as u32 != 0 {
                let _ = PostMessageW(
                    Some(owner),
                    WM_COMMAND,
                    WPARAM(cmd.0 as usize),
                    LPARAM(0),
                );
            }
            let _ = DestroyMenu(self.menu);
            let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
}
