//! Capture backends. Each keeps a rolling replay buffer and can cut clips from it.

use crate::config::{Backend, Config};
use crate::util;
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

pub mod ffmpeg;
#[cfg(target_os = "linux")]
pub mod gsr;
#[cfg(windows)]
pub mod wasapi;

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
    fn shutdown(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gsr,
    Ffmpeg,
}

pub fn gsr_available() -> bool {
    cfg!(target_os = "linux") && util::has_tool("gpu-screen-recorder", "--version")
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
                bail!("ffmpeg was not found. {}", ffmpeg_install_hint());
            }
            Ok(Box::new(ffmpeg::FfmpegRec::start(cfg, staging)?))
        }
    }
}

pub fn ffmpeg_install_hint() -> &'static str {
    if cfg!(windows) {
        "Install it with `winget install Gyan.FFmpeg`, or put ffmpeg.exe next to nimbleclips.exe."
    } else {
        "Install the ffmpeg package from your distro."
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
    pub codecs: Vec<Choice>,
    pub captures: Vec<Choice>,
    pub outputs: Vec<Choice>,
    pub inputs: Vec<Choice>,
}

/// Slow (probes encoders): run on a background thread.
pub fn gather(cfg: &Config) -> SysInfo {
    let mut info = SysInfo { ffmpeg_found: util::has_tool("ffmpeg", "-version"), ..Default::default() };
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
        }
        _ if info.ffmpeg_found => {
            info.codecs = ffmpeg::encoders().iter().map(|e| Choice::new(e.clone(), ffmpeg::encoder_label(e))).collect();
            info.captures = ffmpeg::captures();
            (info.outputs, info.inputs) = ffmpeg::audio_devices();
        }
        _ => {}
    }
    info
}
