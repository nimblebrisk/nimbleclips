//! Capture backends. Each keeps a rolling replay buffer and can cut clips from it.

use crate::config::{Backend, Config};
use crate::util;
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

pub mod ffmpeg;
pub mod game;
#[cfg(target_os = "linux")]
pub mod gsr;
pub mod tracks;
#[cfg(windows)]
pub mod wasapi;
#[cfg(windows)]
mod wasapi_apps;

pub trait Recorder: Send {
    /// One-line summary for the status bar.
    fn describe(&self) -> String;
    /// Save the last `seconds` into `staging`, returning the new file.
    fn save_clip(&mut self, seconds: u32, staging: &Path) -> Result<PathBuf>;
    fn screenshot(&mut self, staging: &Path) -> Result<PathBuf>;
    fn start_recording(&mut self, staging: &Path) -> Result<()>;
    fn stop_recording(&mut self, staging: &Path) -> Result<PathBuf>;
    /// Err if the capture process has died.
    fn health(&mut self) -> Result<()>;
    fn log_tail(&self) -> String;
    /// Things worth telling the user, such as a game opening or closing.
    fn notices(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// The game being recorded, if only its window is.
    fn game(&self) -> Option<String> {
        None
    }
    fn shutdown(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gsr,
    Ffmpeg,
}

pub fn gsr_available() -> bool {
    #[cfg(target_os = "linux")]
    return gsr::installed().is_some();
    #[cfg(not(target_os = "linux"))]
    false
}

pub fn resolve(cfg: &Config) -> Result<Kind> {
    let gsr = gsr_available();
    match cfg.backend {
        Backend::Gsr if gsr => Ok(Kind::Gsr),
        Backend::Gsr => bail!(
            "gpu-screen-recorder was not found. Install it from your distro's packages \
             (Arch: gpu-screen-recorder, others: see https://git.dec05eba.com/gpu-screen-recorder/about/)."
        ),
        Backend::Ffmpeg => Ok(Kind::Ffmpeg),
        Backend::Auto if gsr => Ok(Kind::Gsr),
        Backend::Auto => Ok(Kind::Ffmpeg),
    }
}

pub fn start(cfg: &Config, staging: &Path) -> Result<Box<dyn Recorder>> {
    std::fs::create_dir_all(staging)?;
    match resolve(cfg)? {
        #[cfg(target_os = "linux")]
        Kind::Gsr => Ok(Box::new(gsr::Gsr::start(cfg, staging)?)),
        #[cfg(not(target_os = "linux"))]
        Kind::Gsr => bail!("gpu-screen-recorder is Linux only"),
        Kind::Ffmpeg => {
            if util::is_wayland() {
                bail!(
                    "Recording a Wayland desktop needs gpu-screen-recorder (ffmpeg can only capture X11). \
                     Install gpu-screen-recorder, or log into an X11 session."
                );
            }
            if !util::has_tool("ffmpeg", "-version") {
                bail!("ffmpeg was not found. {}", crate::diag::ffmpeg_fix());
            }
            if cfg!(windows) && game::is_game_source(&cfg.capture_source) {
                return Ok(Box::new(game::GameRec::new(cfg, staging)));
            }
            Ok(Box::new(ffmpeg::FfmpegRec::start(cfg, staging, None)?))
        }
    }
}

#[derive(Clone, Debug)]
pub struct Choice {
    pub id: String,
    pub label: String,
}

impl Choice {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Choice {
        Choice { id: id.into(), label: label.into() }
    }
}

/// What this machine can do, for the settings page.
#[derive(Clone, Debug, Default)]
pub struct SysInfo {
    pub backend: Option<Kind>,
    pub backend_error: Option<String>,
    pub ffmpeg_found: bool,
    pub checks: Vec<crate::diag::Check>,
    pub codecs: Vec<Choice>,
    pub captures: Vec<Choice>,
    pub outputs: Vec<Choice>,
    pub inputs: Vec<Choice>,
    /// Whether there is an NVIDIA encoder to tune.
    pub nvidia: bool,
    /// Apps playing sound, or None if apps can't have separate tracks here.
    pub apps: Option<Vec<String>>,
}

/// Slow (probes encoders): run on a background thread.
pub fn gather(cfg: &Config) -> SysInfo {
    let mut info = SysInfo { ffmpeg_found: util::has_tool("ffmpeg", "-version"), ..Default::default() };
    info.checks = crate::diag::run();
    match resolve(cfg) {
        Ok(k) => info.backend = Some(k),
        Err(e) => info.backend_error = Some(format!("{e:#}")),
    }
    match info.backend {
        #[cfg(target_os = "linux")]
        Some(Kind::Gsr) => {
            info.codecs = gsr::codecs();
            info.captures = gsr::captures();
            (info.outputs, info.inputs) = gsr::audio_devices();
            info.apps = Some(gsr::audio_apps());
            info.nvidia = gsr::is_nvidia();
        }
        _ if info.ffmpeg_found => {
            info.codecs = ffmpeg::encoders().iter().map(|e| Choice::new(e.clone(), ffmpeg::encoder_label(e))).collect();
            info.captures = ffmpeg::captures();
            info.nvidia = ffmpeg::encoders().iter().any(|e| e.ends_with("_nvenc"));
            (info.outputs, info.inputs) = ffmpeg::audio_devices();
            #[cfg(windows)]
            {
                info.apps = Some(wasapi_apps::audio_apps());
            }
        }
        _ => {}
    }
    info
}
