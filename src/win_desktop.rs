//! Cửa sổ hình nền gắn vào lớp WorkerW / Progman của desktop.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ScreenToClient, ValidateRect};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::wide;

/// Message không công bố của Explorer: yêu cầu tạo lớp WorkerW sau các icon.
const WM_SPAWN_WORKERW: u32 = 0x052C;

static CONTROL_WINDOW: AtomicIsize = AtomicIsize::new(0);
static REPAINT_MESSAGE: AtomicIsize = AtomicIsize::new(0);

/// Nơi nhận thông báo khi Windows yêu cầu vẽ lại hình nền.
pub fn set_repaint_target(window: isize, message: u32) {
    CONTROL_WINDOW.store(window, Ordering::Relaxed);
    REPAINT_MESSAGE.store(message as isize, Ordering::Relaxed);
}

pub fn screen_size() -> (i32, i32) {
    // SAFETY: không có con trỏ.
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

struct Layer {
    parent: HWND,
    /// Khác null trên Windows 11 24H2+: cửa sổ phải nằm ngay DƯỚI lớp icon này.
    defview: HWND,
}

unsafe fn find_child(parent: HWND, after: HWND, class: &str) -> HWND {
    let class = wide(class);
    FindWindowExW(parent, after, class.as_ptr(), null())
}

unsafe fn process_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    pid
}

unsafe fn find_layer() -> Option<Layer> {
    let progman = FindWindowW(wide("Progman").as_ptr(), null());
    if progman.is_null() {
        return None;
    }
    let mut result = 0usize;
    SendMessageTimeoutW(
        progman,
        WM_SPAWN_WORKERW,
        0xD,
        1,
        SMTO_NORMAL,
        1000,
        &mut result,
    );

    // Windows 11 24H2+: Progman không có bề mặt GDI, icon và WorkerW là con của nó.
    if GetWindowLongW(progman, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP != 0 {
        let defview = find_child(progman, null_mut(), "SHELLDLL_DefView");
        return (!defview.is_null()).then_some(Layer {
            parent: progman,
            defview,
        });
    }

    // Windows 10 / 11 cũ: tìm cửa sổ chứa icon, lấy WorkerW đứng sau nó.
    let mut top = null_mut();
    loop {
        top = FindWindowExW(null_mut(), top, null(), null());
        if top.is_null() {
            break;
        }
        if find_child(top, null_mut(), "SHELLDLL_DefView").is_null() {
            continue;
        }
        let worker = find_child(null_mut(), top, "WorkerW");
        // Nhiều tiến trình có cửa sổ ẩn tên "WorkerW": chỉ nhận cái của Explorer.
        if !worker.is_null()
            && IsWindowVisible(worker) != 0
            && process_of(worker) == process_of(progman)
        {
            return Some(Layer {
                parent: worker,
                defview: null_mut(),
            });
        }
        break;
    }
    let worker = find_child(progman, null_mut(), "WorkerW");
    (!worker.is_null()).then_some(Layer {
        parent: worker,
        defview: null_mut(),
    })
}

pub struct Desktop {
    window: HWND,
    parent: HWND,
    defview: HWND,
    size: (i32, i32),
}

impl Desktop {
    /// `None` khi Explorer chưa sẵn sàng; người gọi thử lại sau.
    pub fn attach() -> Option<Self> {
        // SAFETY: chỉ dùng handle vừa lấy từ hệ thống; chuỗi kết thúc bằng NUL.
        unsafe {
            let layer = find_layer()?;
            let raised = !layer.defview.is_null();

            let instance = GetModuleHandleW(null());
            let class_name = wide("RustLiveWallpaperWindow");
            let mut class: WNDCLASSEXW = zeroed();
            class.cbSize = size_of::<WNDCLASSEXW>() as u32;
            class.lpfnWndProc = Some(window_proc);
            class.hInstance = instance;
            class.lpszClassName = class_name.as_ptr();
            RegisterClassExW(&class); // lần sau báo "đã tồn tại", bỏ qua

            let mut ex_style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            if raised {
                ex_style |= WS_EX_LAYERED;
            }
            let size = screen_size();
            let window = CreateWindowExW(
                ex_style,
                class_name.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                size.0,
                size.1,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if window.is_null() {
                return None;
            }
            // Từ đây nếu lỗi thì Drop sẽ hủy cửa sổ.
            let desktop = Desktop {
                window,
                parent: layer.parent,
                defview: layer.defview,
                size,
            };

            if raised && SetLayeredWindowAttributes(window, 0, 255, LWA_ALPHA) == 0 {
                return None;
            }
            // Tài liệu SetParent: đổi WS_POPUP -> WS_CHILD trước khi gọi.
            let style = GetWindowLongW(window, GWL_STYLE) as u32;
            SetWindowLongW(window, GWL_STYLE, ((style & !WS_POPUP) | WS_CHILD) as i32);
            SetParent(window, layer.parent);
            if GetAncestor(window, GA_PARENT) != layer.parent {
                return None;
            }
            desktop.place();
            Some(desktop)
        }
    }

    pub fn window(&self) -> isize {
        self.window as isize
    }

    fn place(&self) {
        // SAFETY: handle thuộc struct này hoặc của Explorer.
        unsafe {
            // Toạ độ con tính theo parent, vốn trải trên mọi màn hình.
            let mut origin = POINT { x: 0, y: 0 };
            ScreenToClient(self.parent, &mut origin);
            // `defview` null == HWND_TOP.
            SetWindowPos(
                self.window,
                self.defview,
                origin.x,
                origin.y,
                self.size.0,
                self.size.1,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    /// `false` sau khi Explorer khởi động lại.
    pub fn is_alive(&self) -> bool {
        // SAFETY: các hàm này chấp nhận handle đã bị hủy.
        unsafe {
            IsWindow(self.window) != 0
                && GetAncestor(self.window, GA_PARENT) == self.parent
                && (self.defview.is_null() || IsWindow(self.defview) != 0)
        }
    }

    /// Sửa vị trí/thứ tự lớp. Trả về `true` nếu độ phân giải đã đổi.
    pub fn refresh(&mut self) -> bool {
        let size = screen_size();
        let resized = size != self.size;
        // SAFETY: chỉ truy vấn quan hệ giữa các cửa sổ.
        let misplaced = !self.defview.is_null()
            && unsafe { GetWindow(self.defview, GW_HWNDNEXT) } != self.window;
        if resized || misplaced {
            self.size = size;
            self.place();
        }
        resized
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: cửa sổ do luồng này tạo.
        unsafe {
            if IsWindow(self.window) != 0 {
                DestroyWindow(self.window);
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => 1, // không xoá nền, tránh nhấp nháy
        WM_PAINT => {
            // Việc vẽ thuộc luồng render: chỉ đánh dấu vùng đã xử lý và báo lại.
            ValidateRect(window, null());
            PostMessageW(
                CONTROL_WINDOW.load(Ordering::Relaxed) as HWND,
                REPAINT_MESSAGE.load(Ordering::Relaxed) as u32,
                0,
                0,
            );
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

/// Yêu cầu Windows vẽ lại hình nền tĩnh gốc.
pub fn restore_wallpaper() {
    let mut path = [0u16; 260];
    // SAFETY: bộ đệm MAX_PATH, độ dài truyền đúng. Không ghi vào hồ sơ người dùng.
    unsafe {
        if SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            path.as_mut_ptr().cast(),
            0,
        ) != 0
        {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                path.as_mut_ptr().cast(),
                SPIF_SENDCHANGE,
            );
        }
    }
}
