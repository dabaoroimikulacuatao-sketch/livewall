// Ẩn console ở bản release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod animator;
mod app;
mod compose;
mod config;
mod gamemode;
mod logic;
mod render;
mod startup;
mod tray;
mod ui;
mod win_desktop;

use std::ffi::OsString;
use std::ptr::null_mut;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
};

use config::Config;

/// Chuỗi UTF-16 kết thúc bằng NUL cho các hàm Win32 "W".
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Chép chuỗi vào mảng cố định, cắt bớt nếu dài.
pub fn copy_wide(target: &mut [u16], text: &str) {
    let mut units = text.encode_utf16().take(target.len().saturating_sub(1));
    for slot in target.iter_mut() {
        *slot = units.next().unwrap_or(0);
    }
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

fn main() {
    if let Err(error) = run() {
        message_box(&error, true);
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();

    match args.first().and_then(|a| a.to_str()) {
        // Cửa sổ cài đặt chạy ở tiến trình riêng: đóng là trả lại toàn bộ RAM.
        Some("--settings") => ui::run(),
        Some("--minimized") => app::run(false),
        Some("--install") => {
            if let Some(image) = args.get(1) {
                set_wallpaper(image)?;
            }
            startup::set_autostart(true)?;
            message_box("Đã bật khởi động cùng Windows.", false);
            Ok(())
        }
        Some("--uninstall") => {
            startup::set_autostart(false)?;
            message_box("Đã tắt khởi động cùng Windows.", false);
            Ok(())
        }
        Some(flag) if flag.starts_with("--") => Err(format!("Tham số không hợp lệ: {flag}")),
        _ => match args.first() {
            // livewall.exe "anh.gif" (kể cả lệnh Run do bản cũ ghi).
            Some(image) => {
                set_wallpaper(image)?;
                app::run(false)
            }
            None => app::run(true),
        },
    }
}

fn set_wallpaper(argument: &OsString) -> Result<(), String> {
    let path = std::path::absolute(argument).map_err(|e| format!("Đường dẫn lỗi: {e}"))?;
    if !path.is_file() {
        return Err(format!("Không tìm thấy file ảnh: {}", path.display()));
    }
    let file = config::config_path();
    let mut config = Config::load(&file);
    config.wallpaper = Some(path);
    config
        .save(&file)
        .map_err(|e| format!("Không ghi được config.ini: {e}"))
}
