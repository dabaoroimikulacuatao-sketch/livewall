//! Giải mã streaming: mỗi lần chỉ một frame, ghép vào canvas, tái sử dụng bộ đệm.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::compose::{Canvas, Disposal, Disposer, Rect};
use crate::config::ScaleMode;
use crate::logic::placement;

const MAX_PIXELS: usize = 4096 * 4096;

pub struct Step {
    pub changed: Rect,
    pub delay: Duration,
}

pub struct Media {
    pub canvas: Canvas,
    /// `None` = ảnh tĩnh, canvas đã hoàn chỉnh.
    pub animation: Option<Animation>,
}

pub struct Animation(Kind);

enum Kind {
    Gif(Box<GifStream>),
    Apng(Box<ApngStream>),
}

impl Animation {
    pub fn advance(&mut self, canvas: &mut Canvas) -> Result<Step, String> {
        match &mut self.0 {
            Kind::Gif(stream) => stream.advance(canvas),
            Kind::Apng(stream) => stream.advance(canvas),
        }
    }
}

/// Nhận dạng theo nội dung file, không theo phần mở rộng.
pub fn open(path: &Path, screen: (i32, i32), scale: ScaleMode) -> Result<Media, String> {
    let mut magic = [0u8; 8];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|e| format!("Không đọc được {}: {e}", path.display()))?;

    if magic.starts_with(b"GIF8") {
        return open_gif(path);
    }
    if magic.starts_with(b"\x89PNG") {
        let reader = png_reader(path)?;
        if reader
            .info()
            .animation_control
            .as_ref()
            .is_some_and(|a| a.num_frames > 1)
        {
            return open_apng(path);
        }
    }
    open_still(path, screen, scale)
}

fn text(error: impl std::fmt::Display) -> String {
    format!("Lỗi giải mã ảnh: {error}")
}

fn buffered(path: &Path) -> Result<BufReader<File>, String> {
    File::open(path).map(BufReader::new).map_err(text)
}

fn new_canvas(width: usize, height: usize) -> Result<Canvas, String> {
    if width == 0 || height == 0 || width.saturating_mul(height) > MAX_PIXELS {
        return Err(format!("Kích thước ảnh không hỗ trợ: {width}x{height}"));
    }
    Ok(Canvas::new(width, height))
}

fn frame_delay(millis: u64) -> Duration {
    // Quy ước như trình duyệt: delay <= 10ms được hiểu là 100ms.
    Duration::from_millis(if millis <= 10 { 100 } else { millis })
}

// ---------------------------------------------------------------- GIF

struct GifStream {
    path: PathBuf,
    reader: gif::Decoder<BufReader<File>>,
    /// Chỉ số màu của frame kế tiếp. Dùng lại cho mọi frame.
    indices: Vec<u8>,
    disposer: Disposer,
    frames: usize,
}

fn gif_reader(path: &Path) -> Result<gif::Decoder<BufReader<File>>, String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    options.read_info(buffered(path)?).map_err(text)
}

fn open_gif(path: &Path) -> Result<Media, String> {
    let mut probe = gif_reader(path)?;
    let animated = probe.next_frame_info().map_err(text)?.is_some()
        && matches!(probe.next_frame_info(), Ok(Some(_)));
    drop(probe);

    let reader = gif_reader(path)?;
    let mut canvas = new_canvas(usize::from(reader.width()), usize::from(reader.height()))?;
    let mut stream = GifStream {
        path: path.to_path_buf(),
        reader,
        indices: Vec::new(),
        disposer: Disposer::default(),
        frames: 0,
    };
    let animation = if animated {
        Some(Animation(Kind::Gif(Box::new(stream))))
    } else {
        stream.next(&mut canvas)?.ok_or("File GIF không có frame")?;
        None
    };
    Ok(Media { canvas, animation })
}

impl GifStream {
    /// `Ok(None)` khi hết file.
    fn next(&mut self, canvas: &mut Canvas) -> Result<Option<Step>, String> {
        let (area, disposal, transparent, delay) = match self.reader.next_frame_info() {
            Ok(Some(frame)) => (
                Rect {
                    x: usize::from(frame.left),
                    y: usize::from(frame.top),
                    w: usize::from(frame.width),
                    h: usize::from(frame.height),
                },
                match frame.dispose {
                    gif::DisposalMethod::Background => Disposal::Background,
                    gif::DisposalMethod::Previous => Disposal::Previous,
                    _ => Disposal::Keep,
                },
                frame.transparent,
                frame.delay,
            ),
            Ok(None) => return Ok(None),
            Err(error) => return Err(text(error)),
        };

        self.indices.resize(self.reader.buffer_size(), 0);
        self.reader
            .read_into_buffer(&mut self.indices)
            .map_err(text)?;
        let palette = self.reader.palette().map_err(text)?;

        let mut changed = self.disposer.begin_frame(canvas, area, disposal);
        changed = changed.union(canvas.blend_indexed(area, &self.indices, palette, transparent));
        self.frames += 1;
        Ok(Some(Step {
            changed,
            delay: frame_delay(u64::from(delay) * 10),
        }))
    }

    fn advance(&mut self, canvas: &mut Canvas) -> Result<Step, String> {
        let result = self.next(canvas);
        if let Ok(Some(step)) = result {
            return Ok(step);
        }
        // Hết file (hoặc file bị cắt cụt): quay lại đầu.
        if self.frames == 0 {
            return Err(result
                .err()
                .unwrap_or_else(|| "File GIF không có frame".into()));
        }
        self.reader = gif_reader(&self.path)?;
        self.frames = 0;
        self.disposer.reset();
        let cleared = canvas.clear(canvas.full());
        let mut step = self.next(canvas)?.ok_or("File GIF không có frame")?;
        step.changed = step.changed.union(cleared);
        Ok(step)
    }
}

// ---------------------------------------------------------------- APNG

struct ApngStream {
    path: PathBuf,
    reader: png::Reader<BufReader<File>>,
    buffer: Vec<u8>,
    disposer: Disposer,
    total: u32,
    done: u32,
}

fn png_reader(path: &Path) -> Result<png::Reader<BufReader<File>>, String> {
    let mut decoder = png::Decoder::new(buffered(path)?);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    decoder.read_info().map_err(text)
}

/// Ảnh mặc định không thuộc chuỗi động (không có fcTL) thì bỏ qua.
fn skip_default_image(
    reader: &mut png::Reader<BufReader<File>>,
    buffer: &mut [u8],
) -> Result<(), String> {
    if reader.info().frame_control.is_none() {
        reader.next_frame(buffer).map_err(text)?;
    }
    Ok(())
}

fn open_apng(path: &Path) -> Result<Media, String> {
    let mut reader = png_reader(path)?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    let total = reader
        .info()
        .animation_control
        .as_ref()
        .map_or(0, |a| a.num_frames);
    let canvas = new_canvas(width, height)?;
    let size = reader.output_buffer_size().ok_or("Ảnh quá lớn")?;
    let mut buffer = vec![0; size];
    skip_default_image(&mut reader, &mut buffer)?;

    let stream = ApngStream {
        path: path.to_path_buf(),
        reader,
        buffer,
        disposer: Disposer::default(),
        total,
        done: 0,
    };
    Ok(Media {
        canvas,
        animation: Some(Animation(Kind::Apng(Box::new(stream)))),
    })
}

impl ApngStream {
    fn advance(&mut self, canvas: &mut Canvas) -> Result<Step, String> {
        let mut changed = Rect::default();
        if self.done >= self.total {
            self.reader = png_reader(&self.path)?;
            skip_default_image(&mut self.reader, &mut self.buffer)?;
            self.done = 0;
            self.disposer.reset();
            changed = canvas.clear(canvas.full());
        }

        let output = self.reader.next_frame(&mut self.buffer).map_err(text)?;
        let channels = match output.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return Err("APNG: bảng màu chưa được giải".into()),
        };
        let control = self
            .reader
            .info()
            .frame_control
            .as_ref()
            .ok_or("APNG thiếu fcTL")?;
        let area = Rect {
            x: control.x_offset as usize,
            y: control.y_offset as usize,
            w: control.width as usize,
            h: control.height as usize,
        };
        let disposal = match control.dispose_op {
            png::DisposeOp::None => Disposal::Keep,
            png::DisposeOp::Background => Disposal::Background,
            png::DisposeOp::Previous => Disposal::Previous,
        };
        let over = matches!(control.blend_op, png::BlendOp::Over);
        let denominator = if control.delay_den == 0 {
            100
        } else {
            control.delay_den
        };
        let millis = u64::from(control.delay_num) * 1000 / u64::from(denominator);

        changed = changed.union(self.disposer.begin_frame(canvas, area, disposal));
        let drawn = canvas.blend_pixels(area, &self.buffer, output.line_size, channels, over);
        self.done += 1;
        Ok(Step {
            changed: changed.union(drawn),
            delay: frame_delay(millis),
        })
    }
}

// ---------------------------------------------------------------- Ảnh tĩnh

/// Thu nhỏ/cắt về đúng cỡ cần hiển thị để không giữ ảnh khổng lồ trong RAM.
fn open_still(path: &Path, screen: (i32, i32), scale: ScaleMode) -> Result<Media, String> {
    let mut picture = image::ImageReader::open(path)
        .map_err(text)?
        .with_guessed_format()
        .map_err(text)?
        .decode()
        .map_err(text)?;

    let (iw, ih) = image::GenericImageView::dimensions(&picture);
    let (sw, sh) = (screen.0.max(1) as u32, screen.1.max(1) as u32);
    if scale == ScaleMode::Center {
        if iw > sw || ih > sh {
            let (w, h) = (iw.min(sw), ih.min(sh));
            picture = picture.crop_imm((iw - w) / 2, (ih - h) / 2, w, h);
        }
    } else {
        let target = placement(scale, screen, (iw as i32, ih as i32));
        let (w, h) = (target.w.max(1) as u32, target.h.max(1) as u32);
        if w < iw && h < ih {
            picture = picture.thumbnail_exact(w, h);
        }
    }

    let rgba = picture.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut canvas = new_canvas(width as usize, height as usize)?;
    canvas.blend_pixels(canvas.full(), rgba.as_raw(), width as usize * 4, 4, true);
    Ok(Media {
        canvas,
        animation: None,
    })
}
