//! Ghép khung hình trên một canvas BGRA duy nhất. Không phụ thuộc Windows.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }
}

/// Vùng bao các điểm ảnh thực sự đổi màu.
#[derive(Default)]
struct Bounds(Option<(usize, usize, usize, usize)>);

impl Bounds {
    fn add(&mut self, x: usize, y: usize) {
        self.0 = Some(match self.0 {
            None => (x, y, x, y),
            Some((l, t, r, b)) => (l.min(x), t.min(y), r.max(x), b.max(y)),
        });
    }

    fn rect(self) -> Rect {
        self.0.map_or_else(Rect::default, |(l, t, r, b)| Rect {
            x: l,
            y: t,
            w: r - l + 1,
            h: b - t + 1,
        })
    }
}

pub struct Canvas {
    width: usize,
    height: usize,
    /// BGRA, dòng trên cùng trước. Byte alpha bị GDI bỏ qua.
    pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Canvas {
            width,
            height,
            pixels: vec![0; width * height * 4],
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn full(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.width,
            h: self.height,
        }
    }

    fn clip(&self, r: Rect) -> Rect {
        let x = r.x.min(self.width);
        let y = r.y.min(self.height);
        Rect {
            x,
            y,
            w: r.w.min(self.width - x),
            h: r.h.min(self.height - y),
        }
    }

    fn span(&self, x: usize, y: usize, w: usize) -> std::ops::Range<usize> {
        let start = (y * self.width + x) * 4;
        start..start + w * 4
    }

    /// Xoá vùng về màu đen.
    pub fn clear(&mut self, area: Rect) -> Rect {
        let area = self.clip(area);
        for y in area.y..area.y + area.h {
            let span = self.span(area.x, y, area.w);
            self.pixels[span].fill(0);
        }
        area
    }

    pub fn save(&self, area: Rect, backup: &mut Vec<u8>) {
        let area = self.clip(area);
        backup.clear();
        for y in area.y..area.y + area.h {
            backup.extend_from_slice(&self.pixels[self.span(area.x, y, area.w)]);
        }
    }

    pub fn restore(&mut self, area: Rect, backup: &[u8]) -> Rect {
        let area = self.clip(area);
        if area.is_empty() {
            return area;
        }
        for (dy, line) in backup.chunks_exact(area.w * 4).take(area.h).enumerate() {
            let span = self.span(area.x, area.y + dy, area.w);
            self.pixels[span].copy_from_slice(line);
        }
        area
    }

    /// Frame GIF dạng chỉ số màu. Trả về vùng thực sự thay đổi.
    pub fn blend_indexed(
        &mut self,
        frame: Rect,
        indices: &[u8],
        palette: &[u8],
        transparent: Option<u8>,
    ) -> Rect {
        let area = self.clip(frame);
        if area.is_empty() {
            return Rect::default();
        }
        let mut colors = [[0u8; 4]; 256];
        for (color, rgb) in colors.iter_mut().zip(palette.chunks_exact(3)) {
            *color = [rgb[2], rgb[1], rgb[0], 0];
        }
        let skip = transparent.map_or(256, usize::from);
        let mut bounds = Bounds::default();
        for (dy, line) in indices.chunks(frame.w).take(area.h).enumerate() {
            let y = area.y + dy;
            let span = self.span(area.x, y, area.w);
            let target = self.pixels[span].chunks_exact_mut(4);
            for (dx, (pixel, &index)) in target.zip(line).enumerate() {
                let index = usize::from(index);
                if index != skip && *pixel != colors[index] {
                    pixel.copy_from_slice(&colors[index]);
                    bounds.add(area.x + dx, y);
                }
            }
        }
        bounds.rect()
    }

    /// Dữ liệu 8 bit: 1 = xám, 2 = xám + alpha, 3 = RGB, 4 = RGBA.
    /// `over = false` thay hẳn vùng cũ. Nền cuối cùng luôn là màu đen.
    pub fn blend_pixels(
        &mut self,
        frame: Rect,
        source: &[u8],
        line_size: usize,
        channels: usize,
        over: bool,
    ) -> Rect {
        let area = self.clip(frame);
        if area.is_empty() || line_size == 0 || !(1..=4).contains(&channels) {
            return Rect::default();
        }
        let mut bounds = Bounds::default();
        for (dy, line) in source.chunks(line_size).take(area.h).enumerate() {
            let y = area.y + dy;
            let span = self.span(area.x, y, area.w);
            let target = self.pixels[span].chunks_exact_mut(4);
            for (dx, (pixel, s)) in target.zip(line.chunks_exact(channels)).enumerate() {
                let (r, g, b, a) = match *s {
                    [v] => (v, v, v, 255),
                    [v, a] => (v, v, v, a),
                    [r, g, b] => (r, g, b, 255),
                    [r, g, b, a] => (r, g, b, a),
                    _ => continue,
                };
                if over && a == 0 {
                    continue;
                }
                let under = if over {
                    [pixel[0], pixel[1], pixel[2]]
                } else {
                    [0; 3]
                };
                let new = [
                    mix(b, under[0], a),
                    mix(g, under[1], a),
                    mix(r, under[2], a),
                    0,
                ];
                if *pixel != new {
                    pixel.copy_from_slice(&new);
                    bounds.add(area.x + dx, y);
                }
            }
        }
        bounds.rect()
    }
}

fn mix(source: u8, under: u8, alpha: u8) -> u8 {
    let a = u32::from(alpha);
    ((u32::from(source) * a + u32::from(under) * (255 - a) + 127) / 255) as u8
}

/// Việc phải làm với vùng của một frame SAU khi nó đã được hiển thị.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposal {
    Keep,
    Background,
    Previous,
}

#[derive(Default)]
pub struct Disposer {
    pending: Option<(Disposal, Rect)>,
    /// Chỉ cấp phát khi file dùng "restore to previous", sau đó tái sử dụng.
    backup: Vec<u8>,
}

impl Disposer {
    /// Gọi trước khi vẽ mỗi frame. Trả về vùng bị thay đổi do dọn frame trước.
    pub fn begin_frame(&mut self, canvas: &mut Canvas, frame: Rect, after: Disposal) -> Rect {
        let changed = match self.pending.take() {
            Some((Disposal::Background, area)) => canvas.clear(area),
            Some((Disposal::Previous, area)) => canvas.restore(area, &self.backup),
            _ => Rect::default(),
        };
        if after == Disposal::Previous {
            canvas.save(frame, &mut self.backup);
        }
        self.pending = Some((after, frame));
        changed
    }

    pub fn reset(&mut self) {
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: [u8; 9] = [0, 0, 0, 10, 20, 30, 40, 50, 60];

    fn rect(x: usize, y: usize, w: usize, h: usize) -> Rect {
        Rect { x, y, w, h }
    }

    fn pixel(c: &Canvas, x: usize, y: usize) -> [u8; 3] {
        let i = (y * c.width() + x) * 4;
        [c.pixels()[i], c.pixels()[i + 1], c.pixels()[i + 2]]
    }

    #[test]
    fn indexed_reports_only_changed_area() {
        let mut c = Canvas::new(4, 4);
        let changed = c.blend_indexed(rect(1, 1, 2, 2), &[1, 0, 0, 0], &PALETTE, None);
        assert_eq!(changed, rect(1, 1, 1, 1));
        assert_eq!(pixel(&c, 1, 1), [30, 20, 10]);
        // Vẽ lại y hệt: không có gì đổi nên không cần vẽ lên màn hình.
        let again = c.blend_indexed(rect(1, 1, 2, 2), &[1, 0, 0, 0], &PALETTE, None);
        assert!(again.is_empty());
    }

    #[test]
    fn transparent_index_keeps_pixel_and_frame_is_clipped() {
        let mut c = Canvas::new(2, 2);
        c.blend_indexed(c.full(), &[1; 4], &PALETTE, None);
        let changed = c.blend_indexed(rect(1, 1, 3, 3), &[2; 9], &PALETTE, Some(2));
        assert!(changed.is_empty());
        let changed = c.blend_indexed(rect(1, 1, 3, 3), &[2; 9], &PALETTE, None);
        assert_eq!(changed, rect(1, 1, 1, 1));
        // Nằm hoàn toàn ngoài canvas.
        assert!(c
            .blend_indexed(rect(9, 9, 1, 1), &[1], &PALETTE, None)
            .is_empty());
        assert!(c.clear(rect(9, 9, 1, 1)).is_empty());
        assert!(c.restore(rect(9, 9, 1, 1), &[]).is_empty());
    }

    #[test]
    fn disposal_background_and_previous() {
        let mut c = Canvas::new(2, 1);
        let mut d = Disposer::default();
        d.begin_frame(&mut c, rect(0, 0, 2, 1), Disposal::Keep);
        c.blend_indexed(c.full(), &[1, 1], &PALETTE, None);

        d.begin_frame(&mut c, rect(1, 0, 1, 1), Disposal::Previous);
        c.blend_indexed(rect(1, 0, 1, 1), &[2], &PALETTE, None);
        assert_eq!(pixel(&c, 1, 0), [60, 50, 40]);

        let changed = d.begin_frame(&mut c, rect(0, 0, 1, 1), Disposal::Background);
        assert_eq!(changed, rect(1, 0, 1, 1));
        assert_eq!(pixel(&c, 1, 0), [30, 20, 10]);

        let changed = d.begin_frame(&mut c, rect(1, 0, 1, 1), Disposal::Keep);
        assert_eq!(changed, rect(0, 0, 1, 1));
        assert_eq!(pixel(&c, 0, 0), [0, 0, 0]);
    }

    #[test]
    fn alpha_over_and_source() {
        let mut c = Canvas::new(1, 1);
        c.blend_pixels(c.full(), &[200, 100, 0], 3, 3, true);
        assert_eq!(pixel(&c, 0, 0), [0, 100, 200]);
        c.blend_pixels(c.full(), &[0, 0, 0, 0], 4, 4, true);
        assert_eq!(pixel(&c, 0, 0), [0, 100, 200]);
        c.blend_pixels(c.full(), &[255, 128], 2, 2, false);
        assert_eq!(pixel(&c, 0, 0), [128, 128, 128]);
    }
}
