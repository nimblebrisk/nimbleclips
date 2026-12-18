//! Recording only a game's window: finding it (Windows), and a recorder that waits for
//! a game to open and follows it until it closes.

use super::{Recorder, ffmpeg::FfmpegRec};
use crate::config::Config;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Capture source that detects a fullscreen game by itself.
pub const AUTO: &str = "game";
/// Prefix of a capture source naming a program, e.g. "app:GeometryDash.exe".
pub const APP: &str = "app:";

pub fn is_game_source(source: &str) -> bool {
    source == AUTO || source.starts_with(APP)
}

#[derive(Clone, Debug)]
pub struct Target {
    /// Window handle.
    pub id: u64,
    pub name: String,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub width: u32,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub height: u32,
}

/// Programs that are often fullscreen but aren't games.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_not_a_game(exe: &str) -> bool {
    const OTHERS: &[&str] = &[
        "explorer",
        "nimbleclips",
        "chrome",
        "firefox",
        "msedge",
        "opera",
        "brave",
        "vivaldi",
        "discord",
        "vlc",
        "mpv",
        "obs64",
        "searchhost",
        "shellexperiencehost",
        "startmenuexperiencehost",
        "applicationframehost",
        "lockapp",
        "textinputhost",
        "powerpnt",
        "code",
        "steamwebhelper",
    ];
    let stem = exe.to_ascii_lowercase();
    OTHERS.contains(&stem.strip_suffix(".exe").unwrap_or(&stem))
}

pub struct GameRec {
    cfg: Config,
    staging: PathBuf,
    /// Kept after the game closes, so its last moments can still be saved.
    rec: Option<FfmpegRec>,
    /// The window being captured right now.
    target: Option<Target>,
    recording: bool,
    said: Vec<String>,
}

impl GameRec {
    pub fn new(cfg: &Config, staging: &Path) -> GameRec {
        GameRec {
            cfg: cfg.clone(),
            staging: staging.into(),
            rec: None,
            target: None,
            recording: false,
            said: Vec::new(),
        }
    }

    fn rec(&mut self) -> Result<&mut FfmpegRec> {
        self.rec.as_mut().context("no game has been recorded yet")
    }
}

impl Recorder for GameRec {
    fn describe(&self) -> String {
        match (&self.target, &self.rec) {
            (Some(t), Some(r)) => format!("{} · {}", t.name, r.describe()),
            _ => match self.cfg.capture_source.strip_prefix(APP) {
                Some(app) => format!("Waiting for {app} to open"),
                None => "Waiting for a fullscreen game".into(),
            },
        }
    }

    fn game(&self) -> Option<String> {
        // Also after it closed: the clip being saved still shows it.
        self.rec.as_ref().and_then(|r| r.game.clone())
    }

    fn save_clip(&mut self, seconds: u32, staging: &Path) -> Result<PathBuf> {
        self.rec()?.save_clip(seconds, staging)
    }

    fn screenshot(&mut self, staging: &Path) -> Result<PathBuf> {
        self.rec()?.screenshot(staging)
    }

    fn start_recording(&mut self, staging: &Path) -> Result<()> {
        self.target.as_ref().context("no game is open")?;
        self.rec()?.start_recording(staging)?;
        self.recording = true;
        Ok(())
    }

    fn stop_recording(&mut self, staging: &Path) -> Result<PathBuf> {
        self.recording = false;
        self.rec()?.stop_recording(staging)
    }

    /// Called twice a second: this is where games are noticed opening and closing.
    fn health(&mut self) -> Result<()> {
        if let Some(t) = &self.target {
            let open = window::alive(t.id);
            let died = self.rec.as_mut().map(|r| r.health());
            match died {
                // The capture failed although the game is still there.
                Some(Err(e)) if open => {
                    // A closing game can end the capture a moment before its window goes.
                    std::thread::sleep(Duration::from_millis(500));
                    if window::alive(t.id) {
                        return Err(e);
                    }
                }
                _ if open => return Ok(()),
                _ => {}
            }
            if let Some(r) = &mut self.rec {
                r.halt();
            }
            if let Some(t) = self.target.take() {
                self.said.push(format!("{} closed. Its last moments can still be saved.", t.name));
            }
        }
        // Starting a new capture would throw away the unfinished recording.
        if self.recording {
            return Ok(());
        }
        if let Some(t) = window::find(&self.cfg.capture_source) {
            let started = Instant::now();
            if let Some(mut old) = self.rec.take() {
                old.shutdown();
            }
            self.rec = Some(FfmpegRec::start(&self.cfg.for_game(&t.name), &self.staging, Some(&t))?);
            eprintln!("capturing {} after {:?}", t.name, started.elapsed());
            self.said.push(format!("Recording {}", t.name));
            self.target = Some(t);
        }
        Ok(())
    }

    fn notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.said)
    }

    fn log_tail(&self) -> String {
        self.rec.as_ref().map(|r| r.log_tail()).unwrap_or_default()
    }

    fn shutdown(&mut self) {
        if let Some(mut r) = self.rec.take() {
            r.shutdown();
        }
        self.target = None;
    }
}

#[cfg(not(windows))]
pub mod window {
    use super::Target;
    pub fn find(_source: &str) -> Option<Target> {
        None
    }
    pub fn alive(_id: u64) -> bool {
        false
    }
}

#[cfg(windows)]
pub mod window {
    use super::{APP, AUTO, Target, is_not_a_game};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
        MonitorFromWindow,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW, IsIconic, IsWindow,
        IsWindowVisible,
    };
    use windows_sys::core::BOOL;

    pub fn alive(id: u64) -> bool {
        let hwnd = id as usize as HWND;
        unsafe { IsWindow(hwnd) != 0 && IsWindowVisible(hwnd) != 0 }
    }

    fn monitor_rect(monitor: HMONITOR) -> Option<RECT> {
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        (unsafe { GetMonitorInfoW(monitor, &mut info) } != 0).then_some(info.rcMonitor)
    }

    /// The main display: its handle and size.
    pub fn primary_monitor() -> (u64, Option<(u32, u32)>) {
        let m = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let size = monitor_rect(m).map(|r| ((r.right - r.left) as u32, (r.bottom - r.top) as u32));
        (m as usize as u64, size)
    }

    fn target(hwnd: HWND, exe: &str) -> Option<Target> {
        let mut r: RECT = unsafe { std::mem::zeroed() };
        if unsafe { IsIconic(hwnd) != 0 || GetClientRect(hwnd, &mut r) == 0 } {
            return None;
        }
        let (width, height) = ((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32);
        // Splash screens and hidden helper windows are too small to be the game.
        if width < 320 || height < 200 {
            return None;
        }
        let name = exe.strip_suffix(".exe").unwrap_or(exe).to_string();
        Some(Target { id: hwnd as usize as u64, name, width, height })
    }

    /// Visible windows with a title, and the program each belongs to.
    fn windows() -> Vec<(HWND, String)> {
        unsafe extern "system" fn each(hwnd: HWND, list: LPARAM) -> BOOL {
            unsafe {
                if IsWindowVisible(hwnd) != 0 && GetWindowTextLengthW(hwnd) > 0 {
                    if let Some(exe) = crate::appinfo::exe_of(hwnd) {
                        (*(list as *mut Vec<(HWND, String)>)).push((hwnd, exe));
                    }
                }
            }
            1
        }
        let mut list: Vec<(HWND, String)> = Vec::new();
        unsafe { EnumWindows(Some(each), &mut list as *mut _ as LPARAM) };
        list
    }

    /// Programs with a window open, for picking one in the settings.
    pub fn open_programs() -> Vec<String> {
        let mut names: Vec<String> = windows()
            .into_iter()
            .filter(|(w, exe)| !is_not_a_game(exe) && target(*w, exe).is_some())
            .map(|(_, exe)| exe)
            .collect();
        names.sort_by_key(|n| n.to_ascii_lowercase());
        names.dedup();
        names
    }

    pub fn find(source: &str) -> Option<Target> {
        if let Some(app) = source.strip_prefix(APP) {
            return windows()
                .into_iter()
                .filter(|(_, exe)| exe.eq_ignore_ascii_case(app))
                .filter_map(|(w, exe)| target(w, &exe))
                .max_by_key(|t| t.width as u64 * t.height as u64);
        }
        if source != AUTO {
            return None;
        }
        // Whatever is in front and covers a whole display.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return None;
        }
        let exe = crate::appinfo::exe_of(hwnd).filter(|e| !is_not_a_game(e))?;
        let mut w: RECT = unsafe { std::mem::zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut w) } == 0 {
            return None;
        }
        let m = monitor_rect(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })?;
        let fullscreen = w.left <= m.left && w.top <= m.top && w.right >= m.right && w.bottom >= m.bottom;
        if fullscreen { target(hwnd, &exe) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources() {
        assert!(is_game_source("game") && is_game_source("app:cs2.exe"));
        assert!(!is_game_source("") && !is_game_source("1"));
        assert!(is_not_a_game("Chrome.exe") && !is_not_a_game("GeometryDash.exe"));
    }

    #[test]
    fn waits_without_a_game() {
        let cfg = Config { capture_source: "app:nothing-runs-this.exe".into(), ..Default::default() };
        let mut r = GameRec::new(&cfg, Path::new("unused"));
        r.health().unwrap();
        assert_eq!(r.describe(), "Waiting for nothing-runs-this.exe to open");
        assert!(r.save_clip(30, Path::new("unused")).is_err());
        assert!(r.start_recording(Path::new("unused")).is_err());
    }
}
