//! `config.ini` đặt cạnh file .exe. Không phụ thuộc Windows.

use std::path::{Path, PathBuf};
use std::{fs, io};

pub const FPS_CHOICES: [u32; 4] = [15, 24, 30, 60];
pub const DEFAULT_FPS: u32 = 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScaleMode {
    #[default]
    Fill,
    Fit,
    Stretch,
    Center,
}

impl ScaleMode {
    pub const ALL: [ScaleMode; 4] = [Self::Fill, Self::Fit, Self::Stretch, Self::Center];

    fn key(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Fit => "fit",
            Self::Stretch => "stretch",
            Self::Center => "center",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameMode {
    /// Chỉ tạm dừng khi có cửa sổ toàn màn hình.
    #[default]
    Pause,
    /// Thêm: giảm còn 5 FPS khi chơi ở chế độ cửa sổ.
    Throttle,
    /// Thêm: tạm dừng khi một tiến trình trong danh sách đang chạy.
    Watchlist,
}

impl GameMode {
    pub const ALL: [GameMode; 3] = [Self::Pause, Self::Throttle, Self::Watchlist];

    fn key(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Throttle => "throttle",
            Self::Watchlist => "watchlist",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub wallpaper: Option<PathBuf>,
    pub fps: u32,
    pub scale: ScaleMode,
    pub game_mode: GameMode,
    pub watchlist: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            wallpaper: None,
            fps: DEFAULT_FPS,
            scale: ScaleMode::default(),
            game_mode: GameMode::default(),
            watchlist: Vec::new(),
        }
    }
}

impl Config {
    /// Dòng sai hoặc giá trị lạ được bỏ qua, giữ mặc định.
    pub fn parse(text: &str) -> Self {
        let mut config = Self::default();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.trim();
            if line.starts_with(['#', ';', '[']) {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "wallpaper" => {
                    config.wallpaper = (!value.is_empty()).then(|| PathBuf::from(value));
                }
                "fps" => {
                    if let Some(fps) = value.parse().ok().filter(|f| FPS_CHOICES.contains(f)) {
                        config.fps = fps;
                    }
                }
                "scale" => {
                    let found = ScaleMode::ALL.into_iter().find(|m| m.key() == value);
                    config.scale = found.unwrap_or_default();
                }
                "game_mode" => {
                    let found = GameMode::ALL.into_iter().find(|m| m.key() == value);
                    config.game_mode = found.unwrap_or_default();
                }
                "watchlist" => config.watchlist = parse_watchlist(value),
                _ => {}
            }
        }
        config
    }

    pub fn serialize(&self) -> String {
        let wallpaper = self
            .wallpaper
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        format!(
            "# livewall\nwallpaper={}\nfps={}\nscale={}\ngame_mode={}\nwatchlist={}\n",
            wallpaper.unwrap_or_default(),
            self.fps,
            self.scale.key(),
            self.game_mode.key(),
            self.watchlist.join(", "),
        )
    }

    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    /// Ghi file tạm rồi đổi tên, để không bao giờ để lại file viết dở.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let temporary = path.with_extension("ini.tmp");
        fs::write(&temporary, self.serialize())?;
        fs::rename(&temporary, path)
    }

    /// Đường dẫn tương đối được tính từ thư mục chứa .exe.
    pub fn wallpaper_path(&self, base: &Path) -> PathBuf {
        match &self.wallpaper {
            Some(path) => base.join(path),
            None => base.join("wallpaper.gif"),
        }
    }
}

pub fn parse_watchlist(text: &str) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for item in text.split([',', ';', '\n']) {
        let item = item.trim().trim_matches('"').trim();
        // Người dùng có thể dán cả đường dẫn: chỉ giữ tên file.
        let name = item.rsplit(['\\', '/']).next().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let mut name = name.to_string();
        if !name.to_ascii_lowercase().ends_with(".exe") {
            name.push_str(".exe");
        }
        if !list.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            list.push(name);
        }
    }
    list
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

pub fn config_path() -> PathBuf {
    exe_dir().join("config.ini")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let config = Config {
            wallpaper: Some(PathBuf::from(r"D:\Ảnh nền\a=b.gif")),
            fps: 24,
            scale: ScaleMode::Center,
            game_mode: GameMode::Watchlist,
            watchlist: vec!["cs2.exe".into(), "javaw.exe".into()],
        };
        assert_eq!(Config::parse(&config.serialize()), config);
        assert_eq!(
            Config::parse(&Config::default().serialize()),
            Config::default()
        );
    }

    #[test]
    fn tolerates_bom_crlf_and_garbage() {
        let config = Config::parse("\u{feff}fps=15\r\nrác\r\nscale=???\r\n# fps=60\r\n");
        assert_eq!(config.fps, 15);
        assert_eq!(config.scale, ScaleMode::Fill);
        assert_eq!(Config::parse("fps=999").fps, DEFAULT_FPS);
    }

    #[test]
    fn watchlist_is_normalised() {
        let list =
            parse_watchlist(r#" cs2.exe, "C:\Games\RobloxPlayerBeta.exe"; javaw , CS2.EXE,,"#);
        assert_eq!(list, ["cs2.exe", "RobloxPlayerBeta.exe", "javaw.exe"]);
    }
}
