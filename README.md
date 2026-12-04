# livewall: hình nền động cho Windows 10/11 (Rust + Win32 GDI)

> **Trạng thái kiểm tra:** mã này CHƯA được biên dịch với `windows-sys` / `image` thật và
> CHƯA chạy trên Windows (môi trường viết mã là Linux, không có hai crate đó).
> Đã làm: soát kiểu bằng crate giả lập theo chữ ký API, và chạy thử logic luồng giải mã.
> Các con số RAM bên dưới là ước tính, chưa đo.

## Build

Cần Rust bản stable mới (`rustup update`), toolchain **MSVC** và Visual Studio Build Tools
(mục "Desktop development with C++"). Toolchain GNU không nhúng được manifest.

```powershell
cargo build --release
# Kết quả: target\release\livewall.exe
```

Muốn .exe chạy được trên máy không có VC++ Runtime (file to hơn một chút):

```powershell
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release
```

## Dùng

Chép `livewall.exe` vào thư mục cố định, ví dụ `C:\LiveWall\`.

```powershell
.\livewall.exe                              # dùng wallpaper.gif cạnh file .exe
.\livewall.exe "D:\Anh\mua.gif"             # chỉ định ảnh (GIF / APNG / PNG)
.\livewall.exe --install                    # khởi động cùng Windows, ảnh wallpaper.gif
.\livewall.exe --install "D:\Anh\mua.gif"   # khởi động cùng Windows, ảnh chỉ định
.\livewall.exe --uninstall                  # gỡ khỏi khởi động
```

- Thoát: **Ctrl + Alt + Q**.
- `--install` chỉ ghi Registry, không tự chạy app. Kết quả được báo bằng hộp thoại.
- Đổi ảnh: thoát app, chạy lại với ảnh mới (và `--install` lại).
- Di chuyển file .exe hoặc ảnh thì phải `--install` lại.
- Nếu đã từng tắt app trong Task Manager > Startup apps, hãy bật lại ở đó.

## Cấu trúc

| File | Nội dung |
|---|---|
| `src/main.rs` | Tham số dòng lệnh, vòng lặp phát ảnh, auto-pause, thoát |
| `src/win_desktop.rs` | Gắn vào desktop, vẽ GDI, hotkey, fullscreen, khôi phục hình nền |
| `src/animator.rs` | Giải mã trên luồng nền, đổi sang BGRA, cache ảnh nhỏ |
| `src/startup.rs` | Registry Run, single instance |
| `build.rs`, `app.manifest` | Nhúng manifest (Windows 8+ và DPI) |

## Khác với đề bài, và lý do

1. **Windows 11 24H2 trở lên** không còn dùng được cách `SetParent` vào `WorkerW` như cũ.
   App nhận biết qua cờ `WS_EX_NOREDIRECTIONBITMAP` của `Progman`, rồi gắn một cửa sổ
   layered làm con của `Progman`, ngay dưới lớp icon. Windows cũ hơn vẫn đi đường `WorkerW`.
2. **Thêm feature** `Win32_System_Threading` và `Win32_Security`: cần cho `CreateMutexW`.
3. **Không giải mã sẵn mọi frame.** Một frame 1920x1080 BGRA là khoảng 7,9 MiB, 100 frame là
   gần 800 MiB. App chỉ giải mã trước 1 frame; ảnh động có tổng dung lượng giải nén
   không quá 12 MiB mới được cache.
4. **Chờ desktop tối đa 15 giây** (thử lại mỗi 200 ms).

## RAM, CPU, tốc độ khởi động

Bộ đệm ảnh khi phát GIF dạng streaming (khoảng 3 frame, đỉnh ngắn khoảng 4), chưa tính
phần nền của tiến trình:

| Kích thước GIF | Bộ đệm ảnh (ước tính) |
|---|---|
| 1920x1080 | 24–32 MiB (dễ vượt mục tiêu 30 MB) |
| 1280x720 | 11–14 MiB |
| 960x540 | 6–8 MiB |

- **Nên dùng GIF tối đa 1280x720**; app tự phóng lấp đầy màn hình (giữ tỉ lệ, cắt phần thừa).
  APNG có thể tốn hơn GIF.
- CPU gần 0 khi: ảnh tĩnh, hoặc đang có ứng dụng fullscreen. Khi đang phát ảnh động thì CPU
  **không** bằng 0 (giải mã + co giãn GDI), tăng theo độ phân giải và FPS.
- Mục tiêu khởi động dưới 50 ms chưa được đo. Ngoài ra Microsoft không đảm bảo thời điểm
  chạy các mục trong khoá `Run`, Windows có thể trì hoãn vài giây sau khi đăng nhập.
- Dung lượng .exe dưới 1 MB cũng cần kiểm tra sau khi build.

## Checklist thử trên máy thật

1. `cargo run -- D:\Anh\mua.gif` (bản debug có console, in ra kiểu desktop phát hiện được).
2. Hình nằm sau icon, icon vẫn bấm được.
3. Mở video/game fullscreen: CPU của app về gần 0; thoát fullscreen thì phát tiếp.
4. Restart `explorer.exe` trong Task Manager: hình tự gắn lại.
5. Ctrl+Alt+Q: hình nền gốc hiện lại. **Nếu đang dùng Slideshow hoặc Spotlight**, hãy kiểm
   tra thiết lập hình nền có bị đổi thành ảnh tĩnh không.
6. `--install`, khởi động lại máy.
7. Mở Task Manager > Details để đo RAM và CPU thực tế.
