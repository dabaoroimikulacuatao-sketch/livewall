//! Khởi động cùng Windows (HKCU\...\Run) và đơn thực thi (named mutex).

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
};
use windows_sys::Win32::System::Threading::CreateMutexW;

use crate::win_desktop::wide;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "RustLiveWallpaper";
const MUTEX_NAME: &str = r"Local\RustLiveWallpaper.SingleInstance";
/// Giới hạn của Windows cho một lệnh trong khoá Run.
const MAX_COMMAND: usize = 260;

pub fn install(image: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Không lấy được đường dẫn .exe: {e}"))?;

    // "C:\...\livewall.exe" "C:\...\anh.gif"
    let mut command = OsString::from("\"");
    command.push(&exe);
    command.push("\" \"");
    command.push(image);
    command.push("\"");

    let data: Vec<u16> = command.encode_wide().chain(Some(0)).collect();
    if data.len() - 1 > MAX_COMMAND {
        return Err(format!(
            "Lệnh khởi động dài hơn {MAX_COMMAND} ký tự. Hãy chuyển file vào thư mục ngắn hơn."
        ));
    }

    let (key, name) = (wide(RUN_KEY), wide(VALUE_NAME));
    // SAFETY: các chuỗi kết thúc bằng NUL và sống suốt lời gọi; cbData tính bằng byte.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("Ghi Registry thất bại (mã {status})"))
    }
}

pub fn uninstall() -> Result<(), String> {
    let (key, name) = (wide(RUN_KEY), wide(VALUE_NAME));
    // SAFETY: chuỗi kết thúc bằng NUL.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(format!("Xoá Registry thất bại (mã {code})")),
    }
}

pub struct SingleInstance(HANDLE);

impl SingleInstance {
    /// `None` nếu đã có một tiến trình khác đang giữ mutex.
    pub fn acquire() -> Option<Self> {
        let name = wide(MUTEX_NAME);
        // SAFETY: tên kết thúc bằng NUL; GetLastError gọi ngay sau CreateMutexW.
        unsafe {
            let handle = CreateMutexW(null(), 0, name.as_ptr());
            if handle.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return None;
            }
            Some(Self(handle))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: handle hợp lệ do `acquire` tạo.
        unsafe { CloseHandle(self.0) };
    }
}
