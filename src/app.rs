//! Tiến trình chính: khay hệ thống, trạng thái, desktop. Việc vẽ nằm ở luồng render.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, Config, GameMode};
use crate::gamemode::{self, Watcher};
use crate::logic::{decide, Activity, Signals};
use crate::render::{Order, Renderer};
use crate::startup::{self, SingleInstance};
use crate::tray::{self, Command, Tray, WM_TRAY};
use crate::win_desktop::{self, Desktop};
use crate::{ui, wide};

pub const CONTROL_CLASS: &str = "LiveWallControl";
pub const WM_APP_RELOAD: u32 = WM_APP + 2;
const WM_APP_SHOW_SETTINGS: u32 = WM_APP + 3;
const WM_APP_REPAINT: u32 = WM_APP + 4;
const WM_APP_ERROR: u32 = WM_APP + 5;

const TIMER_ID: usize = 1;
const HOTKEY_ID: i32 = 1;
const BOOT_WINDOW: Duration = Duration::from_secs(15);

const SESSION_CHANGE: u32 = 0x02B1; // WM_WTSSESSION_CHANGE
const SESSION_LOCK: usize = 7;
const SESSION_UNLOCK: usize = 8;
const POWER_SETTING_CHANGE: usize = 0x8013; // PBT_POWERSETTINGCHANGE
const CONSOLE_DISPLAY_STATE: GUID = GUID {
    data1: 0x6fe6_9556,
    data2: 0x704a,
    data3: 0x47a0,
    data4: [0x8f, 0x24, 0xc2, 0x8d, 0x93, 0x6f, 0xda, 0x47],
};

/// POWERBROADCAST_SETTING với dữ liệu là một DWORD.
#[repr(C)]
struct PowerSetting {
    guid: GUID,
    length: u32,
    data: u32,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterPowerSettingNotification(
        recipient: *mut c_void,
        setting: *const GUID,
        flags: u32,
    ) -> *mut c_void;
    fn UnregisterPowerSettingNotification(handle: *mut c_void) -> i32;
}

#[derive(Clone, Copy)]
enum Event {
    Tick,
    TrayMenu,
    ShowSettings,
    Reload,
    Repaint,
    RenderError,
    TaskbarCreated,
    Locked(bool),
    DisplayOff(bool),
    Quit,
}

// Cửa sổ chỉ ghi sự kiện vào hàng đợi; vòng lặp chính xử lý. Nhờ vậy không bao giờ
// bị gọi lồng nhau khi menu đang mở.
thread_local! {
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
}
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn control_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let event = match message {
        WM_TIMER => Some(Event::Tick),
        WM_TRAY => match lparam as u32 {
            WM_RBUTTONUP => Some(Event::TrayMenu),
            WM_LBUTTONDBLCLK => Some(Event::ShowSettings),
            _ => None,
        },
        WM_HOTKEY | WM_CLOSE => Some(Event::Quit),
        WM_APP_SHOW_SETTINGS => Some(Event::ShowSettings),
        WM_APP_RELOAD => Some(Event::Reload),
        WM_APP_REPAINT => Some(Event::Repaint),
        WM_APP_ERROR => Some(Event::RenderError),
        WM_DISPLAYCHANGE => Some(Event::Tick),
        SESSION_CHANGE => match wparam {
            SESSION_LOCK => Some(Event::Locked(true)),
            SESSION_UNLOCK => Some(Event::Locked(false)),
            _ => None,
        },
        WM_POWERBROADCAST if wparam == POWER_SETTING_CHANGE && lparam != 0 => {
            // 0 = tắt, 1 = bật, 2 = mờ
            Some(Event::DisplayOff(
                (*(lparam as *const PowerSetting)).data == 0,
            ))
        }
        other if other != 0 && other == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            Some(Event::TaskbarCreated)
        }
        _ => None,
    };
    match event {
        Some(event) => {
            EVENTS.with(|queue| queue.borrow_mut().push_back(event));
            // Message "sent" không làm GetMessageW trả về: đánh thức vòng lặp.
            PostMessageW(window, WM_NULL, 0, 0);
            LRESULT::from(message == WM_POWERBROADCAST)
        }
        None => DefWindowProcW(window, message, wparam, lparam),
    }
}

/// Cửa sổ ẩn cấp cao nhất (message-only sẽ không nhận được TaskbarCreated).
fn create_control_window() -> Result<HWND, String> {
    // SAFETY: chuỗi kết thúc bằng NUL và sống suốt lời gọi.
    unsafe {
        let instance = GetModuleHandleW(null());
        let name = wide(CONTROL_CLASS);
        let mut class: WNDCLASSEXW = zeroed();
        class.cbSize = size_of::<WNDCLASSEXW>() as u32;
        class.lpfnWndProc = Some(control_proc);
        class.hInstance = instance;
        class.lpszClassName = name.as_ptr();
        RegisterClassExW(&class);
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            name.as_ptr(),
            name.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            Err("Không tạo được cửa sổ điều khiển".into())
        } else {
            Ok(window)
        }
    }
}

/// Đã có bản đang chạy: nhờ nó làm việc rồi thoát.
fn hand_over(show_settings: bool) -> Result<(), String> {
    let class = wide(CONTROL_CLASS);
    for _ in 0..20 {
        // SAFETY: chuỗi kết thúc bằng NUL.
        unsafe {
            let target = FindWindowW(class.as_ptr(), null());
            if !target.is_null() {
                AllowSetForegroundWindow(u32::MAX);
                let message = if show_settings {
                    WM_APP_SHOW_SETTINGS
                } else {
                    WM_APP_RELOAD
                };
                PostMessageW(target, message, 0, 0);
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("Một bản livewall khác (có thể là bản cũ) đang chạy. Thoát nó bằng Ctrl+Alt+Q hoặc Task Manager rồi mở lại.".into())
}

/// Đường dẫn ảnh, và có nên thử nạp nó hay không.
fn wallpaper_of(config: &Config) -> (Arc<Path>, bool) {
    let path: Arc<Path> = Arc::from(config.wallpaper_path(&config::exe_dir()));
    // Ảnh đã chọn mà bị mất thì vẫn thử, để người dùng được báo lỗi.
    let usable = config.wallpaper.is_some() || path.is_file();
    (path, usable)
}

struct App {
    window: HWND,
    config: Config,
    renderer: Renderer,
    desktop: Option<Desktop>,
    tray: Tray,
    watcher: Watcher,
    user_paused: bool,
    locked: bool,
    display_off: bool,
    session_registered: bool,
    sent: (Activity, isize),
    started: Instant,
    timer: u32,
    /// `false` khi người dùng chưa chọn ảnh nào: không báo lỗi, chỉ chờ.
    has_picture: bool,
}

impl App {
    fn evaluate(&mut self) {
        let hidden = self.locked || self.display_off;
        let mode = self.config.game_mode;
        let list = &self.config.watchlist;
        let signals = Signals {
            hidden,
            fullscreen: !hidden && gamemode::fullscreen_active(),
            user_paused: self.user_paused,
            other_app_active: mode == GameMode::Throttle
                && list.is_empty()
                && gamemode::other_app_active(),
            watched_running: !hidden && mode != GameMode::Pause && self.watcher.check(list),
            watchlist_empty: list.is_empty(),
        };
        let activity = if self.has_picture {
            decide(mode, signals)
        } else {
            Activity::Released
        };
        let next = (activity, self.desktop.as_ref().map_or(0, Desktop::window));
        if next != self.sent {
            self.sent = next;
            self.renderer
                .update(|order| (order.activity, order.hwnd) = next);
        }
    }

    fn reload_picture(&mut self) {
        let (path, has_picture) = wallpaper_of(&self.config);
        self.has_picture = has_picture;
        let screen = win_desktop::screen_size();
        let (scale, fps) = (self.config.scale, self.config.fps);
        self.renderer.update(|order| {
            order.path = path;
            order.screen = screen;
            order.scale = scale;
            order.fps = fps;
            order.reload += 1;
        });
    }

    fn tick(&mut self) {
        if !self.session_registered {
            // Lúc mới boot dịch vụ Terminal Services có thể chưa sẵn sàng.
            // SAFETY: cửa sổ còn sống; 0 = NOTIFY_FOR_THIS_SESSION.
            self.session_registered =
                unsafe { WTSRegisterSessionNotification(self.window, 0) } != 0;
        }
        self.tray.ensure();
        if self.desktop.as_ref().is_some_and(|d| !d.is_alive()) {
            self.desktop = None; // Explorer vừa khởi động lại
        }
        if self.desktop.is_none() {
            self.desktop = Desktop::attach();
        }
        if self.desktop.as_mut().is_some_and(Desktop::refresh) {
            self.reload_picture(); // đổi độ phân giải
        }
        self.evaluate();
        self.schedule();
    }

    fn schedule(&mut self) {
        let interval = if self.desktop.is_none() && self.started.elapsed() < BOOT_WINDOW {
            200
        } else if self.locked || self.display_off {
            2000
        } else {
            500
        };
        if interval != self.timer {
            self.timer = interval;
            // SAFETY: cửa sổ còn sống.
            unsafe { SetTimer(self.window, TIMER_ID, interval, None) };
        }
    }

    fn open_settings(&self) {
        let class = wide(ui::CLASS_NAME);
        // SAFETY: chuỗi kết thúc bằng NUL.
        unsafe {
            let existing = FindWindowW(class.as_ptr(), null());
            if !existing.is_null() {
                ShowWindow(existing, SW_RESTORE);
                SetForegroundWindow(existing);
                return;
            }
        }
        let spawned = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).arg("--settings").spawn());
        if let Err(error) = spawned {
            self.tray
                .notify(&format!("Không mở được bảng điều khiển: {error}"));
        }
    }

    /// Trả về `false` khi cần thoát.
    fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Tick => self.tick(),
            Event::TrayMenu => {
                let autostart = startup::autostart_enabled();
                match tray::show_menu(self.window, self.user_paused, autostart) {
                    Some(Command::Settings) => self.open_settings(),
                    Some(Command::TogglePause) => {
                        self.user_paused = !self.user_paused;
                        self.tray.set_paused(self.user_paused);
                        self.evaluate();
                    }
                    Some(Command::ToggleAutostart) => {
                        if let Err(error) = startup::set_autostart(!autostart) {
                            self.tray.notify(&error);
                        }
                    }
                    Some(Command::Exit) => return false,
                    None => {}
                }
            }
            Event::ShowSettings => self.open_settings(),
            Event::Reload => {
                self.config = Config::load(&config::config_path());
                self.watcher.reset();
                self.reload_picture();
                self.evaluate();
            }
            Event::Repaint => self.renderer.update(|order| order.repaint += 1),
            Event::RenderError => {
                if let Some(error) = self.renderer.take_error() {
                    self.tray.notify(&error);
                }
            }
            Event::TaskbarCreated => {
                self.tray.recreate();
                self.desktop = None;
                self.tick();
            }
            Event::Locked(locked) => {
                self.locked = locked;
                self.evaluate();
                self.schedule();
            }
            Event::DisplayOff(off) => {
                self.display_off = off;
                self.evaluate();
                self.schedule();
            }
            Event::Quit => return false,
        }
        true
    }
}

pub fn run(show_settings: bool) -> Result<(), String> {
    let Some(_instance) = SingleInstance::acquire(startup::MAIN_MUTEX) else {
        return hand_over(show_settings);
    };
    gamemode::lower_priority();

    let window = create_control_window()?;
    win_desktop::set_repaint_target(window as isize, WM_APP_REPAINT);
    // SAFETY: chuỗi kết thúc bằng NUL.
    let taskbar = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    TASKBAR_CREATED.store(taskbar, Ordering::Relaxed);

    let config = Config::load(&config::config_path());
    let (path, has_picture) = wallpaper_of(&config);
    // Gắn desktop trước để frame đầu tiên hiện ra sớm nhất.
    let desktop = Desktop::attach();
    let hwnd = desktop.as_ref().map_or(0, Desktop::window);
    // Chưa có ảnh nào thì để luồng render ngủ, không báo lỗi.
    let activity = if has_picture {
        Activity::Playing
    } else {
        Activity::Released
    };
    let order = Order {
        hwnd,
        activity,
        path,
        screen: win_desktop::screen_size(),
        scale: config.scale,
        fps: config.fps,
        reload: 0,
        repaint: 0,
        quit: false,
    };
    let renderer = Renderer::spawn(order, window as isize, WM_APP_ERROR)?;

    let mut app = App {
        window,
        config,
        renderer,
        desktop,
        tray: Tray::new(window),
        watcher: Watcher::default(),
        user_paused: false,
        locked: false,
        display_off: false,
        session_registered: false,
        sent: (activity, hwnd),
        started: Instant::now(),
        timer: 0,
        has_picture,
    };

    // SAFETY: cửa sổ còn sống tới khi được hủy ở cuối hàm.
    let (power, hotkey) = unsafe {
        let power = RegisterPowerSettingNotification(window.cast(), &CONSOLE_DISPLAY_STATE, 0);
        let modifiers = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        let hotkey = RegisterHotKey(window, HOTKEY_ID, modifiers, u32::from(b'Q')) != 0;
        (power, hotkey)
    };
    if !hotkey {
        app.tray
            .notify("Ctrl+Alt+Q đang bị chiếm. Hãy thoát bằng menu ở khay hệ thống.");
    }
    app.tick();
    if show_settings {
        app.open_settings();
    }

    // SAFETY: vòng lặp message chuẩn.
    unsafe {
        let mut message: MSG = zeroed();
        'main: while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
            while let Some(event) = EVENTS.with(|queue| queue.borrow_mut().pop_front()) {
                if !app.handle(event) {
                    break 'main;
                }
            }
        }
    }

    // Dọn dẹp theo thứ tự: dừng vẽ, hủy cửa sổ con, rồi trả lại hình nền gốc.
    let App {
        renderer,
        desktop,
        tray,
        session_registered,
        ..
    } = app;
    drop(renderer);
    drop(desktop);
    win_desktop::restore_wallpaper();
    drop(tray);
    // SAFETY: hủy đúng những gì đã đăng ký, trước khi hủy cửa sổ.
    unsafe {
        let settings = FindWindowW(wide(ui::CLASS_NAME).as_ptr(), null());
        if !settings.is_null() {
            PostMessageW(settings, WM_CLOSE, 0, 0);
        }
        if session_registered {
            WTSUnRegisterSessionNotification(window);
        }
        if !power.is_null() {
            UnregisterPowerSettingNotification(power);
        }
        UnregisterHotKey(window, HOTKEY_ID);
        KillTimer(window, TIMER_ID);
        DestroyWindow(window);
    }
    Ok(())
}
