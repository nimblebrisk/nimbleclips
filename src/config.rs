//! User settings, stored as TOML in the platform config directory.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backend {
    /// gpu-screen-recorder on Linux, ffmpeg everywhere else.
    Auto,
    /// gpu-screen-recorder (Linux only, X11 and Wayland).
    Gsr,
    /// ffmpeg with a rolling segment buffer (Windows, Linux X11).
    Ffmpeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityPreset {
    Medium,
    High,
    VeryHigh,
    Ultra,
}

impl QualityPreset {
    pub const ALL: [QualityPreset; 4] = [Self::Medium, Self::High, Self::VeryHigh, Self::Ultra];
    pub fn label(self) -> &'static str {
        match self {
            Self::Medium => "Medium",
            Self::High => "High",
            Self::VeryHigh => "Very high",
            Self::Ultra => "Ultra",
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RateControl {
    /// Constant quality: file size varies with motion.
    Quality,
    /// Constant bitrate: predictable size and buffer memory.
    Bitrate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    Mp4,
    Mkv,
}

impl Container {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
        }
    }
}

/// NVENC speed/quality trade-off. Faster presets use less GPU time per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NvencPreset {
    /// p2: lowest GPU load, slightly larger files.
    Fastest,
    /// p4: NVIDIA's default, a good balance.
    #[default]
    Balanced,
    /// p6: better detail at moderate extra GPU cost.
    Quality,
    /// p7: best image per bit, highest GPU cost.
    Best,
}

impl NvencPreset {
    pub const ALL: [NvencPreset; 4] = [Self::Fastest, Self::Balanced, Self::Quality, Self::Best];
    pub fn label(self) -> &'static str {
        match self {
            Self::Fastest => "Fastest (lowest GPU load)",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
            Self::Best => "Best quality (highest GPU load)",
        }
    }
    pub fn ffmpeg(self) -> &'static str {
        match self {
            Self::Fastest => "p2",
            Self::Balanced => "p4",
            Self::Quality => "p6",
            Self::Best => "p7",
        }
    }
    /// gpu-screen-recorder only has two tunings: performance and quality.
    pub fn gsr_tune(self) -> &'static str {
        match self {
            Self::Fastest | Self::Balanced => "performance",
            Self::Quality | Self::Best => "quality",
        }
    }
}

/// NVENC multi-pass rate control: analyses the frame at reduced resolution first,
/// which gives better quality per bit for the same file size, at extra GPU cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NvencMultipass {
    #[default]
    Off,
    /// Quarter-resolution first pass.
    Quarter,
    /// Full-resolution first pass (slowest).
    Full,
}

impl NvencMultipass {
    pub const ALL: [NvencMultipass; 3] = [Self::Off, Self::Quarter, Self::Full];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off (lowest GPU load)",
            Self::Quarter => "Quarter resolution",
            Self::Full => "Full resolution",
        }
    }
    pub fn ffmpeg(self) -> &'static str {
        match self {
            Self::Off => "disabled",
            Self::Quarter => "qres",
            Self::Full => "fullres",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioCodec {
    Aac,
    Opus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    Native,
    P1440,
    P1080,
    P720,
    P480,
}

impl Resolution {
    pub const ALL: [Resolution; 5] = [Self::Native, Self::P1440, Self::P1080, Self::P720, Self::P480];
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::P1440 => "1440p",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
        }
    }
    /// Bounding box the capture is scaled down to fit in (keeps aspect ratio).
    pub fn limit(self) -> Option<(u32, u32)> {
        match self {
            Self::Native => None,
            Self::P1440 => Some((2560, 1440)),
            Self::P1080 => Some((1920, 1080)),
            Self::P720 => Some((1280, 720)),
            Self::P480 => Some((854, 480)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowsCapture {
    /// Desktop Duplication API: GPU frames, low overhead, works with fullscreen games.
    Ddagrab,
    /// GDI: slower, but works everywhere.
    Gdigrab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Save the last N seconds. 0 means "use the default clip length".
    SaveClip {
        seconds: u32,
    },
    Screenshot,
    ToggleRecording,
    /// Turn the microphone on or off for subsequent saves.
    ToggleMic,
}

impl Action {
    pub fn label(self, default_secs: u32) -> String {
        match self {
            Action::SaveClip { seconds: 0 } => format!("Save clip ({})", fmt_secs(default_secs)),
            Action::SaveClip { seconds } => format!("Save clip ({})", fmt_secs(seconds)),
            Action::Screenshot => "Screenshot".into(),
            Action::ToggleRecording => "Start/stop recording".into(),
            Action::ToggleMic => "Mute/unmute microphone".into(),
        }
    }
}

pub fn fmt_secs(s: u32) -> String {
    if s >= 60 && s.is_multiple_of(60) {
        format!("{} min", s / 60)
    } else if s >= 60 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{s} s")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bind {
    pub hotkey: String,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    // Capture
    pub backend: Backend,
    /// Backend-specific capture target. Empty = automatic (first monitor).
    pub capture_source: String,
    pub windows_capture: WindowsCapture,
    pub fps: u32,
    pub resolution: Resolution,
    /// Backend-specific codec id, or "auto".
    pub codec: String,
    pub rate_control: RateControl,
    pub quality: QualityPreset,
    pub bitrate_kbps: u32,
    /// NVIDIA only: speed/quality preset.
    pub nvenc_preset: NvencPreset,
    /// NVIDIA only.
    pub nvenc_multipass: NvencMultipass,
    /// NVIDIA only: adapts quantization to detail. About 18% larger files for a small quality gain.
    pub nvenc_spatial_aq: bool,
    pub constant_framerate: bool,
    pub container: Container,
    pub record_cursor: bool,

    // Replay buffer
    pub clip_seconds: u32,
    pub buffer_in_ram: bool,

    // Audio
    pub record_system_audio: bool,
    /// Empty = default output device.
    pub system_audio_device: String,
    pub record_mic: bool,
    /// Empty = default input device.
    pub mic_device: String,
    pub separate_audio_tracks: bool,
    /// Apps that are recorded on tracks of their own.
    pub app_audio_tracks: Vec<String>,
    pub audio_codec: AudioCodec,
    pub audio_bitrate_kbps: u32,
    /// When on, the microphone track is silenced on anything saved from now on.
    pub mic_muted: bool,
    /// When on, steady background noise is reduced on the microphone track when saving.
    pub noise_suppression: bool,

    // Hotkeys
    pub hotkeys: Vec<Bind>,

    // Interface size on top of the system's own scaling; 1.0 = 100%.
    pub ui_scale: f32,
    /// Neon accent color used for highlights; RGB.
    pub accent_color: [u8; 3],

    // Storage
    pub output_dir: PathBuf,
    pub organize_by_game: bool,
    /// 0 = unlimited.
    pub max_storage_gb: f32,

    // General
    pub notifications: bool,
    pub start_buffer_on_launch: bool,
    pub launch_on_startup: bool,
    pub start_minimized: bool,
    /// Closing the window keeps recording in the notification area.
    pub close_to_tray: bool,
    /// The one-time "still running" message has been shown.
    pub tray_hint_shown: bool,
    /// Play a sound when a clip, screenshot or recording is saved.
    pub save_sound: bool,
    /// Percent.
    pub sound_volume: u8,
    /// Path to a custom clip-notification sound (a short WAV built from an imported
    /// mp3), or None for the built-in chime.
    pub notification_sound: Option<String>,
    /// Look for new versions on GitHub, at start and then daily.
    pub check_updates: bool,
    /// Also offer versions marked as pre-releases (such as 0.7.0-beta.1).
    pub update_prereleases: bool,
    /// Warn when the drive holding clips has less than this many GB free; 0 = never.
    pub low_disk_gb: f32,
    /// Settings that differ for particular games.
    pub games: Vec<GameProfile>,
}

impl Default for Config {
    fn default() -> Self {
        let output_dir = dirs::video_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Videos")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("NimbleClips");
        Config {
            backend: Backend::Auto,
            capture_source: String::new(),
            windows_capture: WindowsCapture::Ddagrab,
            fps: 60,
            resolution: Resolution::Native,
            codec: "auto".into(),
            rate_control: RateControl::Quality,
            quality: QualityPreset::VeryHigh,
            bitrate_kbps: 15000,
            nvenc_preset: NvencPreset::Balanced,
            nvenc_multipass: NvencMultipass::Off,
            nvenc_spatial_aq: false,
            constant_framerate: false,
            container: Container::Mp4,
            record_cursor: true,
            clip_seconds: 30,
            buffer_in_ram: true,
            record_system_audio: true,
            system_audio_device: String::new(),
            record_mic: false,
            mic_device: String::new(),
            separate_audio_tracks: false,
            app_audio_tracks: Vec::new(),
            audio_codec: AudioCodec::Aac,
            audio_bitrate_kbps: 160,
            mic_muted: false,
            noise_suppression: false,
            hotkeys: vec![
                Bind { hotkey: "F8".into(), action: Action::SaveClip { seconds: 0 } },
                Bind { hotkey: "F9".into(), action: Action::ToggleRecording },
                Bind { hotkey: "F10".into(), action: Action::Screenshot },
            ],
            output_dir,
            ui_scale: 1.0,
            accent_color: [0x5b, 0x7c, 0xfa],
            organize_by_game: true,
            max_storage_gb: 0.0,
            notifications: true,
            start_buffer_on_launch: true,
            launch_on_startup: false,
            start_minimized: false,
            close_to_tray: true,
            tray_hint_shown: false,
            save_sound: true,
            sound_volume: 60,
            notification_sound: None,
            check_updates: true,
            update_prereleases: false,
            low_disk_gb: 5.0,
            games: Vec::new(),
        }
    }
}

/// What one game does differently. 0 and None mean "same as everything else".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameProfile {
    /// As the library shows it; capitals don't matter.
    pub name: String,
    pub clip_seconds: u32,
    pub fps: u32,
    pub quality: Option<QualityPreset>,
    pub resolution: Option<Resolution>,
}

impl Config {
    pub fn profile(&self, game: &str) -> Option<&GameProfile> {
        self.games.iter().find(|g| g.name.eq_ignore_ascii_case(game.trim()))
    }

    /// How long a clip of `game` is when a hotkey doesn't say.
    pub fn clip_seconds_for(&self, game: &str) -> u32 {
        match self.profile(game) {
            Some(p) if p.clip_seconds > 0 => p.clip_seconds,
            _ => self.clip_seconds,
        }
    }

    /// The picture settings to record `game` with.
    pub fn for_game(&self, game: &str) -> Config {
        let mut cfg = self.clone();
        if let Some(p) = self.profile(game) {
            if p.fps > 0 {
                cfg.fps = p.fps;
            }
            cfg.quality = p.quality.unwrap_or(cfg.quality);
            cfg.resolution = p.resolution.unwrap_or(cfg.resolution);
        }
        cfg
    }

    pub fn path() -> PathBuf {
        crate::util::config_dir().join("config.toml")
    }

    pub fn load() -> Config {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                eprintln!("config.toml is invalid ({e}), using defaults");
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Length of the replay buffer: long enough for the longest clip any hotkey can save.
    pub fn buffer_seconds(&self) -> u32 {
        let longest = self
            .hotkeys
            .iter()
            .filter_map(|b| match b.action {
                Action::SaveClip { seconds } if seconds > 0 => Some(seconds),
                _ => None,
            })
            .chain(self.games.iter().map(|g| g.clip_seconds).filter(|s| *s > 0))
            .max()
            .unwrap_or(0);
        // +2 s: a clip can start up to one keyframe interval before the requested length.
        longest.max(self.clip_seconds).clamp(5, 3600) + 2
    }
}

#[cfg(test)]
mod game_tests {
    use super::*;

    #[test]
    fn games_override_only_what_they_set() {
        let mut cfg = Config::default();
        cfg.games.push(GameProfile { name: "GeometryDash".into(), clip_seconds: 120, fps: 120, ..Default::default() });
        assert_eq!(cfg.clip_seconds_for("geometrydash"), 120);
        assert_eq!(cfg.clip_seconds_for("Minecraft"), cfg.clip_seconds);
        let gd = cfg.for_game("GeometryDash");
        assert_eq!((gd.fps, gd.quality, gd.resolution), (120, cfg.quality, cfg.resolution));
        assert_eq!(cfg.for_game("Minecraft"), cfg);
        // The buffer must be long enough for the longest of them.
        assert_eq!(cfg.buffer_seconds(), 122);
        // And it survives being written to the settings file.
        let back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
    }
}
