//! The window: status bar and controls, clip library with a trim/compress editor,
//! settings, and a log.

use crate::config::{
    Action, AudioCodec, Backend, Bind, Config, Container, GameProfile, NvencMultipass, NvencPreset, QualityPreset,
    RateControl, Resolution, WindowsCapture, fmt_secs,
};
use crate::diag::Level;
use crate::engine::{Cmd, Event, Shared, Status};
use crate::hotkey::{Hotkey, Hotkeys, Mode};
use crate::library::{self, Entry, MediaKind};
use crate::player::Player;
use crate::recorder::{self, Choice, SysInfo};
use crate::theme::{self, GREEN, Icon, MUTED, MenuButton, RED, STRONG, YELLOW};
use crate::timeline::{self, Grab, Waveforms};
use crate::tray::Tray;
use crate::util::{self, MediaInfo};
use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle, Vec2};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

const CARD_W: f32 = 232.0;
const LIBRARY_SIDEBAR_WIDTH: f32 = 192.0;
const LIBRARY_SIDEBAR_BREAKPOINT: f32 = 990.0;
const SETTINGS_SIDEBAR_WIDTH: f32 = 188.0;
/// The narrowest the clip editor gets.
const EDITOR_MIN: f32 = 250.0;
/// Limits of the interface size setting.
const UI_SCALE_MIN: f32 = 0.75;
const UI_SCALE_MAX: f32 = 2.5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Library,
    Settings,
    Log,
}

impl Tab {
    const ALL: [(Self, &str, Icon); 3] = [
        (Self::Library, "Library", Icon::Library),
        (Self::Settings, "Settings", Icon::Settings),
        (Self::Log, "Log", Icon::Log),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    General,
    Recording,
    Audio,
    Games,
    Hotkeys,
    Storage,
    Check,
}

impl Page {
    const ALL: [(Page, &str, &str); 7] = [
        (Page::General, "General", "How NimbleClips looks and behaves"),
        (Page::Recording, "Recording", "Clip length, picture quality and what gets captured"),
        (Page::Audio, "Audio", "What you hear in your clips"),
        (Page::Games, "Games", "Settings that change with the game"),
        (Page::Hotkeys, "Hotkeys", "Keys that work while you play"),
        (Page::Storage, "Storage", "Where clips go and how much room they may use"),
        (Page::Check, "System check", "Whether everything needed for recording is installed"),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Clips,
    Recordings,
    Screenshots,
    Favorites,
}

impl Filter {
    const ALL: [(Self, &str); 5] = [
        (Self::All, "Everything"),
        (Self::Clips, "Clips"),
        (Self::Recordings, "Recordings"),
        (Self::Screenshots, "Screenshots"),
        (Self::Favorites, "Favorites"),
    ];

    fn label(self) -> &'static str {
        Self::ALL[self as usize].1
    }
}

#[derive(Default)]
struct LibrarySummary {
    counts: [usize; Filter::ALL.len()],
    games: Vec<(String, usize)>,
    size: u64,
}

impl LibrarySummary {
    fn from_entries(entries: &[Entry]) -> Self {
        let mut summary = Self::default();
        let mut games = HashMap::new();
        summary.counts[Filter::All as usize] = entries.len();
        for entry in entries {
            let kind = match entry.kind {
                MediaKind::Clip => Filter::Clips,
                MediaKind::Recording => Filter::Recordings,
                MediaKind::Screenshot => Filter::Screenshots,
            };
            summary.counts[kind as usize] += 1;
            summary.counts[Filter::Favorites as usize] += usize::from(entry.favorite);
            summary.size += entry.size;
            if !entry.game.is_empty() {
                *games.entry(entry.game.as_str()).or_insert(0) += 1;
            }
        }
        summary.games = games.into_iter().map(|(name, count)| (name.to_owned(), count)).collect();
        summary.games.sort_by_cached_key(|(name, _)| (name.to_lowercase(), name.clone()));
        summary
    }
}

struct FilteredLibrary {
    kind: Filter,
    game: Option<String>,
    search: String,
    entries: Rc<[Entry]>,
}

enum Thumb {
    Loading,
    Ready(TextureHandle),
    Failed,
}

type ImageSlot = Arc<Mutex<Vec<(PathBuf, Option<ColorImage>, Option<f64>)>>>;

struct Editor {
    path: PathBuf,
    /// To notice when the file has been replaced.
    bytes: u64,
    kind: MediaKind,
    info: Option<MediaInfo>,
    start: f64,
    end: f64,
    /// Visible part of the clip on the timeline, in seconds; `None` means the whole clip.
    window: Option<(f64, f64)>,
    precise: bool,
    target_mb: f64,
    keep_tracks: bool,
    rename: String,
    confirm_delete: bool,
    confirm_replace: bool,
    preview: Option<TextureHandle>,
    full_image: Option<TextureHandle>,
    /// Frame time we want to show, and when it was requested (debounce).
    wanted: Option<(f64, Instant)>,
    /// None for screenshots and unreadable files.
    player: Option<Player>,
    /// The picture the player is showing.
    frame: Option<TextureHandle>,
    /// A position to show once the previous one has arrived.
    scrub: Option<f64>,
    /// Carry on playing after the position slider is let go.
    resume: bool,
    waveforms: Waveforms,
    /// What a press on the timeline took hold of.
    grab: Option<Grab>,
    /// A volume changed while playing; restart once the slider is released.
    volume_changed: bool,
    track_names: Vec<String>,
}

/// An audio file the user picked, waiting to be trimmed into the notification sound.
#[derive(Clone)]
struct SoundTrim {
    src: PathBuf,
    duration: f64,
    peaks: Vec<f32>,
    loading: bool,
    /// Visible part of the file on the waveform, in seconds; `None` means the whole file.
    window: Option<(f64, f64)>,
    start: f64,
    end: f64,
}

enum SoundDrag {
    Start(f64),
    End(f64),
    Move { press_t: f64, offset: f64 },
    New(f64),
}

struct SoundDragState {
    kind: SoundDrag,
    accum: f32,
}

pub struct NimbleClipsApp {
    shared: Arc<Shared>,
    tx: Sender<Cmd>,
    /// Owned by main, so hotkeys and the tray outlive the window.
    hotkeys: Rc<RefCell<Hotkeys>>,
    tray: Option<Rc<Tray>>,
    last_tray_refresh: Instant,

    tab: Tab,
    page: Page,
    filter: Filter,
    game: Option<String>,
    search: String,
    entries: Vec<Entry>,
    library_summary: LibrarySummary,
    filtered_library: Option<FilteredLibrary>,
    last_scan: Option<Instant>,
    thumbs: HashMap<PathBuf, Thumb>,
    thumb_tx: Sender<PathBuf>,
    thumb_done: ImageSlot,
    preview_done: Arc<Mutex<Option<(PathBuf, ColorImage)>>>,
    preview_busy: Arc<AtomicBool>,
    editor: Option<Editor>,

    cfg: Config,
    sysinfo: Arc<Mutex<Option<SysInfo>>>,
    capture_bind: Option<usize>,
    /// Text box for adding an app that isn't playing anything right now.
    new_app: String,
    new_game: String,
    #[cfg(target_os = "linux")]
    access_busy: Arc<AtomicBool>,
    /// (was it a grant, outcome) of the last keyboard-access change.
    #[cfg(target_os = "linux")]
    access_result: Arc<Mutex<Option<(bool, Result<(), String>)>>>,
    toasts: Vec<(String, bool, Instant)>,
    uploading: Arc<Mutex<HashSet<PathBuf>>>,
    update_requested: bool,
    /// Clips ticked in the grid, and where a Shift-click range starts.
    picked: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    confirm_bulk_delete: bool,
    bulk_game: String,
    /// The clip view fills the window instead of sharing it with the grid.
    expanded: bool,
    first_frame: bool,
    start_minimized: bool,
    /// Pending notification-sound trim, shown as a small modal.
    sound_trim: Option<SoundTrim>,
    sound_decode: Option<Receiver<Result<SoundTrim, String>>>,
    sound_drag: Option<SoundDragState>,
}

impl NimbleClipsApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Arc<Shared>,
        tx: Sender<Cmd>,
        hotkeys: Rc<RefCell<Hotkeys>>,
        tray: Option<Rc<Tray>>,
        minimized: bool,
    ) -> Self {
        *shared.ctx.lock().unwrap() = Some(cc.egui_ctx.clone());
        theme::apply(&cc.egui_ctx);
        let cfg = shared.config();
        theme::set_theme(
            &cc.egui_ctx,
            theme::Theme { accent: Color32::from_rgb(cfg.accent_color[0], cfg.accent_color[1], cfg.accent_color[2]) },
        );
        cc.egui_ctx.set_zoom_factor(cfg.ui_scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX));

        // Thumbnail workers.
        let (thumb_tx, thumb_rx) = std::sync::mpsc::channel::<PathBuf>();
        let thumb_rx = Arc::new(Mutex::new(thumb_rx));
        let thumb_done: ImageSlot = Default::default();
        for _ in 0..2 {
            let rx = thumb_rx.clone();
            let done = thumb_done.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || thumb_worker(rx, done, ctx));
        }

        let app = NimbleClipsApp {
            start_minimized: minimized || cfg.start_minimized,
            shared,
            tx,
            hotkeys,
            tray,
            last_tray_refresh: Instant::now(),
            tab: Tab::Library,
            page: Page::General,
            filter: Filter::All,
            game: None,
            search: String::new(),
            entries: Vec::new(),
            library_summary: LibrarySummary::default(),
            filtered_library: None,
            last_scan: None,
            thumbs: HashMap::new(),
            thumb_tx,
            thumb_done,
            preview_done: Default::default(),
            preview_busy: Default::default(),
            editor: None,
            cfg,
            sysinfo: Default::default(),
            capture_bind: None,
            new_app: String::new(),
            new_game: String::new(),
            #[cfg(target_os = "linux")]
            access_busy: Default::default(),
            #[cfg(target_os = "linux")]
            access_result: Default::default(),
            toasts: Vec::new(),
            uploading: Default::default(),
            update_requested: false,
            picked: HashSet::new(),
            anchor: None,
            confirm_bulk_delete: false,
            bulk_game: String::new(),
            expanded: false,
            first_frame: true,
            sound_trim: None,
            sound_decode: None,
            sound_drag: None,
        };
        app.refresh_sysinfo();
        app
    }

    fn refresh_sysinfo(&self) {
        let slot = self.sysinfo.clone();
        let cfg = self.shared.config();
        let ctx = self.shared.ctx();
        *slot.lock().unwrap() = None;
        std::thread::spawn(move || {
            let info = recorder::gather(&cfg);
            *slot.lock().unwrap() = Some(info);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn toast(&mut self, msg: impl Into<String>, error: bool) {
        self.toasts.push((msg.into(), error, Instant::now()));
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    // ------------------------------------------------------------ banners

    /// Low disk space, and a new version.
    fn notice_banners(&mut self, ui: &mut egui::Ui) {
        let low = self.shared.low_disk.lock().unwrap().clone();
        if let Some((path, bytes)) = low {
            let color = if bytes < 1_000_000_000 { RED } else { YELLOW };
            egui::Panel::top("low_disk").frame(theme::banner(color)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        color,
                        format!("Only {} left on the drive for {}.", util::human_size(bytes), path.display()),
                    );
                    if ui.button("Storage settings").clicked() {
                        self.tab = Tab::Settings;
                        self.page = Page::Storage;
                    }
                });
            });
        }
        let state = self.shared.update.lock().unwrap().clone();
        if let crate::update::State::Available(update) = state {
            let mut seen = crate::update::load_seen();
            if seen.dismissed != update.version {
                egui::Panel::top("update").frame(theme::banner(theme::accent(ui))).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let kind = if update.prerelease { "pre-release " } else { "" };
                        ui.colored_label(STRONG, format!("NimbleClips {kind}{} is available.", update.version));
                        if ui.add(theme::primary("See what's new")).clicked() {
                            util::open_url(&update.url);
                        }
                        if ui.button("Not now").clicked() {
                            seen.dismissed = update.version.clone();
                            crate::update::save_seen(&seen);
                        }
                    });
                });
            }
        }
    }

    // ------------------------------------------------------------ closing

    /// Closing the window keeps NimbleClips in the tray, when there is one.
    fn window_closing(&mut self, ctx: &egui::Context) {
        if self.shared.quit.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let live = self.shared.config();
        if self.tray.is_none() || !live.close_to_tray {
            self.shared.request_quit();
            return;
        }
        self.shared.to_tray.store(true, Ordering::Relaxed);
        if !live.tray_hint_shown {
            util::notify(
                "NimbleClips is still running",
                "It keeps recording from the tray. Click the tray icon to open it again, or use Quit there to stop.",
            );
            let saved = {
                let mut c = self.shared.config.lock().unwrap();
                c.tray_hint_shown = true;
                c.clone()
            };
            self.cfg.tray_hint_shown = true;
            let _ = saved.save();
        }
    }

    // ------------------------------------------------------------ events

    fn process_events(&mut self, ctx: &egui::Context) {
        let events: Vec<Event> = std::mem::take(&mut *self.shared.events.lock().unwrap());
        for e in events {
            match e {
                Event::Saved { path, kind } => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.toast(format!("{} saved: {name}", kind.noun()), false);
                }
                Event::ShareUploadFinished { path, destination, result } => {
                    self.uploading.lock().unwrap().remove(&path);
                    match result {
                        Ok(url) => match util::copy_text_to_clipboard(&url) {
                            Ok(()) => {
                                self.toast(format!("Uploaded to {}. Link copied to clipboard.", destination.label()), false)
                            }
                            Err(e) => self.toast(
                                format!("Uploaded to {}: {url} (could not copy link: {e:#})", destination.label()),
                                true,
                            ),
                        },
                        Err(e) => self.toast(format!("{} upload failed: {e}", destination.label()), true),
                    }
                }
                Event::Error(msg) => self.toast(msg, true),
                Event::Show => {
                    self.shared.open_requested.store(false, Ordering::Relaxed);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
        }
        for (path, img, duration) in std::mem::take(&mut *self.thumb_done.lock().unwrap()) {
            if let Some(d) = duration {
                if let Some(e) = self.entries.iter_mut().find(|e| e.path == path)
                    && e.duration != Some(d)
                {
                    e.duration = Some(d);
                    self.filtered_library = None;
                }
                self.shared.library.lock().unwrap().update(&path, |m| m.duration = Some(d));
            }
            let t = match img {
                Some(img) => Thumb::Ready(ctx.load_texture(path.to_string_lossy(), img, egui::TextureOptions::LINEAR)),
                None => Thumb::Failed,
            };
            self.thumbs.insert(path, t);
        }
        if let Some((path, img)) = self.preview_done.lock().unwrap().take()
            && let Some(ed) = self.editor.as_mut().filter(|e| e.path == path)
        {
            ed.preview = Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR));
        }
        #[cfg(target_os = "linux")]
        {
            let result = self.access_result.lock().unwrap().take();
            match result {
                Some((true, Ok(()))) => {
                    if self.hotkeys.borrow_mut().retry_input() {
                        self.toast("Global hotkeys are working now", false);
                    } else {
                        self.toast("Access was added. Log out and back in to finish.", false);
                    }
                }
                Some((false, Ok(()))) => self.toast("Keyboard access removed. It ends fully when you log out.", false),
                Some((_, Err(e))) => self.toast(e, true),
                None => {}
            }
        }
        self.toasts.retain(|(_, err, t)| t.elapsed() < Duration::from_secs(if *err { 10 } else { 4 }));
    }

    fn rescan(&mut self) {
        let root = self.shared.config().output_dir;
        self.entries = library::scan(&root, &self.shared.library.lock().unwrap());
        self.library_summary = LibrarySummary::from_entries(&self.entries);
        self.filtered_library = None;
        self.last_scan = Some(Instant::now());
        let present: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
        self.thumbs.retain(|p, _| present.contains(p));
        if let Some(ed) = &self.editor
            && !ed.path.exists()
        {
            self.editor = None;
        }
    }

    fn request_preview(&self, path: &Path, t: f64) {
        if self.preview_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (path, slot, busy, ctx) =
            (path.to_path_buf(), self.preview_done.clone(), self.preview_busy.clone(), self.shared.ctx());
        std::thread::spawn(move || {
            let out = util::cache_dir().join("preview.jpg");
            if util::frame_at(&path, t, 640, &out).is_ok()
                && let Ok(img) = util::decode_image(&out)
            {
                *slot.lock().unwrap() = Some((path, img));
            }
            busy.store(false, Ordering::SeqCst);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn open_editor(&mut self, ctx: &egui::Context, e: &Entry) {
        let info = if e.kind == MediaKind::Screenshot { None } else { util::probe(&e.path).ok() };
        let full_image = if e.kind == MediaKind::Screenshot {
            util::decode_image(&e.path).ok().map(|img| ctx.load_texture("full", img, egui::TextureOptions::LINEAR))
        } else {
            None
        };
        let dur = info.as_ref().map(|i| i.duration).unwrap_or(0.0);
        let tracks = info.as_ref().map_or(0, |i| i.audio_streams);
        // Names noted when it was saved, unless the file has since been mixed down.
        let noted = self.shared.library.lock().unwrap().get(&e.path).tracks;
        let track_names = if noted.len() == tracks {
            noted
        } else if tracks == 1 {
            vec!["Sound".into()]
        } else {
            (1..=tracks).map(|n| format!("Track {n}")).collect()
        };
        let player = info
            .as_ref()
            .filter(|i| i.duration > 0.0)
            .map(|i| Player::new(&e.path, i.duration, i.width, i.height, i.fps, i.audio_streams));
        let waveforms = Waveforms::load(&e.path, dur, None, tracks, ctx.clone());
        self.editor = Some(Editor {
            waveforms,
            grab: None,
            bytes: std::fs::metadata(&e.path).map(|m| m.len()).unwrap_or(0),
            player,
            frame: None,
            scrub: None,
            resume: false,
            volume_changed: false,
            track_names,
            path: e.path.clone(),
            kind: e.kind,
            start: 0.0,
            end: dur,
            window: None,
            precise: false,
            target_mb: 10.0,
            keep_tracks: false,
            rename: e.name(),
            confirm_delete: false,
            confirm_replace: false,
            preview: None,
            full_image,
            wanted: (dur > 0.0).then(|| (0.0, Instant::now() - Duration::from_secs(1))),
            info,
        });
    }

    // ------------------------------------------------------------ top bar

    fn top_bar(&mut self, ui: &mut egui::Ui, status: &Status) {
        let width = ui.available_width();
        let cfg = self.shared.config();
        if ui.ctx().content_rect().height() < 290.0 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                self.tab_buttons(ui, None);
                let color = if status.recording_since.is_some() {
                    RED
                } else if status.running {
                    GREEN
                } else if status.starting {
                    YELLOW
                } else {
                    theme::accent(ui)
                };
                let capture = ui.add(MenuButton::new("Capture").tone(color).compact());
                egui::Popup::menu(&capture).show(|ui| {
                    ui.set_min_width(190.0_f32.min(ui.ctx().content_rect().width() - 20.0));
                    self.capture_status(ui, status);
                    theme::divider(ui);
                    self.actions(ui, status, &cfg);
                });
            });
            return;
        }

        if width >= 510.0 {
            theme::masthead(ui, |ui| {
                let start = ui.max_rect().left();
                Self::brand(ui);
                let nav_start = if width >= 820.0 { start + (width - 312.0) / 2.0 } else { ui.cursor().left() + 12.0 };
                ui.add_space((nav_start - ui.cursor().left()).max(0.0));
                self.tabs(ui, 100.0);
            });
        } else {
            ui.horizontal(Self::brand);
            self.tabs(ui, ((width - 12.0) / 3.0).clamp(0.0, 100.0));
        }

        egui::Frame::new()
            .fill(theme::BG)
            .stroke(egui::Stroke::new(1.0, theme::LINE))
            .corner_radius(5)
            .inner_margin(egui::Margin::symmetric(9, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if ui.available_width() >= 720.0 {
                    ui.horizontal(|ui| {
                        // Reserve the same space for capture actions when recording starts.
                        let width = ui.available_width() - 375.0;
                        ui.allocate_ui(Vec2::new(width, 32.0), |ui| self.capture_status(ui, status));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            self.actions(ui, status, &cfg);
                        });
                    });
                } else {
                    self.capture_status(ui, status);
                    ui.horizontal_wrapped(|ui| self.actions(ui, status, &cfg));
                }
            });
    }

    fn brand(ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
        let accent = theme::accent(ui).lerp_to_gamma(STRONG, 0.35);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect.shrink(1.0), 6, theme::CONTROL);
        painter.rect_stroke(rect.shrink(1.0), 6, egui::Stroke::new(1.0, theme::LINE), egui::StrokeKind::Inside);
        Icon::Brand.paint(&painter, rect.center(), 21.0, accent);
        ui.label(RichText::new("NimbleClips").size(21.0).strong().color(STRONG));
    }

    fn tabs(&mut self, ui: &mut egui::Ui, width: f32) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            self.tab_buttons(ui, Some(width));
        });
    }

    fn tab_buttons(&mut self, ui: &mut egui::Ui, width: Option<f32>) {
        for (tab, label, icon) in Tab::ALL {
            let mut button = MenuButton::new(label).selected(self.tab == tab);
            if let Some(width) = width {
                button = button.width(width).min_size(Vec2::new(0.0, 36.0));
                if width >= 90.0 {
                    button = button.icon(icon);
                } else {
                    button = button.compact().min_size(Vec2::new(0.0, 36.0));
                }
            } else {
                button = button.compact();
            }
            if ui.add(button).clicked() {
                self.tab = tab;
            }
        }
    }

    fn capture_status(&self, ui: &mut egui::Ui, status: &Status) {
        let (color, text) = if let Some(since) = status.recording_since {
            (RED, format!("Recording {}", util::fmt_duration(since.elapsed().as_secs_f64())))
        } else if status.running {
            (GREEN, "Replay buffer on".to_owned())
        } else if status.starting {
            (YELLOW, "Starting replay buffer".to_owned())
        } else {
            (MUTED, "Replay buffer off".to_owned())
        };
        ui.horizontal(|ui| {
            let mut on = status.running || status.starting;
            if theme::switch(ui, &mut on).on_hover_text("Turn the replay buffer on or off").changed() {
                self.send(if on { Cmd::StartBuffer } else { Cmd::StopBuffer });
            }
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.0, color);
            ui.add(egui::Label::new(RichText::new(&text).small().strong().color(color)).truncate()).on_hover_text(text);
            if status.running && !status.description.is_empty() {
                ui.add(egui::Label::new(RichText::new(&status.description).small().color(MUTED)).truncate())
                    .on_hover_text(&status.description);
            } else if let Some(err) = &status.error {
                let first = err.lines().next().unwrap_or("");
                ui.add(egui::Label::new(RichText::new(first).small().color(RED)).truncate()).on_hover_text(err);
            }
        });
    }

    fn actions(&self, ui: &mut egui::Ui, status: &Status, cfg: &Config) {
        let clip = theme::primary(format!("Save last {}", fmt_secs(cfg.clip_seconds)));
        if ui.add_enabled(status.running, clip).clicked() {
            self.send(Cmd::SaveClip(0));
            ui.close_kind(egui::UiKind::Menu);
        }
        let recording = status.recording_since.is_some();
        let record = if recording { MenuButton::new("Stop recording").tone(RED) } else { MenuButton::new("Record") };
        if ui.add_enabled(status.running, record).clicked() {
            self.send(Cmd::ToggleRecording);
            ui.close_kind(egui::UiKind::Menu);
        }
        if ui.add_enabled(status.running, MenuButton::new("Screenshot")).clicked() {
            self.send(Cmd::Screenshot);
            ui.close_kind(egui::UiKind::Menu);
        }
    }

    /// Progress and messages, floating in the corner.
    fn notices(&mut self, ctx: &egui::Context) {
        let mut jobs = self.shared.jobs.lock().unwrap();
        jobs.retain(|j| !j.done || j.result.as_ref().is_some_and(|r| r.is_err()));
        let jobs_now = jobs.clone();
        drop(jobs);
        if jobs_now.is_empty() && self.toasts.is_empty() {
            return;
        }
        let mut dismiss = None;
        egui::Area::new(egui::Id::unique("notices"))
            .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -16.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let width = (ctx.content_rect().width() - 64.0).clamp(0.0, 320.0);
                for j in &jobs_now {
                    theme::card().show(ui, |ui| {
                        ui.set_width(width);
                        ui.label(&j.label);
                        match &j.result {
                            Some(Err(e)) => {
                                ui.colored_label(RED, e.lines().next().unwrap_or(""));
                                if ui.button("Dismiss").clicked() {
                                    dismiss = Some(j.id);
                                }
                            }
                            _ => {
                                ui.add(egui::ProgressBar::new(j.progress).show_percentage().fill(theme::accent(ui)));
                            }
                        }
                    });
                }
                for (msg, err, _) in &self.toasts {
                    let color = if *err { RED } else { GREEN };
                    theme::card().stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.7))).show(ui, |ui| {
                        ui.set_width(width);
                        ui.label(RichText::new(msg.lines().next().unwrap_or("")).color(STRONG));
                    });
                }
            });
        if let Some(id) = dismiss {
            self.shared.jobs.lock().unwrap().retain(|j| j.id != id);
        }
    }

    // ------------------------------------------------------------ library

    fn visible_entries(&mut self) -> Rc<[Entry]> {
        if let Some(cached) = &self.filtered_library
            && cached.kind == self.filter
            && cached.game == self.game
            && cached.search == self.search
        {
            return cached.entries.clone();
        }
        let query = self.search.to_lowercase();
        let entries: Rc<[Entry]> = self
            .entries
            .iter()
            .filter(|e| match self.filter {
                Filter::All => true,
                Filter::Clips => e.kind == MediaKind::Clip,
                Filter::Recordings => e.kind == MediaKind::Recording,
                Filter::Screenshots => e.kind == MediaKind::Screenshot,
                Filter::Favorites => e.favorite,
            })
            .filter(|e| self.game.as_ref().is_none_or(|game| &e.game == game))
            .filter(|e| {
                query.is_empty() || e.name().to_lowercase().contains(&query) || e.game.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        self.filtered_library = Some(FilteredLibrary {
            kind: self.filter,
            game: self.game.clone(),
            search: self.search.clone(),
            entries: entries.clone(),
        });
        entries
    }

    fn library_search(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search the library…")
                .margin(egui::Margin::symmetric(10, 7))
                .desired_width(f32::INFINITY),
        );
    }

    fn library_sidebar(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Filters").strong().color(STRONG));
        self.library_search(ui);
        ui.spacing_mut().item_spacing.y = 4.0;
        for (filter, label) in Filter::ALL {
            let count = self.library_summary.counts[filter as usize];
            if theme::nav_item(ui, self.filter == filter, label, Some(count)).clicked() {
                self.filter = filter;
            }
        }
        if !self.library_summary.games.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("Games & apps").strong().color(STRONG));
            self.library_games(ui);
        }
    }

    fn library_games(&mut self, ui: &mut egui::Ui) -> bool {
        if theme::nav_item(ui, self.game.is_none(), "All games & apps", None).clicked() {
            self.game = None;
            return true;
        }
        for (game, count) in &self.library_summary.games {
            let selected = self.game.as_ref() == Some(game);
            if theme::nav_item(ui, selected, game, Some(*count)).on_hover_text(game).clicked() {
                self.game = if selected { None } else { Some(game.clone()) };
                return true;
            }
        }
        false
    }

    fn compact_library_filters(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let width = ui.max_rect().width();
            egui::ComboBox::from_id_salt("library-kind")
                .width(142.0_f32.min(width))
                .selected_text(self.filter.label())
                .show_ui(ui, |ui| {
                    for (filter, label) in Filter::ALL {
                        if theme::nav_item(
                            ui,
                            self.filter == filter,
                            label,
                            Some(self.library_summary.counts[filter as usize]),
                        )
                        .clicked()
                        {
                            self.filter = filter;
                            ui.close();
                        }
                    }
                });
            if self.game.is_some() || !self.library_summary.games.is_empty() {
                let label = self.game.as_deref().unwrap_or("All games & apps");
                egui::ComboBox::from_id_salt("library-game")
                    .width(156.0_f32.min(width))
                    .selected_text(truncate(label, 24))
                    .show_ui(ui, |ui| {
                        if self.library_games(ui) {
                            ui.close();
                        }
                    });
            }
            if ui.add(MenuButton::new("Open clips folder")).clicked() {
                self.open_clips_folder();
            }
        });
        self.library_search(ui);
    }

    fn open_clips_folder(&self) {
        let dir = self.shared.config().output_dir;
        let _ = std::fs::create_dir_all(&dir);
        util::open_path(&dir);
    }

    fn library_view(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let side = theme::bar().inner_margin(egui::Margin::symmetric(12, 12));
        let can_split = width >= 760.0 && editor_room(width) >= EDITOR_MIN;
        let full_editor = self.editor.is_some() && (self.expanded || !can_split);
        let compact = width < LIBRARY_SIDEBAR_BREAKPOINT;
        if !full_editor && !compact {
            egui::Panel::left("filters").resizable(false).exact_size(LIBRARY_SIDEBAR_WIDTH).frame(side).show(
                ui,
                |ui| {
                    egui::Panel::bottom("library-folder")
                        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 5)))
                        .show(ui, |ui| {
                            if ui.add(MenuButton::new("Open clips folder").width(ui.available_width())).clicked() {
                                self.open_clips_folder();
                            }
                        });
                    egui::ScrollArea::vertical().show(ui, |ui| self.library_sidebar(ui));
                },
            );
        }
        if self.editor.is_some() && !full_editor {
            let room = ui.available_width() - CARD_W - 48.0;
            egui::Panel::right("editor")
                .resizable(true)
                .default_size(400.0_f32.min(room))
                .size_range(EDITOR_MIN..=room)
                .frame(side)
                .show(ui, |ui| {
                    // Draw in a child so the editor doesn't widen the panel that sizes it.
                    let area = ui.available_rect_before_wrap();
                    ui.allocate_rect(area, egui::Sense::hover());
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
                    child.set_clip_rect(area.expand(4.0).intersect(ui.clip_rect()));
                    self.editor_panel(&mut child, true);
                });
        }
        let center = egui::Frame::new().fill(theme::BG).inner_margin(16);
        egui::CentralPanel::default().frame(center).show(ui, |ui| {
            if full_editor {
                self.editor_panel(ui, can_split);
            } else {
                self.library_grid(ui, compact);
            }
        });
    }

    fn library_grid(&mut self, ui: &mut egui::Ui, compact: bool) {
        let short = ui.available_height() < 200.0;
        if compact && !short {
            self.compact_library_filters(ui);
        }
        let items = self.visible_entries();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Clip library").size(if short { 18.0 } else { 23.0 }).strong().color(STRONG));
            if compact && short {
                let button = ui.add(MenuButton::new("Filters").compact());
                egui::Popup::menu(&button).show(|ui| {
                    ui.set_width(ui.ctx().content_rect().width().min(350.0) - 32.0);
                    self.compact_library_filters(ui);
                });
            }
            let count = if short && items.len() == self.entries.len() {
                format!("{} files", items.len())
            } else if short {
                format!("{} of {}", items.len(), self.entries.len())
            } else if items.len() == self.entries.len() {
                format!("{} files · {}", items.len(), util::human_size(self.library_summary.size))
            } else {
                format!("{} of {} files", items.len(), self.entries.len())
            };
            ui.label(RichText::new(count).small().monospace().color(MUTED));
        });
        theme::divider(ui);
        // Never act on something a filter has hidden.
        if !self.picked.is_empty() {
            let visible: HashSet<_> = items.iter().map(|e| &e.path).collect();
            self.picked.retain(|path| visible.contains(path));
        }
        self.selection_keys(ui, &items);
        if !self.picked.is_empty() {
            self.selection_bar(ui, &items);
        }
        if items.is_empty() {
            ui.add_space(ui.available_height() * 0.3);
            ui.vertical_centered(|ui| {
                let filtered = !self.entries.is_empty();
                let title = if filtered { "Nothing matches" } else { "No clips yet" };
                ui.label(RichText::new(title).heading().color(STRONG));
                if filtered {
                    if ui.add(MenuButton::new("Clear search and filters")).clicked() {
                        self.search.clear();
                        self.filter = Filter::All;
                        self.game = None;
                    }
                    return;
                }
                let hk = self
                    .shared
                    .config()
                    .hotkeys
                    .iter()
                    .find(|b| matches!(b.action, Action::SaveClip { .. }))
                    .map(|b| b.hotkey.clone());
                let text = match hk {
                    Some(h) => format!("Press {h} while you play to save the last moments."),
                    None => "Use the Save button above to save the last moments.".into(),
                };
                ui.label(RichText::new(text).color(MUTED));
            });
            return;
        }
        let spacing = 12.0;
        let width = (ui.available_width() - 10.0).max(1.0);
        let cols = (((width + spacing) / (CARD_W + spacing)).floor() as usize).max(1);
        let rows = items.len().div_ceil(cols);
        let card_width = ((width - (cols - 1) as f32 * spacing) / cols as f32).min(336.0);
        let card_size = Vec2::new(card_width, card_width * (9.0 / 16.0) + 54.0);
        let selected = self.editor.as_ref().map(|e| e.path.clone());
        let mut clicked: Option<Entry> = None;
        let mut played: Option<PathBuf> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, card_size.y, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = spacing;
                    for e in items.iter().skip(row * cols).take(cols) {
                        let resp = self.card(ui, e, selected.as_ref() == Some(&e.path), card_size);
                        let (command, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                        let on_box =
                            resp.interact_pointer_pos().is_some_and(|p| tick_box(resp.rect).expand(4.0).contains(p));
                        if resp.clicked() && shift {
                            self.pick_range(&items, &e.path);
                        } else if resp.clicked() && (command || on_box || !self.picked.is_empty()) {
                            if !self.picked.remove(&e.path) {
                                self.picked.insert(e.path.clone());
                            }
                            self.anchor = Some(e.path.clone());
                            self.confirm_bulk_delete = false;
                        } else if resp.double_clicked() {
                            played = Some(e.path.clone());
                        } else if resp.clicked() {
                            self.anchor = Some(e.path.clone());
                            clicked = Some(e.clone());
                        }
                    }
                });
            }
        });
        if let Some(p) = played {
            util::open_path(&p);
        }
        if let Some(e) = clicked {
            let ctx = ui.ctx().clone();
            self.open_editor(&ctx, &e);
        }
    }

    fn card(&mut self, ui: &mut egui::Ui, e: &Entry, selected: bool, size: Vec2) -> egui::Response {
        if !self.thumbs.contains_key(&e.path) {
            self.thumbs.insert(e.path.clone(), Thumb::Loading);
            let _ = self.thumb_tx.send(e.path.clone());
        }
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        let painter = ui.painter_at(rect);
        let hovered = resp.hovered();
        let fill = if hovered { theme::CARD_HOVER } else { theme::CARD };
        painter.rect_filled(rect, theme::RADIUS, fill);
        let thumb_size = Vec2::new(size.x, size.y - 54.0);
        let thumb_rect = egui::Rect::from_min_size(rect.min, thumb_size);
        match self.thumbs.get(&e.path) {
            Some(Thumb::Ready(tex)) => {
                // Letterbox to 16:9.
                let size = tex.resolution_vec2();
                let scale = (thumb_size.x / size.x).min(thumb_size.y / size.y);
                let r = egui::Rect::from_center_size(thumb_rect.center(), size * scale);
                painter.rect_filled(thumb_rect, theme::RADIUS, Color32::BLACK);
                painter.image(
                    tex.id(),
                    r,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            Some(Thumb::Failed) => {
                painter.rect_filled(thumb_rect, 8.0, Color32::from_gray(20));
                painter.text(
                    thumb_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "no preview",
                    egui::FontId::proportional(12.0),
                    Color32::GRAY,
                );
            }
            _ => {
                painter.rect_filled(thumb_rect, 8.0, Color32::from_gray(20));
            }
        }
        // Badges.
        let badge = |pos: egui::Pos2, anchor: egui::Align2, text: String, color: Color32| {
            let galley = painter.layout_no_wrap(text, egui::FontId::proportional(11.0), color);
            let area = anchor.anchor_size(pos, galley.size() + Vec2::new(12.0, 5.0));
            painter.rect_filled(area, 6.0, Color32::from_black_alpha(190));
            painter.galley(area.min + Vec2::new(6.0, 2.5), galley, color);
        };
        if let Some(d) = e.duration {
            let pos = thumb_rect.right_bottom() - Vec2::splat(8.0);
            badge(pos, egui::Align2::RIGHT_BOTTOM, util::fmt_duration(d), Color32::WHITE);
        }
        let kind = match e.kind {
            MediaKind::Recording => Some("Recording"),
            MediaKind::Screenshot => Some("Screenshot"),
            MediaKind::Clip => None,
        };
        if let Some(k) = kind {
            badge(thumb_rect.left_top() + Vec2::splat(8.0), egui::Align2::LEFT_TOP, k.into(), Color32::WHITE);
        }
        if e.favorite {
            let pos = thumb_rect.right_top() + Vec2::new(-8.0, 8.0);
            badge(pos, egui::Align2::RIGHT_TOP, "Favorite".into(), YELLOW);
        }
        let title = if e.game.is_empty() { e.name() } else { e.game.clone() };
        painter.text(
            egui::pos2(rect.left() + 12.0, thumb_rect.bottom() + 10.0),
            egui::Align2::LEFT_TOP,
            truncate(&title, 30),
            egui::FontId::proportional(14.0),
            STRONG,
        );
        let when: chrono::DateTime<chrono::Local> = e.modified.into();
        painter.text(
            egui::pos2(rect.left() + 12.0, thumb_rect.bottom() + 31.0),
            egui::Align2::LEFT_TOP,
            format!("{} · {}", when.format("%b %d, %H:%M"), util::human_size(e.size)),
            egui::FontId::proportional(12.0),
            MUTED,
        );
        let picked = self.picked.contains(&e.path);
        if picked || hovered || !self.picked.is_empty() {
            let tick = tick_box(rect);
            painter.rect_filled(tick, 5.0, if picked { theme::accent(ui) } else { Color32::from_black_alpha(190) });
            painter.rect_stroke(tick, 5.0, egui::Stroke::new(1.0, Color32::WHITE), egui::StrokeKind::Inside);
            if picked {
                let mark = [(0.24, 0.52), (0.43, 0.72), (0.77, 0.3)]
                    .map(|(x, y)| tick.min + Vec2::new(x * tick.width(), y * tick.height()));
                painter.add(egui::Shape::line(mark.to_vec(), egui::Stroke::new(2.0, Color32::WHITE)));
            }
        }
        let edge = if selected || picked {
            egui::Stroke::new(2.0, theme::accent(ui))
        } else if hovered {
            egui::Stroke::new(1.0, theme::accent(ui).gamma_multiply(0.6))
        } else {
            egui::Stroke::new(1.0, theme::LINE)
        };
        painter.rect_stroke(rect, theme::RADIUS, edge, egui::StrokeKind::Inside);
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// Ctrl+A ticks everything shown, Esc unticks, Delete asks to delete.
    fn selection_keys(&mut self, ui: &egui::Ui, items: &[Entry]) {
        if ui.ctx().memory(|m| m.focused().is_some()) {
            return;
        }
        let (all, none, delete) = ui.input(|i| {
            (
                i.modifiers.command && i.key_pressed(egui::Key::A),
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Delete),
            )
        });
        if all {
            self.picked = items.iter().map(|e| e.path.clone()).collect();
        }
        if none {
            self.picked.clear();
            self.confirm_bulk_delete = false;
        }
        if delete && !self.picked.is_empty() {
            self.confirm_bulk_delete = true;
        }
    }

    fn pick_range(&mut self, items: &[Entry], to: &Path) {
        let index = |p: &Path| items.iter().position(|e| e.path == p);
        let Some(end) = index(to) else { return };
        let start = self.anchor.as_deref().and_then(index).unwrap_or(end);
        self.picked.extend(items[start.min(end)..=start.max(end)].iter().map(|e| e.path.clone()));
        self.confirm_bulk_delete = false;
    }

    fn selection_bar(&mut self, ui: &mut egui::Ui, items: &[Entry]) {
        let chosen: Vec<&Entry> = items.iter().filter(|e| self.picked.contains(&e.path)).collect();
        let all_favorite = chosen.iter().all(|e| e.favorite);
        let size: u64 = chosen.iter().map(|e| e.size).sum();
        let games = &self.library_summary.games;
        let (mut favorite, mut delete, mut clear, mut merge) = (false, false, false, false);
        let mut set_game = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} selected · {}", chosen.len(), util::human_size(size))).strong());
            if ui.button("Select all").clicked() {
                self.picked = items.iter().map(|e| e.path.clone()).collect();
            }
            favorite = ui.button(if all_favorite { "Unfavorite" } else { "Favorite" }).clicked();
            egui::ComboBox::from_id_salt("bulk_game").selected_text("Move to game").width(150.0).show_ui(ui, |ui| {
                for (g, _) in games {
                    if ui.selectable_label(false, g).clicked() {
                        set_game = Some(g.clone());
                    }
                }
            });
            ui.add(egui::TextEdit::singleline(&mut self.bulk_game).hint_text("or a new name").desired_width(120.0));
            let typed = self.bulk_game.trim();
            if ui.add_enabled(!typed.is_empty(), egui::Button::new("Move")).clicked() {
                set_game = Some(typed.to_string());
            }
            merge = chosen.len() >= 2
                && ui.button("Merge").on_hover_text("Join the selected clips into one file.").clicked();
            let label = if self.confirm_bulk_delete {
                format!("Click again to delete {} permanently", chosen.len())
            } else {
                "Delete".into()
            };
            delete = ui.add(egui::Button::new(RichText::new(label).color(RED))).clicked();
            clear = ui.button("Cancel").clicked();
        });
        ui.add_space(8.0);
        if delete && !self.confirm_bulk_delete {
            self.confirm_bulk_delete = true;
            return;
        }
        if clear {
            self.picked.clear();
            self.confirm_bulk_delete = false;
            return;
        }
        if !(favorite || delete || set_game.is_some() || merge) {
            return;
        }
        let paths: Vec<PathBuf> = chosen.iter().map(|e| e.path.clone()).collect();
        if merge {
            let game = chosen.first().map(|e| e.game.clone()).unwrap_or_default();
            library::spawn_merge(self.shared.clone(), paths.clone(), game);
            self.picked.clear();
            self.bulk_game.clear();
            self.confirm_bulk_delete = false;
            self.rescan();
            return;
        }
        // An open file can't be moved or deleted on Windows.
        if (delete || set_game.is_some()) && self.editor.as_ref().is_some_and(|ed| self.picked.contains(&ed.path)) {
            self.editor = None;
        }
        let shared = self.shared.clone();
        let mut failed = Vec::new();
        for path in &paths {
            let result = if delete {
                library::delete(&shared, path)
            } else if let Some(game) = &set_game {
                library::set_game(&shared, path, game).map(|_| ())
            } else {
                shared.library.lock().unwrap().update(path, |m| m.favorite = !all_favorite);
                Ok(())
            };
            if let Err(e) = result {
                failed.push(format!("{e:#}"));
            }
        }
        if let Some(first) = failed.first() {
            self.toast(format!("{} of {} failed: {first}", failed.len(), paths.len()), true);
        }
        if delete || set_game.is_some() {
            self.picked.clear();
            self.bulk_game.clear();
        }
        self.confirm_bulk_delete = false;
        self.rescan();
    }

    fn editor_panel(&mut self, ui: &mut egui::Ui, can_split: bool) {
        let shared = self.shared.clone();
        let Some(ed) = self.editor.as_mut() else { return };
        let mut close = false;
        let mut rescan = false;
        let mut replaced = false;
        let mut copied: Option<anyhow::Result<()>> = None;
        let mut start_upload: Option<(PathBuf, crate::catbox::Destination)> = None;
        let mut preview_req: Option<f64> = None;
        let expanded = &mut self.expanded;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if can_split && !*expanded { "Close" } else { "Back to library" };
                    if ui.add(MenuButton::new(label)).clicked() {
                        close = true;
                    }
                    // The title takes what is left of the row, shortened to fit.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let title = ed.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                        ui.add(egui::Label::new(RichText::new(title).heading()).truncate());
                    });
                });
            });
            let meta = shared.library.lock().unwrap().get(&ed.path);
            let size = std::fs::metadata(&ed.path).map(|m| m.len()).unwrap_or(0);
            // Trimming the original rewrites it: what we know about it is out of date.
            replaced = size != 0 && size != ed.bytes;
            let mut line = vec![ed.kind.noun().to_string(), util::human_size(size)];
            if let Some(g) = &meta.game {
                line.insert(0, g.clone());
            }
            if let Some(i) = &ed.info {
                line.push(format!("{}x{}", i.width, i.height));
                line.push(util::fmt_duration(i.duration));
                if i.audio_streams > 1 {
                    line.push(format!("{} audio tracks", i.audio_streams));
                }
            }
            ui.label(RichText::new(line.join(" · ")).weak());
            ui.add_space(6.0);

            // Zoom: a visible window of seconds, pannable while dragging a handle.
            let dur = ed.info.as_ref().map(|i| i.duration).unwrap_or(0.0);
            let span = ed.window.map(|(a, b)| b - a);
            let mid = (ed.start + ed.end) / 2.0;
            let window_for = |span: f64| {
                if dur <= span {
                    None
                } else {
                    let ws = (mid - span / 2.0).clamp(0.0, dur - span);
                    Some((ws, (ws + span).min(dur)))
                }
            };
            ui.label(RichText::new("Zoom").small().color(MUTED));
            ui.horizontal_wrapped(|ui| {
                let whole_selected = ed.window.is_none();
                let whole = egui::Button::new(RichText::new("Whole clip").color(if whole_selected {
                    Color32::WHITE
                } else {
                    MUTED
                }))
                .fill(if whole_selected { theme::accent(ui) } else { Color32::TRANSPARENT })
                .stroke(egui::Stroke::NONE);
                if ui.add(whole).clicked() {
                    ed.window = None;
                }
                for secs in [5.0, 10.0, 30.0, 60.0] {
                    let selected = span.map(|s| (s - secs).abs() < 0.01).unwrap_or(false);
                    let label = format!("{secs:.0} s");
                    let button =
                        egui::Button::new(RichText::new(&label).color(if selected { Color32::WHITE } else { MUTED }))
                            .fill(if selected { theme::accent(ui) } else { Color32::TRANSPARENT })
                            .stroke(egui::Stroke::NONE);
                    if ui.add(button).clicked() {
                        ed.window = window_for(secs);
                    }
                }
            });
            ui.add_space(6.0);

            let width = ui.available_width();
            if let Some(player) = ed.player.as_mut() {
                if let Some(rgba) = player.update() {
                    let (w, h) = player.size();
                    let img = ColorImage::from_rgba_premultiplied([w as usize, h as usize], &rgba);
                    match ed.frame.as_mut() {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => ed.frame = Some(ui.ctx().load_texture("playing", img, egui::TextureOptions::LINEAR)),
                    }
                }
                if let Some(t) = ed.scrub
                    && !player.busy()
                {
                    ed.scrub = None;
                    if let Err(e) = player.seek(t) {
                        shared.error(format!("{e:#}"));
                    }
                }
                if player.busy() || ed.scrub.is_some() {
                    ui.ctx().request_repaint();
                }
            }
            // Space plays and pauses, unless something is being typed into.
            let mut toggle = ed.player.is_some()
                && ui.ctx().memory(|m| m.focused().is_none())
                && ui.input(|i| i.key_pressed(egui::Key::Space));
            let tex = ed.frame.as_ref().or(ed.full_image.as_ref()).or(ed.preview.as_ref());
            // Never so tall that the controls are pushed out of sight.
            let tallest = (ui.ctx().content_rect().height() * 0.55).max(160.0);
            let aspect = tex.map_or(9.0 / 16.0, |t| t.resolution_vec2().y / t.resolution_vec2().x);
            let size = Vec2::new(width.min(tallest / aspect), (width * aspect).min(tallest));
            ui.vertical_centered(|ui| {
                let response = if let Some(t) = tex {
                    let image = egui::Image::new(t).fit_to_exact_size(size).corner_radius(6.0);
                    ui.add(image.sense(egui::Sense::click()))
                } else {
                    let (r, response) = ui.allocate_exact_size(size, egui::Sense::click());
                    ui.painter().rect_filled(r, 6.0, Color32::BLACK);
                    response
                };
                if ed.player.is_some() && response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    toggle = true;
                }
            });
            if let Some(player) = ed.player.as_mut() {
                let dur = player.duration;
                ed.waveforms.set_window(ed.window);
                let view = timeline::View {
                    duration: dur,
                    start: ed.start,
                    end: ed.end,
                    position: ed.scrub.unwrap_or_else(|| player.position()),
                    waveforms: &ed.waveforms,
                    names: &ed.track_names,
                    volumes: &player.volumes,
                };
                let moved = timeline::show(ui, view, &mut ed.window, &mut ed.grab);
                if let Some((part, t)) = moved {
                    let t = match part {
                        Grab::Start => {
                            ed.start = t.min((ed.end - 0.5).max(0.0));
                            ed.start
                        }
                        Grab::End => {
                            ed.end = t.max((ed.start + 0.5).min(dur));
                            ed.end
                        }
                        Grab::Head => t,
                    };
                    if player.playing() {
                        player.pause();
                        ed.resume = part == Grab::Head;
                    }
                    // Holding still shouldn't decode the same picture again and again.
                    if ed.scrub.unwrap_or_else(|| player.position()) != t {
                        ed.scrub = Some(t);
                    }
                }
                if ed.resume && ed.grab.is_none() {
                    ed.resume = false;
                    let at = ed.scrub.take().unwrap_or_else(|| player.position());
                    if let Err(e) = player.play(at, dur) {
                        shared.error(format!("{e:#}"));
                    }
                }
                if ed.resume {
                    ui.ctx().request_repaint();
                }
                let at = ed.scrub.unwrap_or_else(|| player.position());
                // I and O mark the selection at the playhead.
                if ui.ctx().memory(|m| m.focused().is_none()) {
                    if ui.input(|i| i.key_pressed(egui::Key::I)) {
                        ed.start = at.min((ed.end - 0.5).max(0.0));
                    }
                    if ui.input(|i| i.key_pressed(egui::Key::O)) {
                        ed.end = at.max((ed.start + 0.5).min(dur));
                    }
                }
                ui.horizontal(|ui| {
                    let label = if player.playing() { "Pause" } else { "Play" };
                    if ui.add(theme::primary(label).min_size(Vec2::new(76.0, 0.0))).clicked() {
                        toggle = true;
                    }
                    ui.label(format!("{} / {}", util::fmt_duration(at), util::fmt_duration(dur)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if can_split
                            && ui.add(MenuButton::new(if *expanded { "Split view" } else { "Expand" })).clicked()
                        {
                            *expanded = !*expanded;
                        }
                    });
                });
                if toggle {
                    if player.playing() {
                        player.pause();
                    } else {
                        // Play what is selected for trimming.
                        let at = player.position();
                        let from = if at < ed.start - 0.05 || at >= ed.end - 0.1 { ed.start } else { at };
                        ed.scrub = None;
                        if let Err(e) = player.play(from, ed.end) {
                            shared.error(format!("{e:#}"));
                        }
                    }
                    ui.ctx().request_repaint();
                }
                if let Some(e) = &player.sound_error {
                    ui.colored_label(YELLOW, format!("No sound: {e}"));
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Open").on_hover_text("Open in your video player").clicked() {
                    util::open_path(&ed.path);
                }
                if ui.button("Show in folder").clicked() {
                    util::reveal(&ed.path);
                }
                if ui.button("Copy").on_hover_text("Copy the file, then paste it into a chat to attach it").clicked() {
                    copied = Some(util::copy_file_to_clipboard(&ed.path));
                }
                if ed.kind == MediaKind::Clip {
                    let uploading = self.uploading.lock().unwrap().contains(&ed.path);
                    let label = if uploading { "Uploading…" } else { "Upload to Catbox" };
                    let response = ui.add_enabled(!uploading, egui::Button::new(label)).on_hover_text(
                        "Uploads this clip publicly to Catbox for anyone with the link. Catbox may keep it indefinitely.",
                    );
                    if response.clicked() {
                        start_upload = Some((ed.path.clone(), crate::catbox::Destination::Catbox));
                    }
                    let temporary = ui.add_enabled(
                        !uploading,
                        egui::Button::new(if uploading { "Uploading…" } else { "Temporary link" }),
                    );
                    egui::Popup::menu(&temporary).show(|ui| {
                        ui.label(RichText::new("Litterbox link expires after").small().color(MUTED));
                        for retention in crate::catbox::Retention::ALL {
                            if ui.button(retention.label()).clicked() {
                                start_upload = Some((
                                    ed.path.clone(),
                                    crate::catbox::Destination::Litterbox(retention),
                                ));
                                ui.close();
                            }
                        }
                    });
                    temporary.on_hover_text(
                        "Upload to Litterbox. The link is public until it expires after the selected duration.",
                    );
                }
                let fav_label = if meta.favorite { "Unfavorite" } else { "Favorite" };
                if ui.button(fav_label).clicked() {
                    shared.library.lock().unwrap().update(&ed.path, |m| m.favorite = !m.favorite);
                    rescan = true;
                }
            });

            if let Some(info) = ed.info.clone().filter(|i| i.duration > 0.0) {
                if let Some(player) = ed.player.as_mut().filter(|p| !p.volumes.is_empty()) {
                    ui.separator();
                    ui.label(RichText::new("Volume").strong());
                    let mut held = false;
                    for (volume, name) in player.volumes.iter_mut().zip(&ed.track_names) {
                        ui.horizontal(|ui| {
                            ui.add_sized([110.0, 20.0], egui::Label::new(name).truncate());
                            ui.spacing_mut().slider_width = (ui.available_width() - 70.0).max(80.0);
                            let mut percent = (*volume * 100.0).round();
                            let slider =
                                ui.add(egui::Slider::new(&mut percent, 0.0..=200.0).fixed_decimals(0).suffix("%"));
                            if slider.changed() {
                                *volume = percent / 100.0;
                                ed.volume_changed = true;
                            }
                            held |= slider.dragged() || slider.is_pointer_button_down_on();
                        });
                    }
                    ui.label(RichText::new("Applies to playback, saving and compressing.").small().color(MUTED));
                    if ed.volume_changed && !held {
                        ed.volume_changed = false;
                        if player.playing() {
                            let at = player.position();
                            if let Err(e) = player.play(at, ed.end) {
                                shared.error(format!("{e:#}"));
                            }
                        }
                    }
                }

                ui.separator();
                ui.label(RichText::new("Trim").strong());
                let dur = info.duration;
                ui.label(
                    RichText::new(format!(
                        "{} to {}, {} long",
                        util::fmt_duration(ed.start),
                        util::fmt_duration(ed.end),
                        util::fmt_duration(ed.end - ed.start)
                    ))
                    .weak(),
                );
                if let Some(player) = ed.player.as_ref() {
                    ui.horizontal_wrapped(|ui| {
                        let at = ed.scrub.unwrap_or_else(|| player.position());
                        if ui.button("Start here").on_hover_text("Begin the selection at the playhead (I)").clicked() {
                            ed.start = at.min((ed.end - 0.5).max(0.0));
                        }
                        if ui.button("End here").on_hover_text("End the selection at the playhead (O)").clicked() {
                            ed.end = at.max((ed.start + 0.5).min(dur));
                        }
                        if ui.button("Reset").on_hover_text("Select the whole clip").clicked() {
                            (ed.start, ed.end) = (0.0, dur);
                        }
                    });
                }
                ui.checkbox(&mut ed.precise, "Frame-accurate (re-encodes, slower)")
                    .on_hover_text("Off: cuts instantly at the nearest keyframe (up to ~2 s early).");
                // Only hand volumes on when one of them was moved.
                let levels = ed.player.as_ref().map(|p| p.volumes.clone()).unwrap_or_default();
                let adjusted = levels.iter().any(|v| (v - 1.0).abs() > 0.005);
                let changed_levels = if adjusted { levels.clone() } else { Vec::new() };
                ui.horizontal_wrapped(|ui| {
                    let trimmed = ed.start > 0.05 || ed.end < dur - 0.05 || adjusted;
                    if ui.add_enabled(trimmed, egui::Button::new("Save as new clip")).clicked() {
                        let (path, levels) = (ed.path.clone(), changed_levels.clone());
                        library::spawn_trim(shared.clone(), path, ed.start, ed.end, ed.precise, false, levels);
                    }
                    let label = if ed.confirm_replace { "Click again to overwrite" } else { "Trim original" };
                    if ui.add_enabled(trimmed, egui::Button::new(label)).clicked() {
                        if ed.confirm_replace {
                            // The file is about to be replaced; let go of it first.
                            if let Some(player) = ed.player.as_mut() {
                                player.pause();
                            }
                            let (path, levels) = (ed.path.clone(), changed_levels.clone());
                            library::spawn_trim(shared.clone(), path, ed.start, ed.end, ed.precise, true, levels);
                            ed.confirm_replace = false;
                        } else {
                            ed.confirm_replace = true;
                        }
                    }
                });

                ui.separator();
                ui.label(RichText::new("Compress for sharing").strong());
                if info.audio_streams > 1 {
                    ui.checkbox(&mut ed.keep_tracks, "Keep separate audio tracks")
                        .on_hover_text("For video editors. Many players and chat apps only play the first track.");
                }
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("target").selected_text(format!("{} MB", ed.target_mb)).show_ui(
                        ui,
                        |ui| {
                            for mb in [8.0, 10.0, 25.0, 50.0, 100.0, 500.0] {
                                ui.selectable_value(&mut ed.target_mb, mb, format!("{mb} MB"));
                            }
                        },
                    );
                    if ui.button("Compress").on_hover_text("Re-encodes to H.264 under the size limit.").clicked() {
                        let keep = ed.keep_tracks && info.audio_streams > 1;
                        library::spawn_compress(
                            shared.clone(),
                            ed.path.clone(),
                            ed.target_mb,
                            keep,
                            changed_levels.clone(),
                        );
                    }
                });
                if matches!(ed.kind, MediaKind::Clip | MediaKind::Recording) {
                    if ui
                        .button("Export as GIF")
                        .on_hover_text("Two-pass ffmpeg palette, saved next to the clip.")
                        .clicked()
                    {
                        library::spawn_gif(shared.clone(), ed.path.clone());
                    }
                }
            }

            ui.separator();
            ui.label(RichText::new("Rename").strong());
            ui.horizontal(|ui| {
                // The button goes in first, so the text box gets exactly what is left.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clicked = ui.button("Rename").clicked();
                    ui.add(egui::TextEdit::singleline(&mut ed.rename).desired_width(f32::INFINITY));
                    if clicked {
                        if let Some(player) = ed.player.as_mut() {
                            player.pause();
                        }
                        match library::rename(&shared, &ed.path, &ed.rename) {
                            Ok(p) => {
                                if let Some(player) = ed.player.as_mut() {
                                    player.set_path(&p);
                                }
                                ed.path = p;
                                rescan = true;
                            }
                            Err(e) => shared.error(format!("{e:#}")),
                        }
                    }
                });
            });
            ui.add_space(10.0);
            let label = if ed.confirm_delete { "Click again to delete permanently" } else { "Delete" };
            if ui.add(egui::Button::new(RichText::new(label).color(RED))).clicked() {
                if ed.confirm_delete {
                    // Windows can't delete a file that is still open.
                    ed.player = None;
                    match library::delete(&shared, &ed.path) {
                        Ok(()) => close = true,
                        Err(e) => shared.error(format!("{e:#}")),
                    }
                } else {
                    ed.confirm_delete = true;
                }
            }
        });
        if let Some((t, when)) = ed.wanted {
            if when.elapsed() > Duration::from_millis(150) && !self.preview_busy.load(Ordering::SeqCst) {
                preview_req = Some(t);
                ed.wanted = None;
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(60));
            }
        }
        let path = ed.path.clone();
        if close {
            self.editor = None;
            self.expanded = false;
        } else if replaced {
            let ctx = ui.ctx().clone();
            if let Some(entry) = self.entries.iter().find(|e| e.path == path).cloned() {
                self.open_editor(&ctx, &entry);
            }
        }
        if rescan {
            self.rescan();
        }
        match copied {
            Some(Ok(())) => self.toast("Copied. Paste it into a chat to attach it.", false),
            Some(Err(e)) => self.toast(format!("Could not copy: {e:#}. Use Show in folder instead."), true),
            None => {}
        }
        if let Some((path, destination)) = start_upload {
            let inserted = self.uploading.lock().unwrap().insert(path.clone());
            if inserted {
                self.toast(format!("Uploading clip to {}…", destination.label()), false);
                let shared = self.shared.clone();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let result = crate::catbox::upload(&path, destination).map_err(|e| format!("{e:#}"));
                    shared.event(Event::ShareUploadFinished { path, destination, result });
                    ctx.request_repaint();
                });
            }
        }
        if let Some(t) = preview_req {
            self.request_preview(&path, t);
        }
    }

    // ------------------------------------------------------------ settings

    fn settings_navigation(&mut self, ui: &mut egui::Ui) {
        if ui.available_width() >= 860.0 {
            egui::Panel::left("pages")
                .resizable(false)
                .exact_size(SETTINGS_SIDEBAR_WIDTH)
                .frame(theme::bar().inner_margin(egui::Margin::symmetric(12, 12)))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(RichText::new("Settings").size(18.0).strong().color(STRONG));
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for (page, name, _) in Page::ALL {
                            if theme::nav_item(ui, self.page == page, name, None).clicked() {
                                self.page = page;
                            }
                        }
                    });
                });
        } else {
            let frame = theme::bar().inner_margin(egui::Margin::symmetric(16, 6));
            egui::Panel::top("pages").frame(frame).show(ui, |ui| {
                let width = ui.available_width();
                if width < 340.0 || ui.ctx().content_rect().height() < 420.0 {
                    egui::ComboBox::from_id_salt("settings-page")
                        .width(width.min(280.0))
                        .selected_text(Page::ALL[self.page as usize].1)
                        .show_ui(ui, |ui| {
                            for (page, name, _) in Page::ALL {
                                if theme::nav_item(ui, self.page == page, name, None).clicked() {
                                    self.page = page;
                                    ui.close();
                                }
                            }
                        });
                } else {
                    let capacity = ((width + 6.0) / 114.0).floor() as usize;
                    let rows = Page::ALL.len().div_ceil(capacity);
                    let columns = Page::ALL.len().div_ceil(rows);
                    let width = ((width - (columns - 1) as f32 * 6.0) / columns as f32).floor();
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                        for (page, name, _) in Page::ALL {
                            if ui.add(MenuButton::new(name).width(width).selected(self.page == page)).clicked() {
                                self.page = page;
                            }
                        }
                    });
                }
            });
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        let live = self.shared.config();
        if live != self.cfg {
            let frame = theme::bar().fill(theme::CARD);
            egui::Panel::bottom("unsaved").frame(frame).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.add(theme::primary("Apply changes")).clicked() {
                        self.apply(&live);
                    }
                    if ui.add(MenuButton::new("Discard")).clicked() {
                        self.cfg = live.clone();
                        let [r, g, b] = live.accent_color;
                        theme::set_theme(ui.ctx(), theme::Theme { accent: Color32::from_rgb(r, g, b) });
                    }
                    ui.colored_label(YELLOW, "You have unsaved changes");
                });
            });
        }
        self.settings_navigation(ui);
        let sys = self.sysinfo.lock().unwrap().clone();
        let short = ui.ctx().content_rect().height() < 290.0;
        let margin = if short { egui::Margin::symmetric(16, 7) } else { egui::Margin::symmetric(24, 16) };
        let center = egui::Frame::new().fill(theme::BG).inner_margin(margin);
        egui::CentralPanel::default().frame(center).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(self.page as u8).auto_shrink([false, false]).show(ui, |ui| {
                // Center a readable column when the window is wider than the controls need.
                let width = ui.available_width();
                let column = (width - 8.0).clamp(0.0, 810.0);
                let inset = ((width - column) / 2.0).floor();
                let (_, name, about) = Page::ALL[self.page as usize];
                let spacing = ui.spacing().item_spacing.x;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(inset);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.x = spacing;
                        ui.set_width(column);
                        if !short {
                            ui.label(RichText::new(name).size(26.0).strong().color(STRONG));
                            ui.label(RichText::new(about).color(MUTED));
                            theme::divider(ui);
                        }
                        match self.page {
                            Page::General => self.settings_general(ui),
                            Page::Recording => {
                                self.settings_replay(ui);
                                self.settings_capture(ui, sys.as_ref());
                                self.settings_nvenc(ui, sys.as_ref());
                            }
                            Page::Audio => self.settings_audio(ui, sys.as_ref()),
                            Page::Games => self.settings_games(ui, sys.as_ref()),
                            Page::Hotkeys => self.settings_hotkeys(ui),
                            Page::Storage => self.settings_storage(ui),
                            Page::Check => self.settings_setup(ui, sys.as_ref()),
                        }
                        ui.add_space(20.0);
                    });
                });
            });
        });
        self.sound_trim_modal(ui);
    }

    fn apply(&mut self, old: &Config) {
        let new = self.cfg.clone();
        if let Err(e) = new.save() {
            self.toast(format!("Could not save settings: {e:#}"), true);
        }
        *self.shared.config.lock().unwrap() = new.clone();
        self.hotkeys.borrow_mut().update(&new.hotkeys);
        self.shared.log(self.hotkeys.borrow().status());
        if old.launch_on_startup != new.launch_on_startup
            && let Err(e) = util::set_autostart(new.launch_on_startup)
        {
            self.toast(format!("Could not change startup setting: {e:#}"), true);
        }
        if capture_settings_changed(old, &new) && self.shared.status.lock().unwrap().running {
            self.send(Cmd::Restart);
        }
        if old.backend != new.backend {
            self.refresh_sysinfo();
        }
        if old.output_dir != new.output_dir {
            self.rescan();
        }
        self.toast("Settings saved", false);
    }

    /// The interface size takes effect at once and is saved on its own, so it can be
    /// tried out without pressing Apply.
    fn set_ui_scale(&mut self, scale: f32) {
        let scale = scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
        self.cfg.ui_scale = scale;
        let saved = {
            let mut live = self.shared.config.lock().unwrap();
            live.ui_scale = scale;
            live.clone()
        };
        if let Err(e) = saved.save() {
            self.toast(format!("Could not save settings: {e:#}"), true);
        }
    }

    /// Remember a size chosen with Ctrl and +, - or 0.
    fn sync_zoom(&mut self, ctx: &egui::Context) {
        let zoom = ctx.zoom_factor();
        if (zoom - self.cfg.ui_scale).abs() > 0.005 {
            self.set_ui_scale(zoom);
            ctx.set_zoom_factor(self.cfg.ui_scale);
        }
    }

    fn settings_appearance(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Appearance", |ui| {
            theme::row(
                ui,
                "Interface size",
                "Make everything bigger on high-resolution screens. Ctrl +/− works too.",
                |ui| {
                    let current = (self.cfg.ui_scale * 100.0).round() as u32;
                    let mut chosen = current;
                    egui::ComboBox::from_id_salt("scale")
                        .width(ui.available_width().min(140.0))
                        .selected_text(format!("{current}%"))
                        .show_ui(ui, |ui| {
                            for percent in [80, 90, 100, 110, 125, 150, 175, 200, 250] {
                                ui.selectable_value(&mut chosen, percent, format!("{percent}%"));
                            }
                        });
                    if chosen != current {
                        ui.ctx().set_zoom_factor(chosen as f32 / 100.0);
                        self.set_ui_scale(chosen as f32 / 100.0);
                    }
                },
            );
            theme::divider(ui);
            theme::row(ui, "Accent colour", "Used for highlights across the app.", |ui| {
                let mut color =
                    Color32::from_rgb(self.cfg.accent_color[0], self.cfg.accent_color[1], self.cfg.accent_color[2]);
                ui.vertical_centered(|ui| theme::color_wheel(ui, &mut color));
                let rgb = [color[0], color[1], color[2]];
                if rgb != self.cfg.accent_color {
                    self.cfg.accent_color = rgb;
                    theme::set_theme(ui.ctx(), theme::Theme { accent: color });
                }
            });
        });
    }

    fn settings_behaviour_and_window(&mut self, ui: &mut egui::Ui) {
        let has_tray = self.tray.is_some();
        let c = &mut self.cfg;
        theme::section(ui, "Behaviour", |ui| {
            theme::switch_row(ui, "Notifications", "Tell me when a clip is saved", &mut c.notifications);
            theme::divider(ui);
            theme::switch_row(
                ui,
                "Start recording right away",
                "Turn the replay buffer on when NimbleClips opens",
                &mut c.start_buffer_on_launch,
            );
            theme::divider(ui);
            theme::switch_row(ui, "Launch at login", "Open NimbleClips when you sign in", &mut c.launch_on_startup);
            theme::divider(ui);
            theme::switch_row(ui, "Start minimized", "Keep the window out of the way", &mut c.start_minimized);
        });
        theme::section(ui, "Window", |ui| {
            let hint = if has_tray {
                "Closing the window keeps the replay buffer running. Click the tray icon to open it again."
            } else {
                "No system tray was found on this desktop, so closing the window quits."
            };
            ui.add_enabled_ui(has_tray, |ui| {
                theme::switch_row(ui, "Keep running in the tray", hint, &mut c.close_to_tray)
            });
            theme::divider(ui);
            theme::row(ui, "Quit NimbleClips", "Stops the replay buffer and closes everything", |ui| {
                if ui.button("Quit").clicked() {
                    self.shared.request_quit();
                }
            });
        });
    }

    fn settings_general(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        if width >= 620.0 {
            let appearance = (width * 0.44).min(340.0).floor();
            ui.horizontal_top(|ui| {
                let spacing = 14.0;
                ui.spacing_mut().item_spacing.x = spacing;
                ui.vertical(|ui| {
                    ui.set_width(appearance);
                    self.settings_appearance(ui);
                });
                ui.vertical(|ui| {
                    ui.set_width(width - appearance - spacing);
                    self.settings_behaviour_and_window(ui);
                });
            });
        } else {
            ui.vertical(|ui| {
                ui.set_width(width.min(340.0));
                self.settings_appearance(ui);
            });
            self.settings_behaviour_and_window(ui);
        }
        let c = &mut self.cfg;
        theme::section(ui, "Updates", |ui| {
            let state = self.shared.update.lock().unwrap().clone();
            let mut check = false;
            theme::switch_row(
                ui,
                "Check for updates",
                "Looks at GitHub when NimbleClips starts and once a day. It only tells you; nothing is installed.",
                &mut c.check_updates,
            );
            theme::divider(ui);
            theme::switch_row(
                ui,
                "Include pre-releases",
                "Early test versions, such as 0.7.0-beta.1",
                &mut c.update_prereleases,
            );
            theme::divider(ui);
            theme::row(ui, "This version", env!("CARGO_PKG_VERSION"), |ui| {
                check =
                    ui.add_enabled(state != crate::update::State::Checking, egui::Button::new("Check now")).clicked();
                match &state {
                    crate::update::State::Checking => {
                        ui.add(egui::Spinner::new());
                    }
                    crate::update::State::UpToDate => {
                        ui.colored_label(GREEN, "Up to date");
                    }
                    crate::update::State::Available(u) => {
                        ui.colored_label(theme::accent(ui), format!("{} is available", u.version));
                        if ui.button("See what's new").clicked() {
                            util::open_url(&u.url);
                        }
                    }
                    crate::update::State::Failed(e) => {
                        ui.colored_label(RED, e.lines().next().unwrap_or("Could not check"));
                    }
                    crate::update::State::Unknown => {}
                }
            });
            if check {
                // Checking by hand also counts as asking for the banner again.
                let mut seen = crate::update::load_seen();
                seen.dismissed.clear();
                crate::update::save_seen(&seen);
                self.update_requested = true;
            }
        });
        theme::section(ui, "Sounds", |ui| {
            theme::switch_row(
                ui,
                "Play a sound when something is saved",
                "A chime you can hear over a fullscreen game",
                &mut self.cfg.save_sound,
            );
            if self.cfg.save_sound {
                theme::divider(ui);
                theme::row(ui, "Volume", "", |ui| {
                    ui.add(egui::Slider::new(&mut self.cfg.sound_volume, 0..=100).suffix("%"));
                    if ui.button("Test").clicked() {
                        crate::sound::play_if(&self.cfg, crate::sound::Sound::Clip);
                    }
                });
                theme::divider(ui);
                theme::row(
                    ui,
                    "Notification sound",
                    "Plays when a clip is saved. Pick a file and drag the waveform to trim it.",
                    |ui| {
                        let name = match &self.cfg.notification_sound {
                            Some(p) => Path::new(p)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| p.clone()),
                            None => "Built-in chime".to_string(),
                        };
                        ui.horizontal(|ui| {
                            ui.label(name);
                            if ui.button("Choose…").clicked() {
                                self.pick_notification_sound();
                            }
                            if self.cfg.notification_sound.is_some() && ui.button("Use built-in").clicked() {
                                self.cfg.notification_sound = None;
                            }
                        });
                    },
                );
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new(format!("Settings file: {}", Config::path().display())).small().color(MUTED));
        if ui.button("Reset all settings to defaults").clicked() {
            let scale = self.cfg.ui_scale;
            self.cfg = Config { ui_scale: scale, ..Config::default() };
        }
    }

    fn pick_notification_sound(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Choose a notification sound")
            .add_filter("Audio", &["mp3", "wav", "ogg", "m4a", "flac"])
            .pick_file()
        else {
            return;
        };
        let Ok(info) = crate::util::probe(&path) else {
            self.toast("Could not read that file.", true);
            return;
        };
        if info.duration <= 0.0 {
            self.toast("Could not read that file.", true);
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.sound_decode = Some(rx);
        self.sound_trim = Some(SoundTrim {
            src: path.clone(),
            duration: info.duration,
            peaks: Vec::new(),
            loading: true,
            window: None,
            start: 0.0,
            end: info.duration,
        });
        std::thread::spawn(move || {
            let res = crate::sound::decode_peaks(&path, 0.0, info.duration, 1024)
                .map(|peaks| SoundTrim {
                    src: path.clone(),
                    duration: info.duration,
                    peaks,
                    loading: false,
                    window: None,
                    start: 0.0,
                    end: info.duration,
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
    }

    /// Waveform trimmer for the picked notification sound, shown over any settings page.
    fn sound_trim_modal(&mut self, ui: &mut egui::Ui) {
        // Poll the decode worker so the waveform fills in without blocking the UI.
        if let Some(rx) = self.sound_decode.take() {
            match rx.try_recv() {
                Ok(Ok(mut trim)) => {
                    if let Some(cur) = &self.sound_trim {
                        trim.start = cur.start;
                        trim.end = cur.end;
                    }
                    self.sound_trim = Some(trim);
                }
                Ok(Err(e)) => {
                    self.toast(format!("Could not read that file: {e}"), true);
                    self.sound_trim = None;
                }
                Err(TryRecvError::Empty) => self.sound_decode = Some(rx),
                Err(TryRecvError::Disconnected) => self.sound_decode = None,
            }
        }

        let (dur, mut start, mut end, peaks, path, mut window, loading) = match &self.sound_trim {
            Some(t) => (t.duration, t.start, t.end, t.peaks.clone(), t.src.clone(), t.window, t.loading),
            None => return,
        };

        let mut apply = false;
        let mut cancel = false;
        let mut play = false;
        let mut new_window: Option<Option<(f64, f64)>> = None;

        if loading {
            egui::Window::new("Trim the notification sound")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui, |ui| {
                    ui.spacing();
                    ui.add(egui::Spinner::new());
                    ui.label("Decoding the waveform…");
                });
            return;
        }

        let peaks: &[f32] = &peaks;

        egui::Window::new("Trim the notification sound")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui, |ui| {
                let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
                ui.label(RichText::new(format!("Trimming \"{}\" ({:.1} s total)", name, dur)).weak());
                ui.add_space(4.0);

                // Zoom presets, centred on the current selection.
                let mid = (start + end) / 2.0;
                let window_for = |span: f64| {
                    if dur <= span {
                        None
                    } else {
                        let ws = (mid - span / 2.0).clamp(0.0, dur - span);
                        Some((ws, (ws + span).min(dur)))
                    }
                };
                ui.label(RichText::new("Zoom").small().color(MUTED));
                ui.horizontal_wrapped(|ui| {
                    let whole_selected = window.is_none();
                    let whole = egui::Button::new(RichText::new("Whole").color(if whole_selected {
                        Color32::WHITE
                    } else {
                        MUTED
                    }))
                    .fill(if whole_selected { theme::accent(ui) } else { Color32::TRANSPARENT })
                    .stroke(egui::Stroke::NONE);
                    if ui.add(whole).clicked() {
                        new_window = Some(None);
                    }
                    for secs in [5.0, 10.0, 30.0, 60.0] {
                        let selected = window.map(|(a, b)| (b - a - secs).abs() < 0.01).unwrap_or(false);
                        let label = format!("{secs:.0} s");
                        let button = egui::Button::new(RichText::new(&label).color(if selected {
                            Color32::WHITE
                        } else {
                            MUTED
                        }))
                        .fill(if selected { theme::accent(ui) } else { Color32::TRANSPARENT })
                        .stroke(egui::Stroke::NONE);
                        if ui.add(button).clicked() {
                            new_window = Some(window_for(secs));
                        }
                    }
                });
                ui.add_space(4.0);

                let (resp, painter) =
                    ui.allocate_painter(egui::Vec2::new(ui.available_width().min(700.0), 130.0), egui::Sense::DRAG);
                let rect = resp.rect;
                let center = rect.center().y;
                let half = rect.height() * 0.35;
                let (ws, we) = window.unwrap_or((0.0, dur));
                let span = (we - ws).max(0.01);
                let x_of = |t: f64| rect.left() + ((t - ws) / span).clamp(0.0, 1.0) as f32 * rect.width();
                let t_of = |x: f32| ws + ((x - rect.left()) as f64 / rect.width() as f64 * span).clamp(0.0, dur);

                let n = peaks.len().max(1);
                let bar_w = (rect.width() / n as f32).max(1.0);
                let sel_l = x_of(start);
                let sel_r = x_of(end);
                painter.rect_filled(rect, 4.0, theme::BAR);
                for i in 0..n {
                    let x = rect.left() + (i as f32 + 0.5) * bar_w;
                    let h = peaks[i] * half;
                    let inside = x >= sel_l && x <= sel_r;
                    let color = if inside { theme::accent(ui) } else { theme::MUTED.gamma_multiply(0.5) };
                    painter.rect_filled(
                        egui::Rect {
                            min: egui::Pos2::new(x - bar_w * 0.5, center - h),
                            max: egui::Pos2::new(x + bar_w * 0.5, center + h),
                        },
                        0.0,
                        color,
                    );
                }
                for t in [start, end] {
                    let gx = x_of(t);
                    painter.line_segment(
                        [egui::Pos2::new(gx, center - half * 1.1), egui::Pos2::new(gx, center + half * 1.1)],
                        egui::Stroke::new(2.5, theme::accent(ui)),
                    );
                    painter.rect_filled(
                        egui::Rect {
                            min: egui::Pos2::new(gx - 4.5, center - 4.5),
                            max: egui::Pos2::new(gx + 4.5, center + 4.5),
                        },
                        2.0,
                        theme::accent(ui),
                    );
                }

                if resp.drag_started() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let t = t_of(p.x);
                        let kind = if (p.x - x_of(start)).abs() <= 6.0 {
                            SoundDrag::Start(t)
                        } else if (p.x - x_of(end)).abs() <= 6.0 {
                            SoundDrag::End(t)
                        } else if t >= start && t <= end {
                            SoundDrag::Move { press_t: t, offset: t - start }
                        } else {
                            SoundDrag::New(t)
                        };
                        self.sound_drag = Some(SoundDragState { kind, accum: 0.0 });
                    }
                }
                if resp.drag_stopped() {
                    self.sound_drag = None;
                }
                if let Some(d) = &mut self.sound_drag {
                    if resp.dragged() {
                        d.accum += resp.drag_delta().x;
                        let press_t = match d.kind {
                            SoundDrag::Start(t) | SoundDrag::End(t) | SoundDrag::New(t) => t,
                            SoundDrag::Move { press_t, .. } => press_t,
                        };
                        let t = t_of(x_of(press_t) + d.accum);
                        let min_len = 0.25;
                        match d.kind {
                            SoundDrag::Start(_) => {
                                start = t.clamp(0.0, (end - min_len).max(0.0));
                            }
                            SoundDrag::End(_) => {
                                end = t.clamp(start + min_len, dur);
                            }
                            SoundDrag::Move { offset, .. } => {
                                let len = end - start;
                                start = (t - offset).clamp(0.0, dur - len);
                                end = start + len;
                            }
                            SoundDrag::New(anchor) => {
                                let (mut a, mut b) = if t >= anchor { (anchor, t) } else { (t, anchor) };
                                if b - a < min_len {
                                    if t >= anchor {
                                        b = (a + min_len).min(dur);
                                    } else {
                                        a = (b - min_len).max(0.0);
                                    }
                                }
                                start = a.clamp(0.0, dur);
                                end = b.clamp(0.0, dur);
                                if end - start < min_len {
                                    end = (start + min_len).min(dur);
                                    start = (end - min_len).max(0.0);
                                }
                            }
                        }
                        start = start.clamp(0.0, dur - min_len);
                        end = end.clamp(start + min_len, dur);
                        // Pan the window along when a handle reaches its edge.
                        let margin: f32 = 12.0;
                        if let Some(p) = resp.interact_pointer_pos() {
                            let delta_t = d.accum as f64 / rect.width() as f64 * span;
                            if matches!(d.kind, SoundDrag::Start(_)) && p.x <= rect.left() + margin && ws > 0.0 {
                                let mut nws = (ws + delta_t).max(0.0);
                                let nwe = (nws + span).min(dur);
                                nws = (nwe - span).max(0.0);
                                window = Some((nws, nwe));
                            } else if matches!(d.kind, SoundDrag::End(_)) && p.x >= rect.right() - margin && we < dur {
                                let mut nwe = (we + delta_t).min(dur);
                                let nws = (nwe - span).max(0.0);
                                nwe = (nws + span).min(dur);
                                window = Some((nws, nwe));
                            }
                        }
                    }
                }

                ui.add_space(6.0);
                ui.label(format!("Start {:.1} s   End {:.1} s   Length {:.1} s", start, end, end - start));
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Drag the edges or across the waveform. Play to preview.")
                        .small()
                        .color(theme::MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    play = ui.button("Play selection").clicked();
                    if ui.button("Reset").clicked() {
                        start = 0.0;
                        end = dur;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                    apply = ui.add(theme::primary("Trim & use")).clicked();
                });
            });

        if play {
            crate::sound::play_range(&path, start, end - start, self.cfg.sound_volume);
        }
        if cancel {
            self.sound_trim = None;
            self.sound_drag = None;
        }
        if apply {
            match crate::sound::import_range(&path, start, end - start) {
                Ok(path) => {
                    self.cfg.notification_sound = Some(path.to_string_lossy().into_owned());
                    if let Err(e) = self.cfg.save() {
                        self.toast(format!("Could not save settings: {e:#}"), true);
                    }
                    *self.shared.config.lock().unwrap() = self.cfg.clone();
                    self.toast("Notification sound set", false);
                }
                Err(e) => self.toast(format!("Could not trim the sound: {e:#}"), true),
            }
            self.sound_trim = None;
            self.sound_drag = None;
        }
        if let Some(w) = new_window {
            if let Some(t) = self.sound_trim.as_mut() {
                t.window = w;
                t.loading = true;
                t.peaks.clear();
            }
            let path = path.clone();
            let (ws, we) = w.unwrap_or((0.0, dur));
            let (tx, rx) = std::sync::mpsc::channel();
            self.sound_decode = Some(rx);
            std::thread::spawn(move || {
                let res = crate::sound::decode_peaks(&path, ws, we, 1024)
                    .map(|peaks| SoundTrim {
                        src: path,
                        duration: dur,
                        peaks,
                        loading: false,
                        window: w,
                        start: 0.0,
                        end: dur,
                    })
                    .map_err(|e| e.to_string());
                let _ = tx.send(res);
            });
        } else if let Some(t) = self.sound_trim.as_mut() {
            t.start = start;
            t.end = end;
            t.window = window;
        }
    }

    fn settings_replay(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg;
        theme::section(ui, "Replay buffer", |ui| {
            theme::row(ui, "Clip length", "How far back a saved clip goes", |ui| {
                theme::segmented(
                    ui,
                    &mut c.clip_seconds,
                    &[(15, "15 s"), (30, "30 s"), (60, "1 min"), (120, "2 min"), (300, "5 min")],
                );
                ui.add(egui::DragValue::new(&mut c.clip_seconds).range(5..=3600).suffix(" s"));
            });
            theme::divider(ui);
            theme::row(ui, "Keep buffer in", "RAM is kinder to your drive", |ui| {
                theme::segmented(ui, &mut c.buffer_in_ram, &[(true, "RAM"), (false, "Disk")]);
            });
            let secs = c.buffer_seconds();
            let mbps = match c.rate_control {
                RateControl::Bitrate => c.bitrate_kbps as f64 / 1000.0,
                RateControl::Quality => [8.0, 14.0, 22.0, 35.0][c.quality.index()] * c.fps as f64 / 60.0,
            };
            ui.label(
                RichText::new(format!(
                    "Holds {} (the longest clip any hotkey saves), about {}.",
                    fmt_secs(secs),
                    util::human_size((mbps * 1e6 / 8.0 * secs as f64) as u64)
                ))
                .small()
                .color(MUTED),
            );
        });
    }

    fn settings_capture(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        let mut refresh = false;
        let c = &mut self.cfg;
        theme::section(ui, "Picture", |ui| {
            let hint = if cfg!(windows) { "A whole screen, or only your game" } else { "Which screen to record" };
            theme::row(ui, "Capture", hint, |ui| {
                choice_combo(ui, "capture", &mut c.capture_source, sys.map(|s| s.captures.as_slice()));
                if cfg!(windows) {
                    refresh |= ui.button("Refresh").on_hover_text("Look for newly opened games").clicked();
                }
            });
            if cfg!(windows) && crate::recorder::game::is_game_source(&c.capture_source) {
                ui.label(
                    RichText::new(
                        "Nothing is recorded until the game is open. For a windowed game, open it, press Refresh and pick it by name.",
                    )
                    .small()
                    .color(MUTED),
                );
            }
            theme::divider(ui);
            theme::row(ui, "Resolution", "Lower makes smaller files", |ui| {
                egui::ComboBox::from_id_salt("res").selected_text(c.resolution.label()).show_ui(ui, |ui| {
                    for r in Resolution::ALL {
                        ui.selectable_value(&mut c.resolution, r, r.label());
                    }
                });
            });
            theme::divider(ui);
            theme::row(ui, "Frame rate", "Frames per second", |ui| {
                theme::segmented(ui, &mut c.fps, &[(30, "30"), (60, "60"), (120, "120"), (144, "144")]);
                ui.add(egui::DragValue::new(&mut c.fps).range(10..=240).suffix(" fps"));
            });
            theme::divider(ui);
            theme::row(ui, "Rate control", "Quality keeps the look steady; bitrate keeps the size steady", |ui| {
                theme::segmented(
                    ui,
                    &mut c.rate_control,
                    &[(RateControl::Quality, "Quality"), (RateControl::Bitrate, "Bitrate")],
                );
            });
            theme::divider(ui);
            match c.rate_control {
                RateControl::Quality => theme::row(ui, "Quality", "Higher means bigger files", |ui| {
                    let options: Vec<_> = QualityPreset::ALL.iter().map(|q| (*q, q.label())).collect();
                    theme::segmented(ui, &mut c.quality, &options);
                }),
                RateControl::Bitrate => theme::row(ui, "Bitrate", "Data per second of video", |ui| {
                    ui.add(egui::DragValue::new(&mut c.bitrate_kbps).range(1000..=150_000).speed(100).suffix(" kbps"));
                }),
            }
            theme::divider(ui);
            theme::switch_row(ui, "Record mouse cursor", "", &mut c.record_cursor);
        });
        theme::section(ui, "Format", |ui| {
            theme::row(ui, "Codec", "Automatic suits most people", |ui| {
                choice_combo(ui, "codec", &mut c.codec, sys.map(|s| s.codecs.as_slice()));
            });
            theme::divider(ui);
            theme::row(ui, "File type", "MP4 plays everywhere; MKV survives crashes", |ui| {
                theme::segmented(ui, &mut c.container, &[(Container::Mp4, "MP4"), (Container::Mkv, "MKV")]);
            });
            theme::divider(ui);
            theme::switch_row(ui, "Constant frame rate", "Some video editors need it", &mut c.constant_framerate);
            theme::divider(ui);
            theme::row(ui, "Capture backend", "The program that does the recording", |ui| {
                egui::ComboBox::from_id_salt("backend")
                    .selected_text(match c.backend {
                        Backend::Auto => "Automatic",
                        Backend::Gsr => "gpu-screen-recorder",
                        Backend::Ffmpeg => "ffmpeg",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.backend, Backend::Auto, "Automatic");
                        if cfg!(target_os = "linux") {
                            ui.selectable_value(&mut c.backend, Backend::Gsr, "gpu-screen-recorder (X11 + Wayland)");
                        }
                        ui.selectable_value(&mut c.backend, Backend::Ffmpeg, "ffmpeg");
                    });
            });
            if let Some(err) = sys.and_then(|s| s.backend_error.as_ref()) {
                ui.colored_label(RED, err);
            }
            if cfg!(windows) && !crate::recorder::game::is_game_source(&c.capture_source) {
                theme::divider(ui);
                theme::row(ui, "Capture method", "Try GDI if clips come out black", |ui| {
                    theme::segmented(
                        ui,
                        &mut c.windows_capture,
                        &[(WindowsCapture::Ddagrab, "Desktop Duplication"), (WindowsCapture::Gdigrab, "GDI")],
                    );
                });
            }
        });
        if refresh {
            self.refresh_sysinfo();
        }
    }

    fn settings_nvenc(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        // Only worth showing where there is an NVIDIA encoder to tune. This runs on every
        // redraw, so it must only read what was gathered in the background.
        if !sys.is_some_and(|s| s.nvidia) {
            return;
        }
        let c = &mut self.cfg;
        theme::section(ui, "NVIDIA encoder", |ui| {
            theme::row(ui, "Speed / quality", "Used when recording with NVENC", |ui| {
                egui::ComboBox::from_id_salt("nvenc_preset")
                    .selected_text(c.nvenc_preset.label())
                    .width(ui.available_width().min(300.0))
                    .truncate()
                    .show_ui(ui, |ui| {
                        for p in NvencPreset::ALL {
                            ui.selectable_value(&mut c.nvenc_preset, p, p.label());
                        }
                    });
            });
            theme::divider(ui);
            theme::row(ui, "Multi-pass", "More passes use more of the GPU", |ui| {
                egui::ComboBox::from_id_salt("nvenc_multipass")
                    .selected_text(c.nvenc_multipass.label())
                    .width(ui.available_width().min(300.0))
                    .truncate()
                    .show_ui(ui, |ui| {
                        for m in NvencMultipass::ALL {
                            ui.selectable_value(&mut c.nvenc_multipass, m, m.label());
                        }
                    });
            });
            theme::divider(ui);
            theme::switch_row(
                ui,
                "Spatial adaptive quantization",
                "Slightly sharper, about 18% larger files",
                &mut c.nvenc_spatial_aq,
            );
        });
    }

    fn settings_audio(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        let mut refresh = false;
        let c = &mut self.cfg;
        theme::section(ui, "Sources", |ui| {
            theme::switch_row(ui, "System audio", "Everything you hear", &mut c.record_system_audio);
            if c.record_system_audio {
                theme::row(ui, "Output device", "", |ui| {
                    choice_combo(ui, "sysaudio", &mut c.system_audio_device, sys.map(|s| s.outputs.as_slice()));
                });
            }
            theme::divider(ui);
            theme::switch_row(ui, "Microphone", "Your voice", &mut c.record_mic);
            if c.record_mic {
                theme::row(ui, "Input device", "", |ui| {
                    choice_combo(ui, "mic", &mut c.mic_device, sys.map(|s| s.inputs.as_slice()));
                });
                theme::switch_row(
                    ui,
                    "Mute microphone",
                    "Silences the mic on clips and recordings saved from now on",
                    &mut c.mic_muted,
                );
                theme::switch_row(
                    ui,
                    "Noise suppression",
                    "Reduces steady background noise on the mic track when saving",
                    &mut c.noise_suppression,
                );
            }
            theme::divider(ui);
            theme::switch_row(
                ui,
                "Separate tracks for system audio and mic",
                "Lets you adjust or mute your voice later in a video editor",
                &mut c.separate_audio_tracks,
            );
        });
        theme::section(ui, "App tracks", |ui| {
            let Some(playing) = sys.and_then(|s| s.apps.as_ref()) else {
                ui.label(RichText::new("Needs gpu-screen-recorder on Linux, or Windows.").color(MUTED));
                return;
            };
            ui.label(
                RichText::new(
                    "Each app you switch on is recorded on its own track and left out of system audio. \
                     To record only those apps, turn System audio off.",
                )
                .small()
                .color(MUTED),
            );
            #[cfg(windows)]
            ui.label(
                RichText::new("Needs Windows 10 version 2004 or newer. With two or more apps, Windows system sounds are not recorded.")
                    .small()
                    .color(MUTED),
            );
            let mut names = c.app_audio_tracks.clone();
            for app in playing {
                if !names.iter().any(|n| n.eq_ignore_ascii_case(app)) {
                    names.push(app.clone());
                }
            }
            if names.is_empty() {
                ui.label("No apps are playing sound right now.");
            }
            for name in names {
                theme::divider(ui);
                let mut on = c.app_audio_tracks.iter().any(|a| a.eq_ignore_ascii_case(&name));
                let before = on;
                theme::switch_row(ui, &name, "", &mut on);
                if on != before {
                    if on {
                        c.app_audio_tracks.push(name.clone());
                    } else {
                        c.app_audio_tracks.retain(|a| !a.eq_ignore_ascii_case(&name));
                    }
                }
            }
            theme::divider(ui);
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_app).hint_text("App name").desired_width(180.0));
                let name = self.new_app.trim().to_string();
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Add")).clicked() {
                    c.app_audio_tracks.push(name);
                    self.new_app.clear();
                }
                refresh |= ui.button("Refresh list").clicked();
            });
        });
        theme::section(ui, "Sound quality", |ui| {
            theme::row(ui, "Audio codec", "AAC plays everywhere", |ui| {
                theme::segmented(ui, &mut c.audio_codec, &[(AudioCodec::Aac, "AAC"), (AudioCodec::Opus, "Opus")]);
                ui.add(egui::DragValue::new(&mut c.audio_bitrate_kbps).range(64..=320).suffix(" kbps"));
            });
        });
        if refresh {
            self.refresh_sysinfo();
        }
    }

    fn settings_hotkeys(&mut self, ui: &mut egui::Ui) {
        let unavailable = self.hotkeys.borrow().mode() == Mode::Unavailable;
        let color = if unavailable { YELLOW } else { MUTED };
        ui.label(RichText::new(self.hotkeys.borrow().status()).color(color));
        let default_secs = self.cfg.clip_seconds;
        let mut remove = None;
        let mut start_capture = None;
        theme::section(ui, "Your keys", |ui| {
            for (i, b) in self.cfg.hotkeys.iter_mut().enumerate() {
                if i > 0 {
                    theme::divider(ui);
                }
                ui.horizontal_wrapped(|ui| {
                    let capturing = self.capture_bind == Some(i);
                    let label = if capturing {
                        "Press a key… (Esc cancels)".to_string()
                    } else if b.hotkey.is_empty() {
                        "Not set".into()
                    } else {
                        b.hotkey.clone()
                    };
                    let btn = egui::Button::new(RichText::new(label).monospace()).min_size(Vec2::new(180.0, 0.0));
                    if ui.add(btn.selected(capturing)).on_hover_text("Click, then press the key combination").clicked()
                    {
                        start_capture = Some(i);
                    }
                    egui::ComboBox::from_id_salt(("action", i))
                        .selected_text(b.action.label(default_secs))
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            let is_clip = matches!(b.action, Action::SaveClip { .. });
                            if ui.selectable_label(is_clip, "Save clip").clicked() && !is_clip {
                                b.action = Action::SaveClip { seconds: 0 };
                            }
                            ui.selectable_value(&mut b.action, Action::Screenshot, "Screenshot");
                            ui.selectable_value(&mut b.action, Action::ToggleRecording, "Start/stop recording");
                            ui.selectable_value(&mut b.action, Action::ToggleMic, "Mute microphone");
                        });
                    if let Action::SaveClip { seconds } = &mut b.action {
                        let mut custom = *seconds != 0;
                        if ui.checkbox(&mut custom, "Own length").changed() {
                            *seconds = if custom { 60 } else { 0 };
                        }
                        if custom {
                            ui.add(egui::DragValue::new(seconds).range(5..=3600).suffix(" s"));
                        }
                    }
                    if ui.button("Remove").clicked() {
                        remove = Some(i);
                    }
                });
            }
            theme::divider(ui);
            if ui.button("Add hotkey").clicked() {
                self.cfg.hotkeys.push(Bind { hotkey: String::new(), action: Action::SaveClip { seconds: 0 } });
            }
            ui.label(
                RichText::new("Tip: give clip keys different lengths, e.g. F8 = 30 s and Shift+F8 = 5 min. Keys like PrintScreen or Mouse4 can be typed into config.toml.")
                    .small()
                    .color(MUTED),
            );
        });
        if let Some(i) = remove {
            self.cfg.hotkeys.remove(i);
        }
        if let Some(i) = start_capture {
            self.capture_bind = Some(i);
            let live = self.shared.config();
            self.hotkeys.borrow_mut().suspend(true, &live.hotkeys);
        }
        #[cfg(target_os = "linux")]
        self.hotkey_fallbacks(ui);
    }

    /// The two ways to get hotkeys when the desktop can't provide them.
    #[cfg(target_os = "linux")]
    fn hotkey_fallbacks(&mut self, ui: &mut egui::Ui) {
        use crate::keybinds::{self, Desktop};
        let wayland = util::is_wayland();
        let needed = self.hotkeys.borrow().mode() == Mode::Unavailable;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::CollapsingHeader::new("Other ways to set up hotkeys").default_open(needed).show(ui, |ui| {
                let desktop = Desktop::current();
                ui.label(RichText::new(format!("Keybinds in {}", desktop.name())).strong());
                ui.label(RichText::new(desktop.instructions()).weak());
                if ui.button("Copy keybinds").clicked() {
                    ui.ctx().copy_text(keybinds::snippet(desktop, &self.cfg.hotkeys, &keybinds::program()));
                    self.toast("Keybinds copied to the clipboard", false);
                }
                if !wayland {
                    return;
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Keyboard access").strong());
                ui.label(
                    RichText::new(
                        "Lets NimbleClips see your hotkeys directly, on any desktop. It asks for your password once. \
                     The catch: any program you run could then read your key presses.",
                    )
                    .weak(),
                );
                let busy = self.access_busy.load(Ordering::SeqCst);
                if crate::access::is_granted_by_us() {
                    if ui.add_enabled(!busy, egui::Button::new("Remove keyboard access")).clicked() {
                        self.change_access(false);
                    }
                } else if ui.add_enabled(!busy && needed, egui::Button::new("Allow keyboard access…")).clicked() {
                    self.change_access(true);
                }
            });
        });
    }

    #[cfg(target_os = "linux")]
    fn change_access(&mut self, grant: bool) {
        self.access_busy.store(true, Ordering::SeqCst);
        let (busy, result, ctx) = (self.access_busy.clone(), self.access_result.clone(), self.shared.ctx());
        std::thread::spawn(move || {
            let r = if grant { crate::access::grant() } else { crate::access::revoke() };
            *result.lock().unwrap() = Some((grant, r.map_err(|e| format!("{e:#}"))));
            busy.store(false, Ordering::SeqCst);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn capture_hotkey(&mut self, ctx: &egui::Context) {
        let Some(i) = self.capture_bind else { return };
        let mut result: Option<Option<String>> = None;
        ctx.input(|inp| {
            for ev in &inp.events {
                match ev {
                    egui::Event::Key { key: egui::Key::Escape, pressed: true, modifiers, .. }
                        if modifiers.is_none() =>
                    {
                        result = Some(None);
                    }
                    egui::Event::Key { key, pressed: true, modifiers, .. } => {
                        if let Some(hk) = Hotkey::from_egui(*key, *modifiers) {
                            result = Some(Some(hk.to_string()));
                        }
                    }
                    egui::Event::PointerButton { button, pressed: true, modifiers, .. } => {
                        let name = match button {
                            egui::PointerButton::Extra1 => "Mouse4",
                            egui::PointerButton::Extra2 => "Mouse5",
                            _ => continue,
                        };
                        let hk = Hotkey {
                            ctrl: modifiers.ctrl,
                            shift: modifiers.shift,
                            alt: modifiers.alt,
                            meta: false,
                            key: name.into(),
                        };
                        result = Some(Some(hk.to_string()));
                    }
                    _ => {}
                }
            }
        });
        if let Some(r) = result {
            if let (Some(hk), Some(b)) = (r, self.cfg.hotkeys.get_mut(i)) {
                b.hotkey = hk;
            }
            self.capture_bind = None;
            let live = self.shared.config();
            self.hotkeys.borrow_mut().suspend(false, &live.hotkeys);
        }
    }

    fn settings_games(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        // Names we have seen: from saved clips, and (on Windows) what is open now.
        let mut known: Vec<String> = self.entries.iter().map(|e| e.game.clone()).filter(|g| !g.is_empty()).collect();
        if let Some(sys) = sys {
            known.extend(sys.captures.iter().filter_map(|c| {
                c.id.strip_prefix(crate::recorder::game::APP).map(|exe| exe.trim_end_matches(".exe").to_string())
            }));
        }
        known.sort_by_key(|n| n.to_lowercase());
        known.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        known.retain(|n| self.cfg.profile(n).is_none() && n != "Desktop" && n != "Recording");

        let note = if cfg!(windows) {
            "Frame rate, quality and resolution apply when Recording > Capture is set to record only the game."
        } else {
            "A game's clip length is used when its window is in front as you save."
        };
        ui.label(RichText::new(note).color(MUTED));
        let usual = self.cfg.clip_seconds;
        let mut remove = None;
        for (i, game) in self.cfg.games.iter_mut().enumerate() {
            theme::section(ui, &game.name.clone(), |ui| {
                ui.push_id(i, |ui| {
                    theme::row(ui, "Clip length", "Hotkeys with their own length keep it", |ui| {
                        let text = |s: u32| if s == 0 { format!("Usual ({})", fmt_secs(usual)) } else { fmt_secs(s) };
                        egui::ComboBox::from_id_salt("len").selected_text(text(game.clip_seconds)).show_ui(ui, |ui| {
                            for s in [0, 15, 30, 60, 120, 180, 300, 600] {
                                ui.selectable_value(&mut game.clip_seconds, s, text(s));
                            }
                        });
                    });
                    if cfg!(windows) {
                        theme::divider(ui);
                        theme::row(ui, "Frame rate", "", |ui| {
                            let text = |f: u32| if f == 0 { "Usual".to_string() } else { format!("{f} fps") };
                            egui::ComboBox::from_id_salt("fps").selected_text(text(game.fps)).show_ui(ui, |ui| {
                                for f in [0, 30, 60, 120, 144] {
                                    ui.selectable_value(&mut game.fps, f, text(f));
                                }
                            });
                        });
                        theme::divider(ui);
                        theme::row(ui, "Quality", "", |ui| {
                            let selected = game.quality.map_or("Usual", |q| q.label());
                            egui::ComboBox::from_id_salt("quality").selected_text(selected).show_ui(ui, |ui| {
                                ui.selectable_value(&mut game.quality, None, "Usual");
                                for q in QualityPreset::ALL {
                                    ui.selectable_value(&mut game.quality, Some(q), q.label());
                                }
                            });
                        });
                        theme::divider(ui);
                        theme::row(ui, "Resolution", "", |ui| {
                            let selected = game.resolution.map_or("Usual", |r| r.label());
                            egui::ComboBox::from_id_salt("res").selected_text(selected).show_ui(ui, |ui| {
                                ui.selectable_value(&mut game.resolution, None, "Usual");
                                for r in Resolution::ALL {
                                    ui.selectable_value(&mut game.resolution, Some(r), r.label());
                                }
                            });
                        });
                    }
                    theme::divider(ui);
                    if ui.button("Remove").clicked() {
                        remove = Some(i);
                    }
                });
            });
        }
        if let Some(i) = remove {
            self.cfg.games.remove(i);
        }
        let mut add = None;
        theme::section(ui, "Add a game", |ui| {
            ui.horizontal_wrapped(|ui| {
                if !known.is_empty() {
                    egui::ComboBox::from_id_salt("known_game")
                        .selected_text("Pick from your clips")
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            for name in &known {
                                if ui.selectable_label(false, name).clicked() {
                                    add = Some(name.clone());
                                }
                            }
                        });
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_game).hint_text("Or type its name").desired_width(180.0),
                );
                let typed = self.new_game.trim();
                if ui.add_enabled(!typed.is_empty(), egui::Button::new("Add")).clicked() {
                    add = Some(typed.to_string());
                    self.new_game.clear();
                }
            });
        });
        if let Some(name) = add
            && self.cfg.profile(&name).is_none()
        {
            self.cfg.games.push(GameProfile { name, ..Default::default() });
        }
    }

    fn settings_storage(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg;
        theme::section(ui, "Clips folder", |ui| {
            let mut s = c.output_dir.to_string_lossy().into_owned();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut s)
                        .margin(egui::Margin::symmetric(10, 7))
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                c.output_dir = PathBuf::from(s);
            }
            theme::divider(ui);
            theme::switch_row(ui, "Sort by game", "A folder for each game or app", &mut c.organize_by_game);
        });
        theme::section(ui, "Space", |ui| {
            let free = util::free_space(&c.output_dir);
            if let Some(bytes) = free {
                ui.label(RichText::new(format!("{} free on this drive", util::human_size(bytes))).color(MUTED));
                theme::divider(ui);
            }
            let mut warn = c.low_disk_gb > 0.0;
            let before = warn;
            theme::switch_row(ui, "Warn when space runs low", "Shows a warning before the drive fills up", &mut warn);
            if warn != before {
                c.low_disk_gb = if warn { 5.0 } else { 0.0 };
            }
            if warn {
                theme::row(ui, "Warn below", "", |ui| {
                    ui.add(egui::DragValue::new(&mut c.low_disk_gb).range(0.5..=2000.0).speed(0.5).suffix(" GB"));
                });
            }
            theme::divider(ui);
            let mut on = c.max_storage_gb > 0.0;
            let before = on;
            theme::switch_row(
                ui,
                "Limit storage",
                "Delete the oldest clips when full. Favorites and screenshots are kept.",
                &mut on,
            );
            if on != before {
                c.max_storage_gb = if on { 50.0 } else { 0.0 };
            }
            if on {
                theme::row(ui, "Limit", "", |ui| {
                    ui.add(egui::DragValue::new(&mut c.max_storage_gb).range(1.0..=10_000.0).suffix(" GB"));
                });
            }
        });
    }

    fn settings_setup(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        let Some(sys) = sys else {
            ui.add(egui::Spinner::new());
            return;
        };
        theme::section(ui, "Results", |ui| {
            for (i, c) in sys.checks.iter().enumerate() {
                if i > 0 {
                    theme::divider(ui);
                }
                let (mark, color) = match c.level {
                    Level::Ok => ("OK", GREEN),
                    Level::Warn => ("Warning", YELLOW),
                    Level::Missing => ("Missing", RED),
                };
                let (mut mark, mut color, mut detail) = (mark, color, c.detail.clone());
                // Only the running app knows whether its hotkeys actually got set up.
                if c.name == "Global hotkeys" {
                    (mark, color, detail) = match self.hotkeys.borrow().mode() {
                        Mode::Portal => ("OK", GREEN, "provided by your desktop".into()),
                        Mode::InputDevices => ("OK", GREEN, "reading keyboards directly".into()),
                        Mode::Global => ("OK", GREEN, "registered with the system".into()),
                        Mode::Starting => ("Waiting", YELLOW, "waiting for your desktop".into()),
                        Mode::Unavailable => ("Warning", YELLOW, "not set up; see the Hotkeys tab".into()),
                    };
                }
                ui.horizontal_wrapped(|ui| {
                    theme::pill(ui, mark, color);
                    ui.label(RichText::new(c.name).strong().color(STRONG));
                    ui.label(RichText::new(detail).color(MUTED));
                });
                if let Some(fix) = &c.fix {
                    ui.add(egui::Label::new(RichText::new(fix).monospace()).selectable(true).wrap());
                }
            }
        });
        if let Some(error) = &sys.backend_error {
            ui.colored_label(RED, error);
        }
        if !sys.ffmpeg_found {
            ui.colored_label(
                YELLOW,
                format!(
                    "ffmpeg not found: thumbnails, trimming and compressing need it. {}",
                    crate::diag::ffmpeg_fix()
                ),
            );
        }
        if ui.button("Check again").clicked() {
            self.refresh_sysinfo();
        }
    }

    fn log_tab(&mut self, ui: &mut egui::Ui) {
        let app_log: Vec<String> = self.shared.log.lock().unwrap().iter().cloned().collect();
        let backend = self.shared.backend_log.lock().unwrap().clone();
        ui.label(RichText::new("Activity log").size(23.0).strong().color(STRONG));
        theme::divider(ui);
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            theme::section(ui, "NimbleClips", |ui| {
                for line in &app_log {
                    ui.label(RichText::new(line).monospace().small());
                }
            });
            theme::section(ui, "Capture process output", |ui| {
                let text = if backend.is_empty() { "No capture output yet." } else { &backend };
                ui.label(RichText::new(text).monospace().small());
            });
        });
    }
}

fn editor_room(width: f32) -> f32 {
    let sidebar = if width >= LIBRARY_SIDEBAR_BREAKPOINT { LIBRARY_SIDEBAR_WIDTH } else { 0.0 };
    width - sidebar - CARD_W - 48.0
}

/// The tick box in the corner of a card's picture.
fn tick_box(card: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_size(card.min + Vec2::new(8.0, card.height() - 54.0 - 28.0), Vec2::splat(20.0))
}

fn capture_settings_changed(a: &Config, b: &Config) -> bool {
    let strip = |c: &Config| {
        let mut c = c.clone();
        c.notifications = false;
        c.launch_on_startup = false;
        c.start_minimized = false;
        c.start_buffer_on_launch = false;
        c.organize_by_game = false;
        c.max_storage_gb = 0.0;
        c.clip_seconds = 0;
        c.ui_scale = 1.0;
        c.accent_color = [0x5b, 0x7c, 0xfa];
        c.close_to_tray = false;
        c.tray_hint_shown = false;
        c.save_sound = false;
        c.sound_volume = 0;
        c.notification_sound = None;
        c.check_updates = false;
        c.update_prereleases = false;
        c.low_disk_gb = 0.0;
        // Clip lengths matter only through the buffer length.
        c.games.iter_mut().for_each(|g| g.clip_seconds = 0);
        c.games.retain(|g| g.fps != 0 || g.quality.is_some() || g.resolution.is_some());
        // Hotkeys matter only through the buffer length.
        c.hotkeys.clear();
        c
    };
    strip(a) != strip(b) || a.buffer_seconds() != b.buffer_seconds()
}

fn choice_combo(ui: &mut egui::Ui, id: &str, value: &mut String, choices: Option<&[Choice]>) {
    let Some(choices) = choices else {
        ui.add(egui::Spinner::new());
        return;
    };
    let current = choices
        .iter()
        .find(|c| &c.id == value)
        .map(|c| c.label.clone())
        .unwrap_or_else(|| if value.is_empty() { "Default".into() } else { format!("{value} (not detected)") });
    egui::ComboBox::from_id_salt(id).selected_text(current).width(ui.available_width().min(300.0)).truncate().show_ui(
        ui,
        |ui| {
            for c in choices {
                ui.selectable_value(value, c.id.clone(), &c.label);
            }
        },
    );
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

fn thumb_worker(rx: Arc<Mutex<Receiver<PathBuf>>>, done: ImageSlot, ctx: egui::Context) {
    let dir = util::cache_dir().join("thumbs");
    let _ = std::fs::create_dir_all(&dir);
    loop {
        let Ok(path) = rx.lock().unwrap().recv() else { return };
        let meta = std::fs::metadata(&path).ok();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).hash(&mut h);
        meta.as_ref().map(|m| m.len()).hash(&mut h);
        let thumb = dir.join(format!("{:016x}.jpg", h.finish()));
        let is_image = matches!(
            path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
            Some("png" | "jpg" | "jpeg")
        );
        let mut duration = None;
        if !is_image {
            duration = util::probe(&path).ok().map(|i| i.duration);
        }
        if !thumb.exists() {
            let r = if is_image {
                image::open(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|img| Ok(img.thumbnail(480, 270).to_rgb8().save(&thumb)?))
            } else {
                let t = duration.map(|d| (d / 2.0).min(1.0)).unwrap_or(0.0);
                util::frame_at(&path, t, 480, &thumb)
            };
            if r.is_err() {
                done.lock().unwrap().push((path, None, duration));
                ctx.request_repaint();
                continue;
            }
        }
        let img = util::decode_image(&thumb).ok();
        done.lock().unwrap().push((path, img, duration));
        ctx.request_repaint();
    }
}

impl eframe::App for NimbleClipsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.window_closing(&ctx);
        if self.first_frame {
            self.first_frame = false;
            if self.start_minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
        }
        self.process_events(&ctx);
        self.capture_hotkey(&ctx);
        let dirty = self.shared.library_dirty.swap(false, Ordering::Relaxed);
        if dirty || self.last_scan.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
            self.rescan();
        }
        // Keep the recording timer and job progress moving.
        let status = self.shared.status.lock().unwrap().clone();
        if self.hotkeys.borrow().mode() == Mode::Starting
            || status.recording_since.is_some()
            || status.starting
            || !self.toasts.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        self.sync_zoom(&ctx);
        if let Some(tray) = &self.tray
            && self.last_tray_refresh.elapsed() > Duration::from_secs(1)
        {
            tray.refresh(&self.shared);
            self.last_tray_refresh = Instant::now();
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        let top = if ctx.content_rect().height() < 290.0 {
            theme::bar().inner_margin(egui::Margin::symmetric(10, 6))
        } else {
            theme::bar()
        };
        egui::Panel::top("top").frame(top).show(ui, |ui| self.top_bar(ui, &status));
        let setup_needed =
            self.sysinfo.lock().unwrap().as_ref().is_some_and(|s| s.checks.iter().any(|c| c.level == Level::Missing));
        let no_hotkeys = self.hotkeys.borrow().mode() == Mode::Unavailable;
        if (setup_needed || no_hotkeys) && self.tab != Tab::Settings {
            let (text, color, page) = if setup_needed {
                ("Something needed for recording isn't installed.", RED, Page::Check)
            } else {
                ("Global hotkeys aren't set up yet.", YELLOW, Page::Hotkeys)
            };
            let frame = theme::banner(color);
            egui::Panel::top("setup").frame(frame).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(color, text);
                    if ui.add(MenuButton::new("Show how to fix it")).clicked() {
                        self.tab = Tab::Settings;
                        self.page = page;
                    }
                });
            });
        }
        if std::mem::take(&mut self.update_requested) {
            // The settings page must be using the live switch, not unsaved edits.
            crate::update::check_in_background(&self.shared);
        }
        if self.tab != Tab::Library
            && let Some(player) = self.editor.as_mut().and_then(|e| e.player.as_mut())
            && player.playing()
        {
            player.pause();
        }
        self.notice_banners(ui);
        match self.tab {
            Tab::Library => self.library_view(ui),
            Tab::Settings => self.settings(ui),
            Tab::Log => {
                let center = egui::Frame::new().fill(theme::BG).inner_margin(16);
                egui::CentralPanel::default().frame(center).show(ui, |ui| self.log_tab(ui));
            }
        }
        self.notices(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // The recorder carries on without a window; main stops it if this is a real quit.
        *self.shared.ctx.lock().unwrap() = None;
    }
}
