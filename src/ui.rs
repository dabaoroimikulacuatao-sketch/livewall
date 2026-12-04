//! Cửa sổ cài đặt bằng điều khiển Win32 thuần. Chạy ở tiến trình `--settings` riêng,
//! nên khi đóng cửa sổ toàn bộ bộ nhớ giao diện (và hộp thoại chọn file) được trả lại.

use std::cell::Cell;
use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, HFONT};
use windows_sys::Win32::System::Com::CoInitializeEx;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::{CONTROL_CLASS, WM_APP_RELOAD};
use crate::config::{self, parse_watchlist, Config, GameMode, ScaleMode, DEFAULT_FPS, FPS_CHOICES};
use crate::startup::{self, SingleInstance};
use crate::wide;

pub const CLASS_NAME: &str = "LiveWallSettings";

// Kiểu và message của các điều khiển chuẩn (giá trị cố định của Windows).
const BS_DEFPUSHBUTTON: u32 = 0x1;
const BS_AUTOCHECKBOX: u32 = 0x3;
const BS_GROUPBOX: u32 = 0x7;
const BS_AUTORADIOBUTTON: u32 = 0x9;
const CBS_DROPDOWNLIST: u32 = 0x3;
const ES_AUTOHSCROLL: u32 = 0x80;
const SS_NOPREFIX: u32 = 0x80;
const SS_PATHELLIPSIS: u32 = 0x8000;
const CB_ADDSTRING: u32 = 0x143;
const CB_GETCURSEL: u32 = 0x147;
const CB_SETCURSEL: u32 = 0x14E;
const BM_GETCHECK: u32 = 0xF0;
const BM_SETCHECK: u32 = 0xF1;

// 1 và 2 là IDOK / IDCANCEL: phím Enter và Esc tự hoạt động.
const ID_SAVE: usize = 1;
const ID_CLOSE: usize = 2;
const ID_BROWSE: usize = 101;
const ID_OTHER: usize = 100;

const CLIENT: (i32, i32) = (440, 468);

thread_local! {
    static CLICKED: Cell<usize> = const { Cell::new(0) };
}

unsafe extern "system" fn settings_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COMMAND => {
            // Nửa cao = mã thông báo; 0 = nút được bấm.
            if (wparam >> 16) & 0xFFFF == 0 {
                CLICKED.with(|c| c.set(wparam & 0xFFFF));
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(window);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

struct Builder {
    parent: HWND,
    instance: HINSTANCE,
    font: HFONT,
    dpi: i32,
}

impl Builder {
    /// `area` = (x, y, rộng, cao) ở 96 DPI.
    unsafe fn add(
        &self,
        class: &str,
        label: &str,
        style: u32,
        id: usize,
        area: (i32, i32, i32, i32),
    ) -> HWND {
        let scale = |v: i32| v * self.dpi / 96;
        let control = CreateWindowExW(
            if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 },
            wide(class).as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            scale(area.0),
            scale(area.1),
            scale(area.2),
            scale(area.3),
            self.parent,
            id as HMENU,
            self.instance,
            null(),
        );
        SendMessageW(control, WM_SETFONT, self.font as usize, 1);
        control
    }
}

unsafe fn fill_combo(combo: HWND, items: &[String], selected: usize) {
    for item in items {
        SendMessageW(combo, CB_ADDSTRING, 0, wide(item).as_ptr() as isize);
    }
    SendMessageW(combo, CB_SETCURSEL, selected, 0);
}

unsafe fn set_checked(button: HWND, checked: bool) {
    SendMessageW(button, BM_SETCHECK, usize::from(checked), 0);
}

unsafe fn is_checked(button: HWND) -> bool {
    SendMessageW(button, BM_GETCHECK, 0, 0) == 1
}

unsafe fn selected(combo: HWND) -> usize {
    // CB_ERR (-1) thành số rất lớn, `get` sẽ trả None.
    SendMessageW(combo, CB_GETCURSEL, 0, 0) as usize
}

unsafe fn window_text(window: HWND) -> String {
    let mut buffer = vec![0u16; GetWindowTextLengthW(window).max(0) as usize + 1];
    let length = GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buffer[..length])
}

unsafe fn pick_file(owner: HWND) -> Option<PathBuf> {
    let filter: Vec<u16> =
        "Ảnh (gif, png, apng, jpg, bmp)\0*.gif;*.png;*.apng;*.jpg;*.jpeg;*.bmp\0Tất cả file\0*.*\0\0"
            .encode_utf16()
            .collect();
    let title = wide("Chọn file hình nền");
    let mut buffer = vec![0u16; 4096];
    let mut dialog: OPENFILENAMEW = zeroed();
    dialog.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = owner;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = buffer.as_mut_ptr();
    dialog.nMaxFile = buffer.len() as u32;
    dialog.lpstrTitle = title.as_ptr();
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut dialog) == 0 {
        return None;
    }
    let length = buffer.iter().position(|&c| c == 0)?;
    Some(PathBuf::from(OsString::from_wide(&buffer[..length])))
}

struct Form {
    window: HWND,
    path_label: HWND,
    fps: HWND,
    scale: HWND,
    autostart: HWND,
    modes: [HWND; 3],
    watchlist: HWND,
    status: HWND,
    wallpaper: Option<PathBuf>,
}

impl Form {
    unsafe fn build(b: &Builder, config: Config) -> Form {
        let tab = WS_TABSTOP;
        b.add(
            "BUTTON",
            "Hình nền",
            BS_GROUPBOX,
            ID_OTHER,
            (12, 8, 416, 86),
        );
        let shown = config
            .wallpaper_path(&config::exe_dir())
            .display()
            .to_string();
        let path_label = b.add(
            "STATIC",
            &shown,
            SS_PATHELLIPSIS | SS_NOPREFIX,
            ID_OTHER,
            (24, 30, 392, 18),
        );
        b.add(
            "BUTTON",
            "Chọn file hình nền...",
            tab,
            ID_BROWSE,
            (24, 56, 180, 28),
        );

        b.add("STATIC", "Giới hạn FPS:", 0, ID_OTHER, (24, 108, 140, 20));
        let fps = b.add(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST | tab | WS_VSCROLL,
            ID_OTHER,
            (180, 104, 120, 160),
        );
        let items: Vec<String> = FPS_CHOICES.iter().map(|f| format!("{f} FPS")).collect();
        fill_combo(
            fps,
            &items,
            FPS_CHOICES
                .iter()
                .position(|&f| f == config.fps)
                .unwrap_or(2),
        );

        b.add("STATIC", "Kiểu co giãn:", 0, ID_OTHER, (24, 140, 140, 20));
        let scale = b.add(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST | tab | WS_VSCROLL,
            ID_OTHER,
            (180, 136, 236, 160),
        );
        let items = [
            "Lấp đầy (Fill)",
            "Vừa khung (Fit)",
            "Kéo giãn (Stretch)",
            "Giữa (Center)",
        ]
        .map(String::from);
        fill_combo(
            scale,
            &items,
            ScaleMode::ALL
                .iter()
                .position(|&m| m == config.scale)
                .unwrap_or(0),
        );

        let autostart = b.add(
            "BUTTON",
            "Tự động khởi động cùng Windows",
            BS_AUTOCHECKBOX | tab,
            ID_OTHER,
            (24, 170, 392, 22),
        );
        set_checked(autostart, startup::autostart_enabled());

        b.add(
            "BUTTON",
            "Cài đặt tối ưu khi chơi game",
            BS_GROUPBOX,
            ID_OTHER,
            (12, 200, 416, 214),
        );
        let labels = [
            "Tạm dừng khi có cửa sổ toàn màn hình (mặc định)",
            "Thêm: giảm còn 5 FPS khi chơi ở chế độ cửa sổ",
            "Thêm: tạm dừng khi game trong danh sách đang chạy",
        ];
        let modes: [HWND; 3] = std::array::from_fn(|i| {
            // WS_GROUP ở nút đầu tạo thành một nhóm radio.
            let group = if i == 0 { WS_GROUP | WS_TABSTOP } else { 0 };
            let area = (24, 222 + 24 * i as i32, 396, 22);
            let radio = b.add(
                "BUTTON",
                labels[i],
                BS_AUTORADIOBUTTON | group,
                ID_OTHER,
                area,
            );
            set_checked(radio, GameMode::ALL[i] == config.game_mode);
            radio
        });
        b.add(
            "STATIC",
            "Tên file .exe của game, cách nhau bằng dấu phẩy:",
            WS_GROUP,
            ID_OTHER,
            (24, 300, 392, 18),
        );
        let list = config.watchlist.join(", ");
        let watchlist = b.add(
            "EDIT",
            &list,
            ES_AUTOHSCROLL | tab,
            ID_OTHER,
            (24, 320, 392, 24),
        );
        b.add(
            "STATIC",
            "Toàn màn hình luôn tạm dừng. Chế độ 5 FPS: nếu để trống danh sách thì giảm FPS khi đang dùng bất kỳ cửa sổ ứng dụng nào.",
            0,
            ID_OTHER,
            (24, 354, 392, 52),
        );

        let status = b.add("STATIC", "", 0, ID_OTHER, (16, 430, 190, 20));
        b.add(
            "BUTTON",
            "Lưu && Áp dụng",
            BS_DEFPUSHBUTTON | tab,
            ID_SAVE,
            (212, 424, 120, 30),
        );
        b.add("BUTTON", "Đóng", tab, ID_CLOSE, (340, 424, 88, 30));

        Form {
            window: b.parent,
            path_label,
            fps,
            scale,
            autostart,
            modes,
            watchlist,
            status,
            wallpaper: config.wallpaper,
        }
    }

    unsafe fn browse(&mut self) {
        if let Some(path) = pick_file(self.window) {
            SetWindowTextW(self.path_label, wide(&path.display().to_string()).as_ptr());
            SetWindowTextW(self.status, wide("Chưa lưu").as_ptr());
            self.wallpaper = Some(path);
        }
    }

    unsafe fn save(&self) -> Result<(), String> {
        let mode = self.modes.iter().position(|&radio| is_checked(radio));
        let config = Config {
            wallpaper: self.wallpaper.clone(),
            fps: FPS_CHOICES
                .get(selected(self.fps))
                .copied()
                .unwrap_or(DEFAULT_FPS),
            scale: ScaleMode::ALL
                .get(selected(self.scale))
                .copied()
                .unwrap_or_default(),
            game_mode: mode.map(|i| GameMode::ALL[i]).unwrap_or_default(),
            watchlist: parse_watchlist(&window_text(self.watchlist)),
        };
        config
            .save(&config::config_path())
            .map_err(|e| format!("Không ghi được config.ini: {e}"))?;
        SetWindowTextW(self.watchlist, wide(&config.watchlist.join(", ")).as_ptr());
        startup::set_autostart(is_checked(self.autostart))?;
        apply()
    }
}

/// Báo tiến trình chính nạp lại cấu hình; nếu nó chưa chạy thì khởi động.
unsafe fn apply() -> Result<(), String> {
    let main = FindWindowW(wide(CONTROL_CLASS).as_ptr(), null());
    if !main.is_null() {
        PostMessageW(main, WM_APP_RELOAD, 0, 0);
        return Ok(());
    }
    std::env::current_exe()
        .and_then(|exe| std::process::Command::new(exe).arg("--minimized").spawn())
        .map(|_| ())
        .map_err(|e| format!("Không khởi động được hình nền: {e}"))
}

pub fn run() -> Result<(), String> {
    let Some(_instance) = SingleInstance::acquire(startup::SETTINGS_MUTEX) else {
        return Ok(()); // đã có một cửa sổ cài đặt
    };
    // SAFETY: mọi handle được tạo và dùng trên luồng này; chuỗi kết thúc bằng NUL.
    unsafe {
        CoInitializeEx(null(), 2); // 2 = apartment threaded, cho hộp thoại chọn file
        let instance = GetModuleHandleW(null());
        let class_name = wide(CLASS_NAME);
        let mut class: WNDCLASSEXW = zeroed();
        class.cbSize = size_of::<WNDCLASSEXW>() as u32;
        class.lpfnWndProc = Some(settings_proc);
        class.hInstance = instance;
        class.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        class.hbrBackground = 16 as _; // COLOR_BTNFACE + 1
        class.lpszClassName = class_name.as_ptr();
        RegisterClassExW(&class);

        let dpi = GetDpiForSystem();
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let scale = |v: i32| v * dpi as i32 / 96;
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: scale(CLIENT.0),
            bottom: scale(CLIENT.1),
        };
        AdjustWindowRectExForDpi(&mut frame, style, 0, WS_EX_CONTROLPARENT, dpi);
        let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class_name.as_ptr(),
            wide("Live Wallpaper - Cài đặt").as_ptr(),
            style,
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return Err("Không tạo được cửa sổ cài đặt".into());
        }

        // 9pt Segoe UI; 400 = thường, 1 = bộ ký tự mặc định, 5 = ClearType.
        let font = CreateFontW(
            -(9 * dpi as i32 / 72),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide("Segoe UI").as_ptr(),
        );
        let builder = Builder {
            parent: window,
            instance,
            font,
            dpi: dpi as i32,
        };
        let mut form = Form::build(&builder, Config::load(&config::config_path()));

        ShowWindow(window, SW_SHOWNORMAL);
        SetForegroundWindow(window);

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(window, &mut message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            match CLICKED.with(Cell::take) {
                ID_BROWSE => form.browse(),
                ID_SAVE => match form.save() {
                    Ok(()) => {
                        SetWindowTextW(form.status, wide("Đã lưu và áp dụng.").as_ptr());
                    }
                    Err(error) => crate::message_box(&error, true),
                },
                ID_CLOSE => {
                    DestroyWindow(window);
                }
                _ => {}
            }
        }
        DeleteObject(font);
    }
    Ok(())
}
