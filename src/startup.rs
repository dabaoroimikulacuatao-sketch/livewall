//! Khởi động cùng Windows (HKCU\...\Run) và đơn thực thi (named mutex).

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::CreateMutexW;

use crate::wide;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "RustLiveWallpaper";
/// Giới hạn của Windows cho một lệnh trong khoá Run.
const MAX_COMMAND: usize = 260;

pub const MAIN_MUTEX: &str = r"Local\RustLiveWallpaper.SingleInstance";
pub const SETTINGS_MUTEX: &str = r"Local\RustLiveWallpaper.Settings";

pub fn autostart_enabled() -> bool {
    let (key, name) = (wide(RUN_KEY), wide(VALUE_NAME));
    // SAFETY: chỉ kiểm tra sự tồn tại nên các con trỏ nhận dữ liệu đều null.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    status == ERROR_SUCCESS
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let (key, name) = (wide(RUN_KEY), wide(VALUE_NAME));
    if !enabled {
        // SAFETY: chuỗi kết thúc bằng NUL.
        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
        return match status {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            code => Err(format!("Xoá Registry thất bại (mã {code})")),
        };
    }

    let exe = std::env::current_exe().map_err(|e| format!("Không lấy được đường dẫn .exe: {e}"))?;
    let mut command = OsString::from("\"");
    command.push(&exe);
    command.push("\" --minimized");

    let data: Vec<u16> = command.encode_wide().chain(Some(0)).collect();
    if data.len() - 1 > MAX_COMMAND {
        return Err("Đường dẫn quá dài. Hãy chuyển livewall.exe vào thư mục ngắn hơn.".into());
    }
    // SAFETY: các chuỗi kết thúc bằng NUL; cbData tính bằng byte.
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

pub struct SingleInstance(HANDLE);

impl SingleInstance {
    /// `None` nếu đã có tiến trình khác giữ mutex.
    pub fn acquire(name: &str) -> Option<Self> {
        let name = wide(name);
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
        // SAFETY: handle do `acquire` tạo.
        unsafe { CloseHandle(self.0) };
    }
}
