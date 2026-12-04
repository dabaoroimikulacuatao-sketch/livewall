//! Luồng render: giải mã, vẽ GDI, và ngủ sâu khi không có việc.

use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    FillRect, GdiFlush, GetDC, GetStockObject, IntersectClipRect, ReleaseDC, SetStretchBltMode,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLACK_BRUSH, COLORONCOLOR, DIB_RGB_COLORS,
    HDC, SRCCOPY,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateWaitableTimerExW, SetEvent, SetWaitableTimer, WaitForMultipleObjects,
    WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, IsWindow, PostMessageW};

use crate::animator::{self, Animation};
use crate::compose::{Canvas, Rect};
use crate::config::ScaleMode;
use crate::logic::{placement, screen_area, Activity, Pacer, Placement};

/// Yêu cầu từ luồng chính. Sao chép rất rẻ (đường dẫn dùng Arc).
#[derive(Clone)]
pub struct Order {
    /// Cửa sổ hình nền; 0 khi chưa gắn được vào desktop.
    pub hwnd: isize,
    pub activity: Activity,
    pub path: Arc<Path>,
    pub screen: (i32, i32),
    pub scale: ScaleMode,
    pub fps: u32,
    /// Tăng lên để nạp lại ảnh.
    pub reload: u64,
    /// Tăng lên để vẽ lại toàn bộ.
    pub repaint: u64,
    pub quit: bool,
}

struct Shared {
    order: Mutex<Order>,
    error: Mutex<Option<String>>,
    waker: Waker,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub struct Renderer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Renderer {
    /// `notify` nhận `message` khi có lỗi cần báo cho người dùng.
    pub fn spawn(order: Order, notify: isize, message: u32) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            order: Mutex::new(order),
            error: Mutex::new(None),
            waker: Waker::new()?,
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("render".into())
            .spawn(move || render_loop(&worker, notify, message))
            .map_err(|e| format!("Không tạo được luồng render: {e}"))?;
        Ok(Renderer {
            shared,
            thread: Some(thread),
        })
    }

    pub fn update(&self, change: impl FnOnce(&mut Order)) {
        change(&mut lock(&self.shared.order));
        self.shared.waker.wake();
    }

    pub fn take_error(&self) -> Option<String> {
        lock(&self.shared.error).take()
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.update(|order| order.quit = true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn render_loop(shared: &Shared, notify: isize, message: u32) {
    let mut player = Player::default();
    loop {
        let order = lock(&shared.order).clone();
        if order.quit {
            break;
        }
        let wake = match player.step(&order) {
            Ok(wake) => wake,
            Err(error) => {
                *lock(&shared.error) = Some(error);
                // SAFETY: PostMessageW an toàn từ mọi luồng.
                unsafe { PostMessageW(notify as HWND, message, 0, 0) };
                None
            }
        };
        shared.waker.wait(wake);
    }
}

#[derive(Default)]
struct Player {
    canvas: Option<Canvas>,
    animation: Option<Animation>,
    still: bool,
    failed: bool,
    pacer: Pacer,
    reload: u64,
    repaint: u64,
    hwnd: isize,
    redraw_all: bool,
}

impl Player {
    /// Làm phần việc đến hạn. Trả về thời điểm cần thức dậy (None = chờ lệnh).
    fn step(&mut self, order: &Order) -> Result<Option<Instant>, String> {
        if self.reload != order.reload {
            self.reload = order.reload;
            self.release_all();
            self.failed = false;
        }
        if self.repaint != order.repaint || self.hwnd != order.hwnd {
            self.repaint = order.repaint;
            self.hwnd = order.hwnd;
            self.redraw_all = true;
        }
        match order.activity {
            Activity::Released => {
                self.release_all();
                Ok(None)
            }
            Activity::Frozen => {
                self.release_decoder();
                if self.canvas.is_none() && !self.failed {
                    let result = self.load(order).and_then(|()| self.advance_once());
                    self.release_decoder();
                    self.remember_failure(result)?;
                }
                self.paint(order, Rect::default());
                Ok(None)
            }
            Activity::Playing | Activity::Throttled => {
                if self.failed {
                    self.paint(order, Rect::default());
                    return Ok(None);
                }
                let result = self.play(order);
                self.remember_failure(result)
            }
        }
    }

    fn release_decoder(&mut self) {
        self.animation = None;
        self.pacer.reset();
    }

    fn release_all(&mut self) {
        self.release_decoder();
        self.canvas = None;
        self.still = false;
    }

    fn remember_failure<T>(&mut self, result: Result<T, String>) -> Result<T, String> {
        if result.is_err() {
            self.failed = true;
            self.release_decoder();
        }
        result
    }

    fn load(&mut self, order: &Order) -> Result<(), String> {
        self.release_all(); // trả bộ nhớ cũ trước khi cấp phát mới
        let media = animator::open(&order.path, order.screen, order.scale)?;
        self.still = media.animation.is_none();
        self.canvas = Some(media.canvas);
        self.animation = media.animation;
        self.redraw_all = true;
        Ok(())
    }

    fn advance_once(&mut self) -> Result<(), String> {
        if let (Some(canvas), Some(animation)) = (self.canvas.as_mut(), self.animation.as_mut()) {
            animation.advance(canvas)?;
        }
        Ok(())
    }

    fn play(&mut self, order: &Order) -> Result<Option<Instant>, String> {
        if self.canvas.is_none() || (self.animation.is_none() && !self.still) {
            self.load(order)?;
        }
        let (Some(canvas), Some(animation)) = (self.canvas.as_mut(), self.animation.as_mut())
        else {
            self.paint(order, Rect::default()); // ảnh tĩnh: vẽ khi cần rồi ngủ
            return Ok(None);
        };
        let mut changed = Rect::default();
        let interval = Duration::from_secs(1) / order.fps.max(1);
        let throttled = order.activity == Activity::Throttled;
        let wake = self.pacer.step(Instant::now(), interval, throttled, || {
            animation.advance(canvas).map(|step| {
                changed = changed.union(step.changed);
                step.delay
            })
        })?;
        self.paint(order, changed);
        Ok(Some(wake))
    }

    /// Không vẽ gì nếu nội dung không đổi và không ai yêu cầu vẽ lại.
    fn paint(&mut self, order: &Order, changed: Rect) {
        let Some(canvas) = &self.canvas else { return };
        let area = if self.redraw_all {
            None
        } else if changed.is_empty() {
            return;
        } else {
            Some(changed)
        };
        if draw(order.hwnd, canvas, order.scale, area) {
            self.redraw_all = false;
        }
    }
}

fn draw(hwnd: isize, canvas: &Canvas, scale: ScaleMode, area: Option<Rect>) -> bool {
    let hwnd = hwnd as HWND;
    // QUAN TRỌNG: GetDC(null) trả về DC của cả màn hình.
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: bộ đệm canvas đúng bằng width*height*4; DC được trả lại ngay.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        let mut client: RECT = zeroed();
        GetClientRect(hwnd, &mut client);
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return false;
        }
        let image = (canvas.width() as i32, canvas.height() as i32);
        let target = placement(scale, (client.right, client.bottom), image);
        match area {
            Some(area) => {
                let (left, top, right, bottom) = screen_area(target, image, area);
                IntersectClipRect(dc, left, top, right, bottom);
            }
            None => fill_borders(dc, &client, target),
        }

        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = image.0;
        info.bmiHeader.biHeight = -image.1; // âm = top-down
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;

        SetStretchBltMode(dc, COLORONCOLOR);
        StretchDIBits(
            dc,
            target.x,
            target.y,
            target.w,
            target.h,
            0,
            0,
            image.0,
            image.1,
            canvas.pixels().as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        GdiFlush();
        ReleaseDC(hwnd, dc);
    }
    true
}

/// Viền đen cho chế độ Fit/Center.
unsafe fn fill_borders(dc: HDC, client: &RECT, p: Placement) {
    let brush = GetStockObject(BLACK_BRUSH);
    let (w, h) = (client.right, client.bottom);
    let borders = [
        (0, 0, p.x, h),
        (p.x + p.w, 0, w, h),
        (0, 0, w, p.y),
        (0, p.y + p.h, w, h),
    ];
    for (left, top, right, bottom) in borders {
        if right > left && bottom > top {
            FillRect(
                dc,
                &RECT {
                    left,
                    top,
                    right,
                    bottom,
                },
                brush,
            );
        }
    }
}

/// Event + timer độ phân giải cao: chờ chính xác, 0% CPU khi ngủ.
struct Waker {
    event: HANDLE,
    timer: HANDLE,
}

// SAFETY: handle của đối tượng kernel dùng được từ mọi luồng.
unsafe impl Send for Waker {}
unsafe impl Sync for Waker {}

impl Waker {
    fn new() -> Result<Self, String> {
        // SAFETY: không truyền con trỏ dữ liệu.
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            return Err("Không tạo được event".into());
        }
        // Null trên Windows 10 cũ hơn 1803: khi đó dùng timeout thường.
        // SAFETY: như trên.
        let timer = unsafe {
            CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        Ok(Waker { event, timer })
    }

    fn wake(&self) {
        // SAFETY: event còn sống cùng `self`.
        unsafe { SetEvent(self.event) };
    }

    fn wait(&self, until: Option<Instant>) {
        // SAFETY: các handle và `due` sống suốt lời gọi.
        unsafe {
            let Some(until) = until else {
                WaitForSingleObject(self.event, INFINITE);
                return;
            };
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            // Số âm = thời gian tương đối, đơn vị 100ns.
            let due = -((left.as_nanos() / 100).max(1) as i64);
            if !self.timer.is_null()
                && SetWaitableTimer(self.timer, &due, 0, None, null_mut(), 0) != 0
            {
                let handles = [self.event, self.timer];
                WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
            } else {
                WaitForSingleObject(self.event, left.as_millis().max(1) as u32);
            }
        }
    }
}

impl Drop for Waker {
    fn drop(&mut self) {
        // SAFETY: handle do `new` tạo.
        unsafe {
            CloseHandle(self.event);
            if !self.timer.is_null() {
                CloseHandle(self.timer);
            }
        }
    }
}
