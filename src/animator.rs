//! Giải mã GIF / APNG / PNG trên luồng nền, trả từng frame BGRA qua channel.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::{AnimationDecoder, DynamicImage, ImageResult};

/// 60 FPS.
pub const MIN_FRAME_TIME: Duration = Duration::from_micros(16_667);

/// Ảnh động nhỏ (tổng frame đã giải nén <= mức này) được giữ trong RAM để
/// khỏi phải giải mã lại mỗi vòng lặp.
const CACHE_BUDGET: usize = 12 * 1024 * 1024;

pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// BGRA, dòng trên cùng trước (top-down).
    pub bgra: Vec<u8>,
    pub delay: Duration,
}

pub type Message = Result<Arc<Frame>, String>;

type Frames = Box<dyn Iterator<Item = ImageResult<image::Frame>>>;

pub fn spawn(path: PathBuf) -> std::io::Result<Receiver<Message>> {
    // Dung lượng 0: luồng giải mã chỉ làm trước đúng 1 frame rồi ngủ.
    // Khi giao diện tạm dừng, việc giải mã cũng tự dừng theo.
    let (tx, rx) = sync_channel(0);
    std::thread::Builder::new()
        .name("decoder".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            if let Err(error) = decode_loop(&path, &tx) {
                let _ = tx.send(Err(error));
            }
        })?;
    Ok(rx)
}

fn decode_loop(path: &Path, tx: &SyncSender<Message>) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("Lỗi đọc {}: {e}", path.display());

    let mut cache: Option<Vec<Arc<Frame>>> = Some(Vec::new());
    let mut cached_bytes = 0usize;

    loop {
        let mut count = 0usize;

        for item in open_frames(path).map_err(|e| fail(&e))? {
            let frame = match item {
                Ok(frame) => Arc::new(convert(frame)),
                // File bị cắt cụt: lặp lại phần đã đọc được.
                Err(_) if count > 0 => break,
                Err(e) => return Err(fail(&e)),
            };
            count += 1;

            if let Some(frames) = cache.as_mut() {
                cached_bytes += frame.bgra.len();
                if cached_bytes <= CACHE_BUDGET {
                    frames.push(Arc::clone(&frame));
                } else {
                    cache = None; // quá lớn: chuyển hẳn sang streaming
                }
            }

            if tx.send(Ok(frame)).is_err() {
                return Ok(()); // chương trình đang thoát
            }
        }

        match count {
            0 => return Err(fail(&"không có frame nào")),
            1 => return Ok(()), // ảnh tĩnh: kết thúc luồng, CPU = 0
            _ => {}
        }

        if let Some(frames) = &cache {
            loop {
                for frame in frames {
                    if tx.send(Ok(Arc::clone(frame))).is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

/// Mở file theo nội dung (magic bytes), không phụ thuộc phần mở rộng.
fn open_frames(path: &Path) -> Result<Frames, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();

    let mut file = File::open(path).map_err(|e| text(&e))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|e| text(&e))?;
    file.seek(SeekFrom::Start(0)).map_err(|e| text(&e))?;
    let reader = BufReader::new(file);

    match &magic {
        b"GIF8" => {
            let decoder = GifDecoder::new(reader).map_err(|e| text(&e))?;
            Ok(Box::new(decoder.into_frames()))
        }
        b"\x89PNG" => {
            let decoder = PngDecoder::new(reader).map_err(|e| text(&e))?;
            if decoder.is_apng().map_err(|e| text(&e))? {
                let apng = decoder.apng().map_err(|e| text(&e))?;
                Ok(Box::new(apng.into_frames()))
            } else {
                let still = DynamicImage::from_decoder(decoder).map_err(|e| text(&e))?;
                let frame = image::Frame::new(still.into_rgba8());
                Ok(Box::new(std::iter::once(Ok(frame))))
            }
        }
        _ => Err("chỉ hỗ trợ GIF, PNG và APNG".into()),
    }
}

/// RGBA -> BGRA ngay trên bộ đệm sẵn có (không cấp phát thêm).
fn convert(frame: image::Frame) -> Frame {
    let (numer, denom) = frame.delay().numer_denom_ms();
    let delay = frame_delay(numer, denom);

    let buffer = frame.into_buffer();
    let (width, height) = buffer.dimensions();
    let mut bgra = buffer.into_raw();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    Frame {
        width,
        height,
        bgra,
        delay,
    }
}

fn frame_delay(numer: u32, denom: u32) -> Duration {
    let mut micros = u64::from(numer) * 1000 / u64::from(denom.max(1));
    // Quy ước như trình duyệt: delay <= 10ms được hiểu là 100ms.
    if micros <= 10_000 {
        micros = 100_000;
    }
    Duration::from_micros(micros).max(MIN_FRAME_TIME)
}
