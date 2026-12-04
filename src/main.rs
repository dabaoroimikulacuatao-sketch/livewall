// Ẩn console ở bản release; bản debug vẫn giữ console để xem log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod animator;
mod startup;
mod win_desktop;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use animator::{Frame, Message, MIN_FRAME_TIME};
use win_desktop::{message_box, Desktop, Waiter};

/// Chu kỳ kiểm tra fullscreen khi đang phát ảnh động.
const ANIMATED_CHECK: Duration = Duration::from_millis(500);
/// Ảnh tĩnh chỉ cần thức dậy để phát hiện Explorer khởi động lại.
const STATIC_CHECK: Duration = Duration::from_millis(2000);
const RETRY_INTERVAL: Duration = Duration::from_millis(200);
const BOOT_TIMEOUT: Duration = Duration::from_secs(15);

fn main() {
    if let Err(error) = run() {
        message_box(&error, true);
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();

    match args.first().and_then(|a| a.to_str()) {
        Some("--install") => {
            let image = resolve_image(args.get(1))?;
            startup::install(&image)?;
            message_box(
                &format!(
                    "Đã cài khởi động cùng Windows.\nẢnh nền: {}",
                    image.display()
                ),
                false,
            );
            return Ok(());
        }
        Some("--uninstall") => {
            startup::uninstall()?;
            message_box(
                "Đã gỡ khỏi danh sách khởi động.\nNếu app đang chạy, nhấn Ctrl+Alt+Q để thoát.",
                false,
            );
            return Ok(());
        }
        Some(flag) if flag.starts_with("--") => {
            return Err(format!("Tham số không hợp lệ: {flag}"));
        }
        _ => {}
    }

    // Giữ `_instance` sống đến hết hàm. Bản thứ hai thoát im lặng.
    let Some(_instance) = startup::SingleInstance::acquire() else {
        return Ok(());
    };

    let image = resolve_image(args.first())?;

    // Giải mã chạy song song với việc chờ Explorer sẵn sàng.
    let frames =
        animator::spawn(image).map_err(|e| format!("Không tạo được luồng giải mã: {e}"))?;
    let first = frames
        .recv()
        .map_err(|_| "Luồng giải mã dừng bất thường".to_string())??;

    let desktop = Desktop::attach_with_retry(RETRY_INTERVAL, BOOT_TIMEOUT)
        .ok_or("Không tìm được lớp desktop (Progman/WorkerW).")?;

    play(desktop, first, frames);
    Ok(())
}

/// Đường dẫn tuyệt đối tới ảnh: lấy từ tham số, nếu không có thì `wallpaper.gif` cạnh .exe.
fn resolve_image(arg: Option<&OsString>) -> Result<PathBuf, String> {
    let path = match arg {
        // `absolute` không thêm tiền tố \\?\ như `canonicalize`.
        Some(arg) => std::path::absolute(arg).map_err(|e| format!("Đường dẫn lỗi: {e}"))?,
        None => std::env::current_exe()
            .map_err(|e| format!("Không xác định được vị trí .exe: {e}"))?
            .with_file_name("wallpaper.gif"),
    };
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("Không tìm thấy file ảnh: {}", path.display()))
    }
}

/// Vòng lặp chính: bơm message, kiểm tra trạng thái, đổi frame, rồi ngủ.
fn play(desktop: Desktop, first: Arc<Frame>, frames: Receiver<Message>) {
    let hotkey = win_desktop::HotKey::register();
    if hotkey.is_none() {
        // Chạy trên luồng riêng để không chặn hình nền.
        std::thread::spawn(|| {
            message_box(
                "Ctrl+Alt+Q đang bị ứng dụng khác chiếm. Thoát bằng Task Manager.",
                true,
            )
        });
    }

    let waiter = Waiter::new();
    let mut current = first;
    desktop.present(&current);

    let mut desktop = Some(desktop);
    let mut animating = true;
    let mut paused = false;
    let mut next_frame = Instant::now() + current.delay;
    let mut next_check = Instant::now();

    while win_desktop::pump_messages() {
        let now = Instant::now();

        if now >= next_check {
            next_check = now
                + if animating {
                    ANIMATED_CHECK
                } else {
                    STATIC_CHECK
                };

            if desktop.as_ref().is_some_and(|d| !d.is_alive()) {
                desktop = None; // Explorer vừa khởi động lại
            }
            match desktop.as_mut() {
                Some(d) => d.refresh(),
                None => {
                    desktop = Desktop::attach();
                    if let Some(d) = &desktop {
                        d.present(&current);
                    }
                }
            }

            let was_paused = paused;
            paused = animating && win_desktop::fullscreen_app_active();
            if was_paused && !paused {
                next_frame = now;
            }
        }

        let playing = animating && !paused && desktop.is_some();

        if playing && now >= next_frame {
            match frames.try_recv() {
                Ok(Ok(frame)) => {
                    current = frame;
                    if let Some(d) = &desktop {
                        d.present(&current);
                    }
                    // Giữ nhịp theo mốc tuyệt đối, nhưng không bao giờ vượt 60 FPS.
                    next_frame = (next_frame + current.delay).max(Instant::now() + MIN_FRAME_TIME);
                }
                // Giải mã chưa kịp: thử lại sau vài ms.
                Err(TryRecvError::Empty) => next_frame = now + Duration::from_millis(4),
                // Ảnh tĩnh hoặc file hỏng giữa chừng: giữ frame cuối.
                Ok(Err(error)) => {
                    eprintln!("{error}");
                    animating = false;
                }
                Err(TryRecvError::Disconnected) => animating = false,
            }
        }

        let playing = animating && !paused && desktop.is_some();
        let wake = if playing {
            next_frame.min(next_check)
        } else {
            next_check
        };
        waiter.wait(wake.saturating_duration_since(Instant::now()));
    }

    drop(hotkey);
    drop(desktop); // hủy cửa sổ con trước...
    win_desktop::restore_wallpaper(); // ...rồi mới yêu cầu Windows vẽ lại hình nền gốc
}
