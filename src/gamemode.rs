//! Phát hiện game/ứng dụng toàn màn hình, theo dõi tiến trình, hạ độ ưu tiên.

use std::mem::{size_of, zeroed};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS,
};
use windows_sys::Win32::UI::Shell::SHQueryUserNotificationState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, GWL_STYLE,
    WS_CAPTION,
};

use crate::logic::exe_matches;

const PROCESS_SCAN: Duration = Duration::from_secs(2);

/// Game luôn được ưu tiên CPU hơn hình nền. Không dùng IDLE để menu khay hệ thống
/// vẫn phản hồi khi CPU bị chiếm hết.
pub fn lower_priority() {
    // SAFETY: handle giả của tiến trình hiện tại.
    unsafe { SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS) };
}

/// Cửa sổ ứng dụng đang active, bỏ qua desktop, taskbar và cửa sổ của chính mình.
unsafe fn foreground_app() -> Option<HWND> {
    let window = GetForegroundWindow();
    if window.is_null()
        || window == GetShellWindow()
        || window == GetDesktopWindow()
        || IsWindowVisible(window) == 0
        || IsIconic(window) != 0
    {
        return None;
    }
    let mut process = 0;
    GetWindowThreadProcessId(window, &mut process);
    if process == GetCurrentProcessId() {
        return None;
    }
    let mut class = [0u16; 64];
    let length = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
    let class = String::from_utf16_lossy(&class[..length]);
    let ignored = [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        crate::ui::CLASS_NAME,
        // Alt-Tab / Task View phủ màn hình trong chốc lát.
        "XamlExplorerHostIslandWindow",
        "MultitaskingViewFrame",
        "ForegroundStaging",
    ];
    (!ignored.contains(&class.as_str())).then_some(window)
}

pub fn other_app_active() -> bool {
    // SAFETY: chỉ truy vấn.
    unsafe { foreground_app().is_some() }
}

/// Game D3D độc quyền, hoặc cửa sổ fullscreen/borderless che kín một màn hình.
pub fn fullscreen_active() -> bool {
    // SAFETY: các bộ đệm đủ lớn và đúng kích thước khai báo.
    unsafe {
        let mut state = 0;
        // 1 = không có người dùng (khoá/screensaver), 3 = D3D fullscreen, 4 = trình chiếu.
        if SHQueryUserNotificationState(&mut state) >= 0 && matches!(state, 1 | 3 | 4) {
            return true;
        }
        let Some(window) = foreground_app() else {
            return false;
        };

        let mut rect: RECT = zeroed();
        let mut monitor: MONITORINFO = zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        // 2 = MONITOR_DEFAULTTONEAREST
        if GetWindowRect(window, &mut rect) == 0
            || GetMonitorInfoW(MonitorFromWindow(window, 2), &mut monitor) == 0
        {
            return false;
        }
        let screen = monitor.rcMonitor;
        let covers = rect.left <= screen.left
            && rect.top <= screen.top
            && rect.right >= screen.right
            && rect.bottom >= screen.bottom;
        // Cửa sổ thường đang maximize trên màn hình phụ không có taskbar thì bỏ qua.
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        let secondary = monitor.dwFlags & 1 == 0; // 1 = MONITORINFOF_PRIMARY
        covers && !(secondary && IsZoomed(window) != 0 && style & WS_CAPTION == WS_CAPTION)
    }
}

fn any_running(list: &[String]) -> bool {
    // SAFETY: dwSize được đặt đúng; snapshot được đóng.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 && !found {
            let name = &entry.szExeFile;
            let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            found = exe_matches(&name[..length], list);
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        found
    }
}

/// Quét danh sách tiến trình tối đa 2 giây một lần.
#[derive(Default)]
pub struct Watcher {
    scanned: Option<Instant>,
    running: bool,
}

impl Watcher {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn check(&mut self, list: &[String]) -> bool {
        if list.is_empty() {
            return false;
        }
        if self.scanned.is_none_or(|at| at.elapsed() >= PROCESS_SCAN) {
            self.running = any_running(list);
            self.scanned = Some(Instant::now());
        }
        self.running
    }
}
