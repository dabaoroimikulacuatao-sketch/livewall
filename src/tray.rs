//! Biểu tượng khay hệ thống và menu chuột phải.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, PostMessageW,
    SetForegroundWindow, TrackPopupMenu, IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

use crate::{copy_wide, wide};

/// Message mà khay hệ thống gửi về; lParam là sự kiện chuột.
pub const WM_TRAY: u32 = WM_APP + 1;

#[derive(Clone, Copy)]
pub enum Command {
    Settings,
    TogglePause,
    ToggleAutostart,
    Exit,
}

pub struct Tray {
    window: HWND,
    added: bool,
    paused: bool,
}

impl Tray {
    pub fn new(window: HWND) -> Self {
        let mut tray = Tray {
            window,
            added: false,
            paused: false,
        };
        tray.ensure();
        tray
    }

    fn data(&self) -> NOTIFYICONDATAW {
        // SAFETY: NOTIFYICONDATAW toàn số 0 là hợp lệ.
        let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.window;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        // SAFETY: biểu tượng dùng chung của hệ thống, không cần giải phóng.
        data.hIcon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
        let tip = if self.paused {
            "Live Wallpaper (tạm dừng)"
        } else {
            "Live Wallpaper"
        };
        copy_wide(&mut data.szTip, tip);
        data
    }

    /// Lúc mới boot taskbar có thể chưa sẵn sàng: gọi lại cho tới khi được.
    pub fn ensure(&mut self) {
        if !self.added {
            let mut data = self.data();
            // SAFETY: `data` đã khởi tạo đủ.
            self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &mut data) } != 0;
        }
    }

    /// Sau khi Explorer khởi động lại.
    pub fn recreate(&mut self) {
        self.added = false;
        self.ensure();
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        let mut data = self.data();
        // SAFETY: như trên.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut data) };
    }

    /// Thông báo nổi, không chặn chương trình.
    pub fn notify(&self, text: &str) {
        let mut data = self.data();
        data.uFlags |= NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        copy_wide(&mut data.szInfoTitle, "Live Wallpaper");
        copy_wide(&mut data.szInfo, text);
        // SAFETY: như trên.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut data) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let mut data = self.data();
        // SAFETY: xoá đúng biểu tượng đã thêm.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &mut data) };
    }
}

pub fn show_menu(window: HWND, paused: bool, autostart: bool) -> Option<Command> {
    let items = [
        (1, "Mở bảng điều khiển", false, Command::Settings),
        (
            2,
            if paused {
                "Tiếp tục"
            } else {
                "Tạm dừng"
            },
            false,
            Command::TogglePause,
        ),
        (
            3,
            "Khởi động cùng Windows",
            autostart,
            Command::ToggleAutostart,
        ),
        (4, "Thoát", false, Command::Exit),
    ];
    // SAFETY: menu được hủy trước khi trả về.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for (id, label, checked, _) in items {
            if id == 4 {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
            let flags = if checked {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            AppendMenuW(menu, flags, id, wide(label).as_ptr());
        }
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        // Bắt buộc để menu tự đóng khi bấm ra ngoài.
        SetForegroundWindow(window);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            window,
            null(),
        );
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        items
            .iter()
            .find(|item| item.0 == chosen as usize)
            .map(|item| item.3)
    }
}
