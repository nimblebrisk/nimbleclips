//! The engine thread owns the capture backend and executes commands from the UI,
//! global hotkeys and the CLI. It runs independently of the window, so hotkeys keep
//! working while the window is minimized.

use crate::config::Config;
use crate::library::{self, MediaKind};
use crate::recorder::{self, Recorder};
use crate::{appinfo, util};
use eframe::egui;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    /// Seconds; 0 = default clip length.
    SaveClip(u32),
    Screenshot,
    ToggleRecording,
    /// Flip the microphone-muted setting.
    ToggleMic,
    StartBuffer,
    StopBuffer,
    /// Restart the backend with the current config.
    Restart,
    Show,
    Ping,
    Quit,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub running: bool,
    pub starting: bool,
    pub recording_since: Option<Instant>,
    pub description: String,
    pub error: Option<String>,
}

pub enum Event {
    Saved { path: PathBuf, kind: MediaKind },
    ShareUploadFinished { path: PathBuf, destination: crate::catbox::Destination, result: Result<String, String> },
    Error(String),
    Show,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub label: String,
    pub progress: f32,
    pub done: bool,
    pub result: Option<Result<PathBuf, String>>,
}

pub struct Shared {
    pub status: Mutex<Status>,
    pub events: Mutex<Vec<Event>>,
    pub log: Mutex<VecDeque<String>>,
    pub backend_log: Mutex<String>,
    pub config: Mutex<Config>,
    pub library: Mutex<library::Db>,
    pub library_dirty: AtomicBool,
    pub jobs: Mutex<Vec<Job>>,
    /// The open window, if any. Everything here keeps running without one.
    pub ctx: Mutex<Option<egui::Context>>,
    /// Someone (tray, `nimbleclips show`) wants the window.
    pub open_requested: AtomicBool,
    /// The user quit for good (tray menu or settings).
    pub quit: AtomicBool,
    /// The window was closed but the app stays in the tray.
    pub to_tray: AtomicBool,
    pub update: Mutex<crate::update::State>,
    /// Where the drive is nearly full, and how much room is left.
    pub low_disk: Mutex<Option<(PathBuf, u64)>>,
}

impl Shared {
    pub fn new(config: Config) -> Shared {
        Shared {
            status: Default::default(),
            events: Default::default(),
            log: Default::default(),
            backend_log: Default::default(),
            config: Mutex::new(config),
            library: Mutex::new(library::Db::load()),
            library_dirty: AtomicBool::new(true),
            jobs: Default::default(),
            ctx: Default::default(),
            open_requested: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            to_tray: AtomicBool::new(false),
            update: Default::default(),
            low_disk: Default::default(),
        }
    }

    pub fn repaint(&self) {
        if let Some(c) = self.ctx.lock().unwrap().as_ref() {
            c.request_repaint();
        }
    }

    pub fn ctx(&self) -> Option<egui::Context> {
        self.ctx.lock().unwrap().clone()
    }

    /// Ask for the window: opens it if it was closed, otherwise brings it forward.
    pub fn request_open(&self) {
        self.open_requested.store(true, Ordering::Relaxed);
        self.event(Event::Show);
    }

    pub fn request_quit(&self) {
        self.quit.store(true, Ordering::Relaxed);
        self.repaint();
    }

    pub fn log(&self, msg: impl Into<String>) {
        let msg = msg.into();
        eprintln!("{msg}");
        let mut l = self.log.lock().unwrap();
        if l.len() > 500 {
            l.pop_front();
        }
        l.push_back(format!("[{}] {msg}", chrono::Local::now().format("%H:%M:%S")));
        drop(l);
        self.repaint();
    }

    pub fn event(&self, e: Event) {
        self.events.lock().unwrap().push(e);
        self.repaint();
    }

    pub fn error(&self, msg: impl Into<String>) {
        let msg = msg.into();
        self.log(format!("ERROR: {msg}"));
        if self.config.lock().unwrap().notifications {
            util::notify("NimbleClips", msg.lines().next().unwrap_or(""));
        }
        self.event(Event::Error(msg));
    }

    pub fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    fn set_status(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
        self.repaint();
    }
}

struct Engine {
    shared: Arc<Shared>,
    rec: Option<Box<dyn Recorder>>,
    /// The user wants the buffer on (so restart it if it crashes).
    wanted: bool,
    failures: Vec<Instant>,
    retry_at: Option<Instant>,
    last_disk_check: Option<Instant>,
    disk_warned: bool,
}

/// The emptiest of these places, if it is below `limit` bytes.
fn low_space(places: &[(PathBuf, u64)], limit: u64) -> Option<(PathBuf, u64)> {
    places.iter().filter(|(_, free)| *free < limit).min_by_key(|(_, free)| *free).cloned()
}

/// Identical actions closer together than this count as one press.
const REPEAT_WINDOW: Duration = Duration::from_millis(700);

pub fn spawn(shared: Arc<Shared>, rx: Receiver<Cmd>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut e = Engine {
            shared,
            rec: None,
            wanted: false,
            failures: Vec::new(),
            retry_at: None,
            last_disk_check: None,
            disk_warned: false,
        };
        if e.shared.config().start_buffer_on_launch {
            e.start();
        }
        let mut last: Option<(Cmd, Instant)> = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(cmd) => {
                    let action = matches!(cmd, Cmd::SaveClip(_) | Cmd::Screenshot | Cmd::ToggleRecording);
                    let repeat = last.as_ref().is_some_and(|(c, t)| *c == cmd && t.elapsed() < REPEAT_WINDOW);
                    if !(action && repeat) {
                        last = Some((cmd.clone(), Instant::now()));
                        e.handle(cmd);
                    }
                }
                Err(RecvTimeoutError::Timeout) => e.tick(),
            }
        }
        e.stop();
    })
}

impl Engine {
    fn staging(cfg: &Config) -> PathBuf {
        cfg.output_dir.join(".staging")
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::SaveClip(secs) => self.save_clip(secs),
            Cmd::Screenshot => self.screenshot(),
            Cmd::ToggleRecording => self.toggle_recording(),
            Cmd::ToggleMic => self.toggle_mic(),
            Cmd::StartBuffer | Cmd::Restart => {
                self.failures.clear();
                self.start();
            }
            Cmd::StopBuffer => {
                self.wanted = false;
                self.stop();
            }
            Cmd::Show => self.shared.request_open(),
            Cmd::Ping | Cmd::Quit => {}
        }
    }

    fn start(&mut self) {
        self.stop();
        self.wanted = true;
        self.retry_at = None;
        let cfg = self.shared.config();
        self.shared.set_status(|s| {
            s.starting = true;
            s.error = None;
        });
        self.shared.log("Starting replay buffer…");
        match recorder::start(&cfg, &Self::staging(&cfg)) {
            Ok(r) => {
                let desc = r.describe();
                self.shared.log(format!("Replay buffer running: {desc}"));
                self.rec = Some(r);
                self.shared.set_status(|s| {
                    s.running = true;
                    s.starting = false;
                    s.description = desc;
                });
            }
            Err(e) => {
                let msg = format!("{e:#}");
                self.shared.error(format!("Could not start the replay buffer: {msg}"));
                self.shared.set_status(|s| {
                    s.running = false;
                    s.starting = false;
                    s.error = Some(msg);
                });
                self.wanted = false;
            }
        }
    }

    fn stop(&mut self) {
        let Some(mut rec) = self.rec.take() else { return };
        if self.shared.status.lock().unwrap().recording_since.is_some() {
            let cfg = self.shared.config();
            match rec.stop_recording(&Self::staging(&cfg)) {
                Ok(p) => {
                    let _ = library::finalize(&self.shared, &p, MediaKind::Recording, "Recording".into());
                }
                Err(e) => self.shared.error(format!("Saving the recording failed: {e:#}")),
            }
        }
        rec.shutdown();
        self.shared.set_status(|s| {
            s.running = false;
            s.recording_since = None;
        });
        self.shared.log("Replay buffer stopped.");
    }

    /// Warn before the drive fills up, while there is still time to do something about it.
    fn check_disk(&mut self) {
        if self.last_disk_check.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        self.last_disk_check = Some(Instant::now());
        let cfg = self.shared.config();
        let limit = (cfg.low_disk_gb.max(0.0) as f64 * 1e9) as u64;
        let mut places = vec![cfg.output_dir.clone()];
        if self.rec.is_some() && !cfg.buffer_in_ram {
            places.push(util::buffer_dir(false));
        }
        let free: Vec<(PathBuf, u64)> =
            places.into_iter().filter_map(|p| util::free_space(&p).map(|f| (p, f))).collect();
        let low = if limit == 0 { None } else { low_space(&free, limit) };
        match &low {
            Some((path, bytes)) if !self.disk_warned => {
                self.disk_warned = true;
                let text = format!("Only {} left on the drive for {}.", util::human_size(*bytes), path.display());
                self.shared.log(text.clone());
                if cfg.notifications {
                    util::notify("Low disk space", &text);
                }
            }
            None => self.disk_warned = false,
            _ => {}
        }
        *self.shared.low_disk.lock().unwrap() = low;
        self.shared.repaint();
    }

    fn tick(&mut self) {
        self.check_disk();
        if let Some(rec) = &mut self.rec {
            *self.shared.backend_log.lock().unwrap() = rec.log_tail();
            let health = rec.health();
            let said = rec.notices();
            // Game capture changes what it says as games open and close.
            let desc = rec.describe();
            let changed = {
                let mut status = self.shared.status.lock().unwrap();
                let changed = status.description != desc;
                status.description.clone_from(&desc);
                changed
            };
            if changed {
                self.shared.log(desc);
            }
            if !said.is_empty() {
                let notify = self.shared.config().notifications;
                for text in said {
                    self.shared.log(text.clone());
                    if notify {
                        util::notify("NimbleClips", &text);
                    }
                }
            }
            if let Err(e) = health {
                let msg = format!("{e:#}");
                self.rec = None;
                self.shared.set_status(|s| {
                    s.running = false;
                    s.recording_since = None;
                    s.error = Some(msg.clone());
                });
                self.shared.error(format!("The replay buffer stopped unexpectedly: {msg}"));
                // Retry a few times, then give up so a broken setup doesn't loop forever.
                self.failures.retain(|t| t.elapsed() < Duration::from_secs(120));
                self.failures.push(Instant::now());
                if self.wanted && self.failures.len() <= 3 {
                    self.retry_at = Some(Instant::now() + Duration::from_secs(3));
                }
            }
        }
        if self.retry_at.is_some_and(|t| Instant::now() >= t) {
            self.start();
        }
    }

    fn require(&mut self) -> Option<&mut Box<dyn Recorder>> {
        if self.rec.is_none() {
            self.shared.error("The replay buffer isn't running. Start it first.");
        }
        self.rec.as_mut()
    }

    fn save_clip(&mut self, secs: u32) {
        let cfg = self.shared.config();
        let staging = Self::staging(&cfg);
        let Some(rec) = self.require() else { return };
        let game = rec.game().unwrap_or_else(appinfo::focused_app);
        // A hotkey with its own length wins; otherwise the game's, then the usual one.
        let secs = if secs == 0 { cfg.clip_seconds_for(&game) } else { secs };
        let t = Instant::now();
        match rec.save_clip(secs, &staging) {
            Ok(raw) => {
                self.shared.log(format!("Saved {secs} s clip of {game} in {:.1} s", t.elapsed().as_secs_f32()));
                let shared = self.shared.clone();
                let process = cfg.mic_muted || cfg.noise_suppression;
                std::thread::spawn(move || {
                    if process {
                        library::spawn_save_processed(
                            shared,
                            raw,
                            MediaKind::Clip,
                            game,
                            cfg.mic_muted,
                            cfg.noise_suppression,
                        );
                    } else if let Err(e) = library::finalize(&shared, &raw, MediaKind::Clip, game) {
                        shared.error(format!("Could not store the clip: {e:#}"));
                    }
                });
            }
            Err(e) => self.shared.error(format!("Saving the clip failed: {e:#}")),
        }
    }

    fn screenshot(&mut self) {
        let cfg = self.shared.config();
        let staging = Self::staging(&cfg);
        let Some(rec) = self.require() else { return };
        let game = rec.game().unwrap_or_else(appinfo::focused_app);
        match rec.screenshot(&staging) {
            Ok(raw) => {
                if let Err(e) = library::finalize(&self.shared, &raw, MediaKind::Screenshot, game) {
                    self.shared.error(format!("Could not store the screenshot: {e:#}"));
                }
            }
            Err(e) => self.shared.error(format!("Screenshot failed: {e:#}")),
        }
    }

    fn toggle_recording(&mut self) {
        let cfg = self.shared.config();
        let staging = Self::staging(&cfg);
        let recording = self.shared.status.lock().unwrap().recording_since.is_some();
        let Some(rec) = self.require() else { return };
        let game = rec.game().unwrap_or_else(appinfo::focused_app);
        if recording {
            let r = rec.stop_recording(&staging);
            self.shared.set_status(|s| s.recording_since = None);
            match r {
                Ok(raw) => {
                    self.shared.log("Recording stopped.");
                    let shared = self.shared.clone();
                    let process = cfg.mic_muted || cfg.noise_suppression;
                    std::thread::spawn(move || {
                        if process {
                            library::spawn_save_processed(
                                shared,
                                raw,
                                MediaKind::Recording,
                                game,
                                cfg.mic_muted,
                                cfg.noise_suppression,
                            );
                        } else if let Err(e) = library::finalize(&shared, &raw, MediaKind::Recording, game) {
                            shared.error(format!("Could not store the recording: {e:#}"));
                        }
                    });
                }
                Err(e) => self.shared.error(format!("Stopping the recording failed: {e:#}")),
            }
        } else {
            match rec.start_recording(&staging) {
                Ok(()) => {
                    self.shared.log("Recording started.");
                    crate::sound::play_if(&cfg, crate::sound::Sound::RecordStart);
                    self.shared.set_status(|s| s.recording_since = Some(Instant::now()));
                    if cfg.notifications {
                        util::notify("Recording started", "Press the record hotkey again to stop.");
                    }
                }
                Err(e) => self.shared.error(format!("Starting the recording failed: {e:#}")),
            }
        }
    }

    /// Flip the microphone-muted setting and persist it. The effect applies to clips
    /// and recordings saved from now on (the mic track is silenced at save time).
    fn toggle_mic(&mut self) {
        let mut cfg = self.shared.config.lock().unwrap().clone();
        cfg.mic_muted = !cfg.mic_muted;
        let on = cfg.mic_muted;
        if let Err(e) = cfg.save() {
            self.shared.error(format!("Could not save the microphone setting: {e:#}"));
            return;
        }
        *self.shared.config.lock().unwrap() = cfg.clone();
        let text = if on { "Microphone muted" } else { "Microphone on" };
        self.shared.log(text.to_string());
        if cfg.notifications {
            util::notify("NimbleClips", text);
        }
        self.shared.repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_fullest_drive() {
        let places = [
            (PathBuf::from("/a"), 9_000_000_000),
            (PathBuf::from("/b"), 2_000_000_000),
            (PathBuf::from("/c"), 1_000_000_000),
        ];
        assert_eq!(low_space(&places, 5_000_000_000).unwrap().0, PathBuf::from("/c"));
        assert!(low_space(&places, 500_000_000).is_none());
        assert!(low_space(&[], 5).is_none());
    }

    #[test]
    fn reads_free_space() {
        assert!(util::free_space(&std::env::temp_dir()).is_some_and(|b| b > 0));
        // A folder that doesn't exist yet is measured through its parent.
        assert!(util::free_space(&std::env::temp_dir().join("nimbleclips-nope/deeper")).is_some());
    }
}

pub fn mark_library_dirty(shared: &Shared) {
    shared.library_dirty.store(true, Ordering::Relaxed);
    shared.repaint();
}
