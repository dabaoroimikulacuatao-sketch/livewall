//! Mọi thứ liên quan Win32: gắn vào desktop, vẽ GDI, hotkey, fullscreen, chờ message.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetDC, ReleaseDC, ScreenToClient, SetStretchBltMode, StretchDIBits,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, COLORONCOLOR, DIB_RGB_COLORS, HDC, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE,
    TIMER_ALL_ACCESS,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::animator::Frame;

/// Message không công bố của Explorer: yêu cầu tạo lớp WorkerW sau các icon.
const WM_SPAWN_WORKERW: u32 = 0x052C;
const HOTKEY_ID: i32 = 1;

thread_local! {
    /// Frame đang hiển thị, để vẽ lại khi nhận WM_PAINT.
    static CURRENT: RefCell<Option<Arc<Frame>>> = const { RefCell::new(None) };
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub fn message_box(text: &str, is_error: bool) {
    let (text, title) = (wide(text), wide("Live Wallpaper"));
    let icon = if is_error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    // SAFETY: hai chuỗi kết thúc bằng NUL.
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | icon) };
}

// ---------------------------------------------------------------- Tìm lớp desktop

struct Layer {
    parent: HWND,
    /// Khác null trên Windows 11 24H2+: cửa sổ của ta phải nằm ngay DƯỚI lớp icon này.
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

    // Windows 11 24H2+ ("raised desktop"): Progman không có bề mặt GDI, icon và
    // WorkerW đều là con của Progman.
    let ex_style = GetWindowLongW(progman, GWL_EXSTYLE) as u32;
    if ex_style & WS_EX_NOREDIRECTIONBITMAP != 0 {
        let defview = find_child(progman, null_mut(), "SHELLDLL_DefView");
        if defview.is_null() {
            return None;
        }
        return Some(Layer {
            parent: progman,
            defview,
        });
    }

    // Windows 10 / 11 cũ: tìm cửa sổ top-level chứa icon, lấy WorkerW đứng sau nó.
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

    // Dự phòng: WorkerW là con của Progman.
    let worker = find_child(progman, null_mut(), "WorkerW");
    (!worker.is_null()).then_some(Layer {
        parent: worker,
        defview: null_mut(),
    })
}

// ---------------------------------------------------------------- Cửa sổ hình nền

pub struct Desktop {
    hwnd: HWND,
    parent: HWND,
    defview: HWND,
    width: i32,
    height: i32,
}

impl Desktop {
    pub fn attach_with_retry(interval: Duration, timeout: Duration) -> Option<Self> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(desktop) = Self::attach() {
                return Some(desktop);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(interval);
        }
    }

    pub fn attach() -> Option<Self> {
        // SAFETY: chỉ dùng handle vừa lấy từ hệ thống; chuỗi kết thúc bằng NUL.
        unsafe {
            let layer = find_layer()?;
            let raised = !layer.defview.is_null();
            eprintln!(
                "Kiểu desktop: {}",
                if raised {
                    "24H2+ (raised)"
                } else {
                    "WorkerW cổ điển"
                }
            );

            let instance = GetModuleHandleW(null());
            let class_name = wide("RustLiveWallpaperWindow");
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class_name.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&class); // lần gọi sau báo "đã tồn tại", bỏ qua

            let mut ex_style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE; // ẩn khỏi Taskbar/Alt-Tab
            if raised {
                ex_style |= WS_EX_LAYERED;
            }
            let (width, height) = screen_size();
            let hwnd = CreateWindowExW(
                ex_style,
                class_name.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                width,
                height,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            // Từ đây, nếu lỗi thì Drop sẽ hủy cửa sổ.
            let desktop = Desktop {
                hwnd,
                parent: layer.parent,
                defview: layer.defview,
                width,
                height,
            };

            if raised && SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) == 0 {
                return None;
            }

            // Tài liệu SetParent: phải đổi WS_POPUP -> WS_CHILD trước khi gọi.
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            SetWindowLongW(hwnd, GWL_STYLE, ((style & !WS_POPUP) | WS_CHILD) as i32);
            SetParent(hwnd, layer.parent);
            if GetAncestor(hwnd, GA_PARENT) != layer.parent {
                return None;
            }

            desktop.place();
            Some(desktop)
        }
    }

    /// Phủ đúng màn hình chính, đúng thứ tự lớp.
    fn place(&self) {
        // SAFETY: handle thuộc về struct này hoặc lấy từ Explorer.
        unsafe {
            // Toạ độ cửa sổ con tính theo parent, vốn trải trên toàn bộ các màn hình.
            let mut origin = POINT { x: 0, y: 0 };
            ScreenToClient(self.parent, &mut origin);
            // `defview` null == HWND_TOP.
            SetWindowPos(
                self.hwnd,
                self.defview,
                origin.x,
                origin.y,
                self.width,
                self.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub fn is_alive(&self) -> bool {
        // SAFETY: các hàm này chấp nhận handle đã bị hủy.
        unsafe {
            IsWindow(self.hwnd) != 0
                && GetAncestor(self.hwnd, GA_PARENT) == self.parent
                && (self.defview.is_null() || IsWindow(self.defview) != 0)
        }
    }

    /// Xử lý đổi độ phân giải và trường hợp Explorer xáo thứ tự lớp.
    pub fn refresh(&mut self) {
        let size = screen_size();
        // SAFETY: chỉ truy vấn quan hệ giữa các cửa sổ.
        let misplaced =
            !self.defview.is_null() && unsafe { GetWindow(self.defview, GW_HWNDNEXT) } != self.hwnd;
        if size != (self.width, self.height) || misplaced {
            (self.width, self.height) = size;
            self.place();
        }
    }

    pub fn present(&self, frame: &Arc<Frame>) {
        CURRENT.with(|c| *c.borrow_mut() = Some(Arc::clone(frame)));
        // SAFETY: DC được trả lại ngay sau khi vẽ.
        unsafe {
            let dc = GetDC(self.hwnd);
            if !dc.is_null() {
                draw(dc, self.hwnd, frame);
                ReleaseDC(self.hwnd, dc);
            }
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: cửa sổ do chính luồng này tạo.
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Vẽ kiểu "cover": lấp đầy màn hình, giữ tỉ lệ, phần thừa bị cắt.
unsafe fn draw(dc: HDC, hwnd: HWND, frame: &Frame) {
    let mut client: RECT = zeroed();
    GetClientRect(hwnd, &mut client);

    let (screen_w, screen_h) = (i64::from(client.right), i64::from(client.bottom));
    let (frame_w, frame_h) = (i64::from(frame.width), i64::from(frame.height));
    if screen_w <= 0 || screen_h <= 0 || frame_w <= 0 || frame_h <= 0 {
        return;
    }
    let (dest_w, dest_h) = if screen_w * frame_h >= screen_h * frame_w {
        (screen_w, (frame_h * screen_w + frame_w - 1) / frame_w)
    } else {
        ((frame_w * screen_h + frame_h - 1) / frame_h, screen_h)
    };

    let mut info: BITMAPINFO = zeroed();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = frame.width as i32;
    info.bmiHeader.biHeight = -(frame.height as i32); // âm = top-down
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;

    SetStretchBltMode(dc, COLORONCOLOR); // chế độ co giãn rẻ nhất cho ảnh màu
    StretchDIBits(
        dc,
        ((screen_w - dest_w) / 2) as i32,
        ((screen_h - dest_h) / 2) as i32,
        dest_w as i32,
        dest_h as i32,
        0,
        0,
        frame.width as i32,
        frame.height as i32,
        frame.bgra.as_ptr().cast(),
        &info,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => 1, // không xoá nền, tránh nhấp nháy
        WM_PAINT => {
            let mut paint: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(hwnd, &mut paint);
            CURRENT.with(|c| {
                if let Some(frame) = c.borrow().as_ref() {
                    draw(dc, hwnd, frame);
                }
            });
            EndPaint(hwnd, &paint);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

// ---------------------------------------------------------------- Hệ thống

fn screen_size() -> (i32, i32) {
    // SAFETY: không có con trỏ.
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// Cửa sổ đang active có phủ kín màn hình chính không (game, video fullscreen...).
pub fn fullscreen_app_active() -> bool {
    // SAFETY: bộ đệm đủ lớn và độ dài được truyền đúng.
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null()
            || window == GetShellWindow()
            || window == GetDesktopWindow()
            || IsWindowVisible(window) == 0
            || IsIconic(window) != 0
        {
            return false;
        }

        // Bấm vào desktop làm Progman/WorkerW (vốn phủ kín màn hình) thành foreground.
        let mut class = [0u16; 32];
        let len = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..len]);
        if class == "Progman" || class == "WorkerW" {
            return false;
        }

        let mut rect: RECT = zeroed();
        if GetWindowRect(window, &mut rect) == 0 {
            return false;
        }
        let (width, height) = screen_size();
        rect.left <= 0 && rect.top <= 0 && rect.right >= width && rect.bottom >= height
    }
}

pub struct HotKey;

impl HotKey {
    /// Ctrl + Alt + Q, gắn với luồng hiện tại (không phụ thuộc cửa sổ).
    pub fn register() -> Option<Self> {
        let modifiers = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        // SAFETY: không có con trỏ cần quản lý.
        let ok = unsafe { RegisterHotKey(null_mut(), HOTKEY_ID, modifiers, u32::from(b'Q')) };
        (ok != 0).then_some(HotKey)
    }
}

impl Drop for HotKey {
    fn drop(&mut self) {
        // SAFETY: hủy đúng hotkey đã đăng ký trên luồng này.
        unsafe { UnregisterHotKey(null_mut(), HOTKEY_ID) };
    }
}

/// Xử lý hết message đang chờ. Trả về `false` khi người dùng yêu cầu thoát.
pub fn pump_messages() -> bool {
    // SAFETY: `message` là bộ đệm hợp lệ.
    unsafe {
        let mut message: MSG = zeroed();
        while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
            let hotkey = message.message == WM_HOTKEY && message.wParam == HOTKEY_ID as usize;
            if hotkey || message.message == WM_QUIT {
                return false;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    true
}

pub fn restore_wallpaper() {
    let mut path = [0u16; 260];
    // SAFETY: bộ đệm MAX_PATH, độ dài truyền đúng.
    unsafe {
        // Lấy đúng đường dẫn hiện tại rồi đặt lại. Không dùng SPIF_UPDATEINIFILE
        // để không ghi đè thiết lập của người dùng.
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

/// Ngủ cho tới khi hết giờ HOẶC có message (hotkey, vẽ lại...), không tốn CPU.
pub struct Waiter(HANDLE);

impl Waiter {
    pub fn new() -> Self {
        // Timer độ phân giải cao (Windows 10 1803+) giữ nhịp frame đều mà không
        // phải nâng timer resolution của cả hệ thống. Null thì dùng timeout thường.
        // SAFETY: không truyền con trỏ.
        Waiter(unsafe {
            CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        })
    }

    pub fn wait(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        // SAFETY: `due` và handle sống suốt lời gọi.
        unsafe {
            // Số âm = thời gian tương đối, đơn vị 100ns.
            let due = -((duration.as_nanos() / 100).max(1) as i64);
            if !self.0.is_null() && SetWaitableTimer(self.0, &due, 0, None, null(), 0) != 0 {
                MsgWaitForMultipleObjectsEx(1, &self.0, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            } else {
                let millis = duration.as_millis().max(1) as u32;
                MsgWaitForMultipleObjectsEx(0, null(), millis, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: handle do `new` tạo.
            unsafe { CloseHandle(self.0) };
        }
    }
}
