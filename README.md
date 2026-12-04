# livewall 0.2: hình nền động cho Windows 10/11 (Rust + Win32 GDI)

> **Trạng thái kiểm tra:** mã CHƯA được biên dịch với `windows-sys` / `gif` / `png` / `image`
> thật và CHƯA chạy trên Windows. Đã làm: test thật cho phần lõi (ghép frame, cấu hình,
> nhịp phát, chính sách game mode) và soát kiểu toàn bộ bằng crate giả lập.
> Số RAM bên dưới là ước tính, chưa đo.

## Build

**Trên máy Windows** (Rust stable mới, toolchain MSVC, Visual Studio Build Tools):

```powershell
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo test
cargo build --release      # target\release\livewall.exe
```

**Bằng GitHub Actions:** đẩy cả thư mục (gồm `.github/`) lên repo. Workflow `build` chạy trên
`windows-latest`, file `.exe` nằm ở mục Artifacts của lần chạy.

## Cách dùng

1. Nếu đang chạy bản cũ, thoát nó trước (Ctrl+Alt+Q).
2. Chép `livewall.exe` vào thư mục **ghi được**, ví dụ `C:\LiveWall\` (không dùng Program Files).
3. Mở `livewall.exe`: biểu tượng xuất hiện ở khay hệ thống và bảng điều khiển mở ra.
4. Bấm **Chọn file hình nền**, chỉnh tùy chọn, rồi **Lưu & Áp dụng**.

- Menu chuột phải ở khay: Mở bảng điều khiển, Tạm dừng/Tiếp tục, Khởi động cùng Windows, Thoát.
- Nhấp đúp biểu tượng: mở bảng điều khiển. Phím tắt thoát: **Ctrl+Alt+Q**.
- Cấu hình lưu ở `config.ini` cạnh file `.exe`.
- Dòng lệnh: `--minimized`, `--settings`, `--install [ảnh]`, `--uninstall`, hoặc `livewall.exe anh.gif`.
- **Nâng cấp từ bản 0.1 đã `--install`:** mở bảng điều khiển và bấm Lưu một lần để cập nhật
  lệnh khởi động trong Registry.

## Game mode

| Lựa chọn | Hành vi |
|---|---|
| Mặc định | Cửa sổ toàn màn hình / borderless: dừng và giải phóng bộ đệm |
| 5 FPS | Thêm: danh sách trống thì giảm khi đang dùng cửa sổ ứng dụng bất kỳ; có danh sách thì giảm khi game trong đó đang chạy |
| Danh sách | Thêm: tiến trình trong danh sách đang chạy thì dừng, giữ lại một khung hình |

- Khoá máy hoặc tắt màn hình: luôn dừng.
- Danh sách quét mỗi 2 giây. `javaw.exe` khớp với **mọi** ứng dụng Java, không riêng Minecraft.
- Windows không có cách chắc chắn để biết một cửa sổ thường có phải game hay không, nên chế độ
  5 FPS dựa vào danh sách hoặc cửa sổ đang active.
- Ở 5 FPS ảnh động chạy chậm lại (chủ ý, để giảm cả công giải mã).
- Tiến trình chạy ở mức ưu tiên `BELOW_NORMAL`. Không dùng `IDLE` để menu khay vẫn phản hồi.

## Tài nguyên

- Luồng render ngủ trên event + timer; khi dừng hoặc ảnh tĩnh thì không thức dậy.
  Luồng chính vẫn thức mỗi 0,5 giây để kiểm tra fullscreen.
- Giới hạn FPS giữ đúng tốc độ gốc, chỉ bớt số lần vẽ. Chỉ vẽ lại vùng thay đổi.
- Bộ đệm ảnh ước tính:

| Loại | 1920x1080 | 1280x720 |
|---|---|---|
| GIF động | khoảng 10 MiB | khoảng 4,4 MiB |
| APNG động | khoảng 16 MiB | khoảng 7 MiB |
| Ảnh tĩnh | khoảng 8 MiB | khoảng 3,5 MiB |

- Cửa sổ cài đặt chạy ở tiến trình riêng, đóng là trả lại toàn bộ RAM của giao diện.
- Sau khi bị dừng vì fullscreen, ảnh động phát lại từ đầu.
- Fullscreen trên **bất kỳ** màn hình nào cũng làm hình nền (ở màn hình chính) tạm dừng.

## Cấu trúc

| File | Nội dung |
|---|---|
| `src/main.rs` | Tham số dòng lệnh |
| `src/app.rs` | Tiến trình chính: trạng thái, khay, khoá máy, tắt màn hình |
| `src/render.rs` | Luồng render, vẽ GDI |
| `src/animator.rs` | Giải mã GIF / APNG / ảnh tĩnh |
| `src/compose.rs` | Ghép frame trên canvas (có test) |
| `src/logic.rs` | Chính sách, co giãn, nhịp FPS (có test) |
| `src/config.rs` | `config.ini` (có test) |
| `src/win_desktop.rs` | Gắn vào WorkerW / Progman |
| `src/gamemode.rs` | Fullscreen, quét tiến trình, độ ưu tiên |
| `src/tray.rs`, `src/ui.rs` | Khay hệ thống, bảng điều khiển |
| `src/startup.rs` | Registry Run, single instance |

## Checklist thử trên máy thật

1. Hình nằm sau icon; icon vẫn bấm được (thử cả Windows 11 24H2 trở lên nếu có).
2. Đổi ảnh GIF, APNG, JPG và cả 4 kiểu co giãn.
3. Mở video/game fullscreen, rồi Alt-Tab ra.
4. Khoá máy (Win+L) rồi mở lại.
5. Restart `explorer.exe`: hình và biểu tượng khay tự trở lại.
6. Thoát: hình nền gốc hiện lại. Nếu dùng Slideshow/Spotlight, kiểm tra thiết lập có bị đổi không.
7. Bật khởi động cùng Windows rồi khởi động lại máy.
8. Đo RAM/CPU trong Task Manager > Details.
