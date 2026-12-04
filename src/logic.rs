//! Quyết định trạng thái, hình học co giãn và nhịp phát. Không phụ thuộc Windows.

use std::time::{Duration, Instant};

use crate::compose::Rect;
use crate::config::{GameMode, ScaleMode};

/// Chế độ "game nhẹ": tối đa 5 FPS.
pub const THROTTLE_INTERVAL: Duration = Duration::from_millis(200);
const MAX_CATCH_UP: u32 = 4;
const MAX_LAG: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Playing,
    Throttled,
    /// Dừng nhưng desktop có thể đang nhìn thấy: giữ đúng một khung hình.
    Frozen,
    /// Desktop bị che hoặc màn hình tắt: giải phóng toàn bộ bộ đệm.
    Released,
}

#[derive(Clone, Copy, Default)]
pub struct Signals {
    /// Khoá máy hoặc màn hình tắt.
    pub hidden: bool,
    pub fullscreen: bool,
    pub user_paused: bool,
    pub other_app_active: bool,
    pub watched_running: bool,
    pub watchlist_empty: bool,
}

pub fn decide(mode: GameMode, s: Signals) -> Activity {
    if s.hidden || s.fullscreen {
        return Activity::Released;
    }
    if s.user_paused {
        return Activity::Frozen;
    }
    match mode {
        GameMode::Pause => Activity::Playing,
        GameMode::Throttle => {
            let gaming = if s.watchlist_empty {
                s.other_app_active
            } else {
                s.watched_running
            };
            if gaming {
                Activity::Throttled
            } else {
                Activity::Playing
            }
        }
        GameMode::Watchlist if s.watched_running => Activity::Frozen,
        GameMode::Watchlist => Activity::Playing,
    }
}

/// Hình chữ nhật đích của toàn bộ ảnh trên màn hình (có thể tràn ra ngoài).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub fn placement(mode: ScaleMode, screen: (i32, i32), image: (i32, i32)) -> Placement {
    let (sw, sh) = screen;
    let (iw, ih) = image;
    let ratio = |a: i32, b: i32, c: i32| {
        ((i64::from(a) * i64::from(b) + i64::from(c) - 1) / i64::from(c)) as i32
    };
    let (w, h) = match mode {
        _ if iw <= 0 || ih <= 0 => (sw, sh),
        ScaleMode::Stretch => (sw, sh),
        ScaleMode::Center => (iw, ih),
        ScaleMode::Fill | ScaleMode::Fit => {
            let wider = i64::from(sw) * i64::from(ih) >= i64::from(sh) * i64::from(iw);
            if wider == (mode == ScaleMode::Fill) {
                (sw, ratio(ih, sw, iw))
            } else {
                (ratio(iw, sh, ih), sh)
            }
        }
    };
    Placement {
        x: (sw - w) / 2,
        y: (sh - h) / 2,
        w,
        h,
    }
}

/// Đổi vùng thay đổi trên ảnh nguồn thành vùng màn hình (trái, trên, phải, dưới),
/// nới thêm một chút để bù sai số làm tròn khi co giãn.
pub fn screen_area(p: Placement, image: (i32, i32), dirty: Rect) -> (i32, i32, i32, i32) {
    let map = |v: usize, dest: i32, source: i32| {
        (v as i64 * i64::from(dest) / i64::from(source.max(1))) as i32
    };
    (
        p.x + map(dirty.x, p.w, image.0) - 1,
        p.y + map(dirty.y, p.h, image.1) - 1,
        p.x + map(dirty.x + dirty.w, p.w, image.0) + 2,
        p.y + map(dirty.y + dirty.h, p.h, image.1) + 2,
    )
}

/// So tên tiến trình (UTF-16) với danh sách, không phân biệt hoa thường, không cấp phát.
pub fn exe_matches(name: &[u16], list: &[String]) -> bool {
    let lower = |u: u16| if (65..=90).contains(&u) { u + 32 } else { u };
    list.iter().any(|wanted| {
        let mut units = wanted.encode_utf16();
        name.iter()
            .all(|&n| units.next().is_some_and(|w| lower(n) == lower(w)))
            && units.next().is_none()
    })
}

/// Giữ đúng tốc độ gốc của ảnh động nhưng không vẽ quá giới hạn FPS: các frame
/// đến quá sát nhau được ghép vào canvas rồi vẽ một lần.
#[derive(Default)]
pub struct Pacer {
    frame_end: Option<Instant>,
    wake: Option<Instant>,
}

impl Pacer {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `advance` ghép thêm một frame và trả về thời lượng của nó.
    /// Kết quả là thời điểm cần gọi lại.
    pub fn step<E>(
        &mut self,
        now: Instant,
        min_interval: Duration,
        throttled: bool,
        mut advance: impl FnMut() -> Result<Duration, E>,
    ) -> Result<Instant, E> {
        if let Some(wake) = self.wake {
            if now < wake {
                return Ok(wake);
            }
        }
        let wake = if throttled {
            // Chơi chậm lại để giảm cả công giải mã, không chỉ công vẽ.
            let wake = now + advance()?.max(THROTTLE_INTERVAL);
            self.frame_end = Some(wake);
            wake
        } else {
            let mut end = self
                .frame_end
                .filter(|&end| now.saturating_duration_since(end) <= MAX_LAG)
                .unwrap_or(now);
            let mut steps = 0;
            while end <= now && steps < MAX_CATCH_UP {
                end += advance()?;
                steps += 1;
            }
            end = end.max(now);
            self.frame_end = Some(end);
            end.max(now + min_interval)
        };
        self.wake = Some(wake);
        Ok(wake)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals() -> Signals {
        Signals {
            watchlist_empty: true,
            ..Signals::default()
        }
    }

    #[test]
    fn policy() {
        use Activity::*;
        for mode in GameMode::ALL {
            assert_eq!(decide(mode, signals()), Playing);
            assert_eq!(
                decide(
                    mode,
                    Signals {
                        fullscreen: true,
                        ..signals()
                    }
                ),
                Released
            );
            assert_eq!(
                decide(
                    mode,
                    Signals {
                        hidden: true,
                        ..signals()
                    }
                ),
                Released
            );
            assert_eq!(
                decide(
                    mode,
                    Signals {
                        user_paused: true,
                        ..signals()
                    }
                ),
                Frozen
            );
        }
        let other = Signals {
            other_app_active: true,
            ..signals()
        };
        assert_eq!(decide(GameMode::Pause, other), Playing);
        assert_eq!(decide(GameMode::Throttle, other), Throttled);
        // Có danh sách thì chỉ giảm FPS khi game trong danh sách đang chạy.
        let listed = Signals {
            watchlist_empty: false,
            ..other
        };
        assert_eq!(decide(GameMode::Throttle, listed), Playing);
        let running = Signals {
            watched_running: true,
            ..listed
        };
        assert_eq!(decide(GameMode::Throttle, running), Throttled);
        assert_eq!(decide(GameMode::Watchlist, running), Frozen);
    }

    #[test]
    fn scaling() {
        let screen = (1920, 1080);
        let p = |x, y, w, h| Placement { x, y, w, h };
        assert_eq!(
            placement(ScaleMode::Fill, screen, (1000, 1000)),
            p(0, -420, 1920, 1920)
        );
        assert_eq!(
            placement(ScaleMode::Fit, screen, (1000, 1000)),
            p(420, 0, 1080, 1080)
        );
        assert_eq!(
            placement(ScaleMode::Stretch, screen, (10, 10)),
            p(0, 0, 1920, 1080)
        );
        assert_eq!(
            placement(ScaleMode::Center, screen, (100, 80)),
            p(910, 500, 100, 80)
        );
        assert_eq!(
            placement(ScaleMode::Fill, screen, (1280, 720)),
            p(0, 0, 1920, 1080)
        );
        let dirty = Rect {
            x: 0,
            y: 0,
            w: 1280,
            h: 720,
        };
        let area = screen_area(p(0, 0, 1920, 1080), (1280, 720), dirty);
        assert_eq!(area, (-1, -1, 1922, 1082));
    }

    #[test]
    fn process_names() {
        let list = vec!["cs2.exe".to_string()];
        let wide = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert!(exe_matches(&wide("CS2.exe"), &list));
        assert!(!exe_matches(&wide("cs2.ex"), &list));
        assert!(!exe_matches(&wide("cs2.exe2"), &list));
        assert!(!exe_matches(&wide(""), &list));
    }

    /// Chạy mô phỏng và trả về (số lần vẽ, số frame đã ghép).
    fn simulate(delay_ms: u64, fps: u32, throttled: bool) -> (u32, u32) {
        let start = Instant::now();
        let mut now = start;
        let mut pacer = Pacer::default();
        let (mut draws, mut frames) = (0, 0);
        while now < start + Duration::from_secs(3) {
            let before = frames;
            let wake = pacer
                .step::<()>(now, Duration::from_secs(1) / fps, throttled, || {
                    frames += 1;
                    Ok(Duration::from_millis(delay_ms))
                })
                .unwrap();
            draws += u32::from(frames != before);
            assert!(wake > now);
            now = wake;
        }
        (draws, frames)
    }

    #[test]
    fn pacing_keeps_speed_and_caps_draws() {
        // 50 frame/giây, giới hạn 30: tốc độ giữ nguyên (~150 frame trong 3 giây).
        let (draws, frames) = simulate(20, 30, false);
        assert!(draws <= 91, "{draws}");
        assert!((145..=153).contains(&frames), "{frames}");
        // Ảnh chậm hơn giới hạn: mỗi frame vẽ một lần.
        assert_eq!(simulate(100, 30, false), (30, 30));
        // Giảm FPS: tối đa 5 lần mỗi giây, cả giải mã lẫn vẽ.
        assert_eq!(simulate(20, 30, true), (15, 15));
    }

    #[test]
    fn pacer_ignores_early_wakeups_and_long_gaps() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        let mut frames = 0;
        let mut step = |pacer: &mut Pacer, now| {
            pacer
                .step::<()>(now, Duration::from_millis(33), false, || {
                    frames += 1;
                    Ok(Duration::from_millis(100))
                })
                .unwrap()
        };
        let wake = step(&mut pacer, start);
        assert_eq!(step(&mut pacer, start + Duration::from_millis(5)), wake);
        // Máy ngủ một phút rồi thức dậy: không giải mã dồn.
        step(&mut pacer, start + Duration::from_secs(60));
        assert_eq!(frames, 2);
    }
}
