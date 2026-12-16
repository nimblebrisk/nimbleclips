//! The window: status bar and controls, clip library with a trim/compress editor,
//! settings, and a log.

use crate::config::{
    Action, AudioCodec, Backend, Bind, Config, Container, NvencMultipass, NvencPreset, QualityPreset, RateControl,
    Resolution, WindowsCapture, fmt_secs,
};
use crate::diag::Level;
use crate::engine::{Cmd, Event, Shared};
use crate::hotkey::{Hotkey, Hotkeys, Mode};
use crate::library::{self, Entry, MediaKind};
use crate::recorder::{self, Choice, SysInfo};
use crate::util::{self, MediaInfo};
use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle, Vec2};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, UNIX_EPOCH};

const CARD_W: f32 = 232.0;
const THUMB_H: f32 = CARD_W * 9.0 / 16.0;
const CARD_H: f32 = THUMB_H + 46.0;
const ACCENT: Color32 = Color32::from_rgb(0x5b, 0x8d, 0xef);
const RED: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);
const GREEN: Color32 = Color32::from_rgb(0x46, 0xa7, 0x58);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Library,
    Settings,
    Log,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Clips,
    Recordings,
    Screenshots,
    Favorites,
}

enum Thumb {
    Loading,
    Ready(TextureHandle),
    Failed,
}

type ImageSlot = Arc<Mutex<Vec<(PathBuf, Option<ColorImage>, Option<f64>)>>>;

struct Editor {
    path: PathBuf,
    kind: MediaKind,
    info: Option<MediaInfo>,
    start: f64,
    end: f64,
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
}

pub struct NimbleClipsApp {
    shared: Arc<Shared>,
    tx: Sender<Cmd>,
    engine: Option<JoinHandle<()>>,
    hotkeys: Hotkeys,

    tab: Tab,
    filter: Filter,
    game: Option<String>,
    search: String,
    entries: Vec<Entry>,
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
    #[cfg(target_os = "linux")]
    access_busy: Arc<AtomicBool>,
    /// (was it a grant, outcome) of the last keyboard-access change.
    #[cfg(target_os = "linux")]
    access_result: Arc<Mutex<Option<(bool, Result<(), String>)>>>,
    toasts: Vec<(String, bool, Instant)>,
    first_frame: bool,
    start_minimized: bool,
}

impl NimbleClipsApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Arc<Shared>,
        tx: Sender<Cmd>,
        engine: JoinHandle<()>,
        minimized: bool,
    ) -> Self {
        let _ = shared.ctx.set(cc.egui_ctx.clone());
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let cfg = shared.config();
        let hotkeys = Hotkeys::start(tx.clone(), &cfg.hotkeys);
        shared.log(hotkeys.status());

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
            engine: Some(engine),
            hotkeys,
            tab: Tab::Library,
            filter: Filter::All,
            game: None,
            search: String::new(),
            entries: Vec::new(),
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
            #[cfg(target_os = "linux")]
            access_busy: Default::default(),
            #[cfg(target_os = "linux")]
            access_result: Default::default(),
            toasts: Vec::new(),
            first_frame: true,
        };
        app.refresh_sysinfo();
        app
    }

    fn refresh_sysinfo(&self) {
        let slot = self.sysinfo.clone();
        let cfg = self.shared.config();
        let ctx = self.shared.ctx.get().cloned();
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

    // ------------------------------------------------------------ events

    fn process_events(&mut self, ctx: &egui::Context) {
        let events: Vec<Event> = std::mem::take(&mut *self.shared.events.lock().unwrap());
        for e in events {
            match e {
                Event::Saved { path, kind } => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.toast(format!("{} saved: {name}", kind.noun()), false);
                }
                Event::Error(msg) => self.toast(msg, true),
                Event::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
        }
        for (path, img, duration) in std::mem::take(&mut *self.thumb_done.lock().unwrap()) {
            if let Some(d) = duration {
                if let Some(e) = self.entries.iter_mut().find(|e| e.path == path) {
                    e.duration = Some(d);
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
                    if self.hotkeys.retry_input() {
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
            (path.to_path_buf(), self.preview_done.clone(), self.preview_busy.clone(), self.shared.ctx.get().cloned());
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
        self.editor = Some(Editor {
            path: e.path.clone(),
            kind: e.kind,
            start: 0.0,
            end: dur,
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

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let status = self.shared.status.lock().unwrap().clone();
        let cfg = self.shared.config();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.heading(RichText::new("NimbleClips").strong());
            ui.add_space(12.0);
            let (color, text) = if let Some(since) = status.recording_since {
                (RED, format!("Recording {}", util::fmt_duration(since.elapsed().as_secs_f64())))
            } else if status.running {
                (GREEN, "Replay buffer on".to_string())
            } else if status.starting {
                (Color32::YELLOW, "Starting…".to_string())
            } else {
                (Color32::GRAY, "Replay buffer off".to_string())
            };
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 5.5, color);
            ui.label(RichText::new(text).strong());
            if !status.description.is_empty() && status.running {
                ui.label(RichText::new(&status.description).weak().small());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if status.running || status.starting {
                    if ui.button("Stop buffer").clicked() {
                        self.send(Cmd::StopBuffer);
                    }
                } else if ui.button("Start buffer").clicked() {
                    self.send(Cmd::StartBuffer);
                }
                let rec_label = if status.recording_since.is_some() { "Stop recording" } else { "Record" };
                let rec_btn = egui::Button::new(RichText::new(rec_label).color(if status.recording_since.is_some() {
                    RED
                } else {
                    Color32::LIGHT_GRAY
                }));
                if ui.add_enabled(status.running, rec_btn).clicked() {
                    self.send(Cmd::ToggleRecording);
                }
                if ui.add_enabled(status.running, egui::Button::new("Screenshot")).clicked() {
                    self.send(Cmd::Screenshot);
                }
                let clip_btn = egui::Button::new(
                    RichText::new(format!("Save clip ({})", fmt_secs(cfg.clip_seconds))).strong().color(Color32::WHITE),
                )
                .fill(ACCENT);
                if ui.add_enabled(status.running, clip_btn).clicked() {
                    self.send(Cmd::SaveClip(0));
                }
            });
        });
        if let Some(err) = &status.error
            && !status.running
        {
            ui.colored_label(RED, err.lines().next().unwrap_or(""));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Library, "Library");
            ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
            ui.selectable_value(&mut self.tab, Tab::Log, "Log");
        });
        ui.add_space(2.0);
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        let mut jobs = self.shared.jobs.lock().unwrap();
        jobs.retain(|j| !j.done || j.result.as_ref().is_some_and(|r| r.is_err()));
        for j in jobs.iter() {
            ui.horizontal(|ui| {
                ui.label(&j.label);
                match &j.result {
                    Some(Err(e)) => {
                        ui.colored_label(RED, e.lines().next().unwrap_or(""));
                    }
                    _ => {
                        ui.add(egui::ProgressBar::new(j.progress).desired_width(220.0).show_percentage());
                    }
                }
            });
        }
        drop(jobs);
        for (msg, err, _) in &self.toasts {
            ui.colored_label(if *err { RED } else { GREEN }, msg.lines().next().unwrap_or(""));
        }
        if self.hotkeys.mode() == Mode::Unavailable {
            ui.label(RichText::new("Global hotkeys unavailable. See Settings > Hotkeys.").weak().small());
        }
    }

    // ------------------------------------------------------------ library

    fn visible_entries(&self) -> Vec<Entry> {
        let q = self.search.to_lowercase();
        self.entries
            .iter()
            .filter(|e| match self.filter {
                Filter::All => true,
                Filter::Clips => e.kind == MediaKind::Clip,
                Filter::Recordings => e.kind == MediaKind::Recording,
                Filter::Screenshots => e.kind == MediaKind::Screenshot,
                Filter::Favorites => e.favorite,
            })
            .filter(|e| self.game.as_ref().is_none_or(|g| &e.game == g))
            .filter(|e| q.is_empty() || e.name().to_lowercase().contains(&q) || e.game.to_lowercase().contains(&q))
            .cloned()
            .collect()
    }

    fn library_sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search…").desired_width(f32::INFINITY));
        ui.add_space(6.0);
        let count = |k: Option<MediaKind>| self.entries.iter().filter(|e| k.is_none_or(|k| e.kind == k)).count();
        let favs = self.entries.iter().filter(|e| e.favorite).count();
        for (f, label) in [
            (Filter::All, format!("All ({})", count(None))),
            (Filter::Clips, format!("Clips ({})", count(Some(MediaKind::Clip)))),
            (Filter::Recordings, format!("Recordings ({})", count(Some(MediaKind::Recording)))),
            (Filter::Screenshots, format!("Screenshots ({})", count(Some(MediaKind::Screenshot)))),
            (Filter::Favorites, format!("Favorites ({favs})")),
        ] {
            ui.selectable_value(&mut self.filter, f, label);
        }
        ui.separator();
        ui.label(RichText::new("Games & apps").weak());
        let mut games: Vec<(String, usize)> = Vec::new();
        for e in &self.entries {
            if e.game.is_empty() {
                continue;
            }
            match games.iter_mut().find(|(g, _)| g == &e.game) {
                Some((_, n)) => *n += 1,
                None => games.push((e.game.clone(), 1)),
            }
        }
        games.sort_by_key(|a| a.0.to_lowercase());
        egui::ScrollArea::vertical().id_salt("games").show(ui, |ui| {
            if ui.selectable_label(self.game.is_none(), "Everything").clicked() {
                self.game = None;
            }
            for (g, n) in games {
                let sel = self.game.as_ref() == Some(&g);
                if ui.selectable_label(sel, format!("{g} ({n})")).clicked() {
                    self.game = if sel { None } else { Some(g) };
                }
            }
        });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(6.0);
            if ui.button("Open clips folder").clicked() {
                let dir = self.shared.config().output_dir;
                let _ = std::fs::create_dir_all(&dir);
                util::open_path(&dir);
            }
            let total: u64 = self.entries.iter().map(|e| e.size).sum();
            ui.label(
                RichText::new(format!("{} files · {}", self.entries.len(), util::human_size(total))).weak().small(),
            );
        });
    }

    fn library_grid(&mut self, ui: &mut egui::Ui) {
        let items = self.visible_entries();
        if items.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Nothing here yet").size(18.0));
                let hk = self
                    .shared
                    .config()
                    .hotkeys
                    .iter()
                    .find(|b| matches!(b.action, Action::SaveClip { .. }))
                    .map(|b| b.hotkey.clone());
                ui.label(match hk {
                    Some(h) => format!("Press {h} (or the Save clip button) to save the last moments of gameplay."),
                    None => "Use the Save clip button to save the last moments of gameplay.".into(),
                });
            });
            return;
        }
        let spacing = 10.0;
        let cols = (((ui.available_width() + spacing) / (CARD_W + spacing)).floor() as usize).max(1);
        let rows = items.len().div_ceil(cols);
        let selected = self.editor.as_ref().map(|e| e.path.clone());
        let mut clicked: Option<Entry> = None;
        let mut played: Option<PathBuf> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, CARD_H + spacing, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = spacing;
                    for e in items.iter().skip(row * cols).take(cols) {
                        let resp = self.card(ui, e, selected.as_ref() == Some(&e.path));
                        if resp.double_clicked() {
                            played = Some(e.path.clone());
                        } else if resp.clicked() {
                            clicked = Some(e.clone());
                        }
                    }
                });
                ui.add_space(spacing);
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

    fn card(&mut self, ui: &mut egui::Ui, e: &Entry, selected: bool) -> egui::Response {
        if !self.thumbs.contains_key(&e.path) {
            self.thumbs.insert(e.path.clone(), Thumb::Loading);
            let _ = self.thumb_tx.send(e.path.clone());
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(CARD_W, CARD_H), egui::Sense::click());
        let painter = ui.painter_at(rect);
        let hovered = resp.hovered();
        painter.rect_filled(rect, 8.0, if hovered { Color32::from_gray(48) } else { Color32::from_gray(36) });
        let thumb_rect = egui::Rect::from_min_size(rect.min, Vec2::new(CARD_W, THUMB_H));
        match self.thumbs.get(&e.path) {
            Some(Thumb::Ready(tex)) => {
                // Letterbox to 16:9.
                let size = tex.resolution_vec2();
                let scale = (CARD_W / size.x).min(THUMB_H / size.y);
                let r = egui::Rect::from_center_size(thumb_rect.center(), size * scale);
                painter.rect_filled(thumb_rect, 8.0, Color32::BLACK);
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
        if let Some(d) = e.duration {
            let txt = util::fmt_duration(d);
            let pos = thumb_rect.right_bottom() - Vec2::new(6.0, 6.0);
            let galley = painter.layout_no_wrap(txt, egui::FontId::proportional(11.0), Color32::WHITE);
            let bg = egui::Rect::from_min_max(pos - galley.size() - Vec2::new(6.0, 2.0), pos + Vec2::new(0.0, 2.0));
            painter.rect_filled(bg, 4.0, Color32::from_black_alpha(180));
            painter.galley(bg.min + Vec2::new(3.0, 2.0), galley, Color32::WHITE);
        }
        let badge = match e.kind {
            MediaKind::Recording => Some("REC"),
            MediaKind::Screenshot => Some("IMG"),
            MediaKind::Clip => None,
        };
        if let Some(b) = badge {
            painter.text(
                thumb_rect.left_top() + Vec2::new(8.0, 6.0),
                egui::Align2::LEFT_TOP,
                b,
                egui::FontId::proportional(11.0),
                Color32::WHITE,
            );
        }
        if e.favorite {
            painter.text(
                thumb_rect.right_top() + Vec2::new(-8.0, 4.0),
                egui::Align2::RIGHT_TOP,
                "FAV",
                egui::FontId::proportional(11.0),
                Color32::GOLD,
            );
        }
        let title = if e.game.is_empty() { e.name() } else { e.game.clone() };
        painter.text(
            egui::pos2(rect.left() + 8.0, thumb_rect.bottom() + 7.0),
            egui::Align2::LEFT_TOP,
            truncate(&title, 30),
            egui::FontId::proportional(13.5),
            Color32::from_gray(230),
        );
        let when: chrono::DateTime<chrono::Local> = e.modified.into();
        painter.text(
            egui::pos2(rect.left() + 8.0, thumb_rect.bottom() + 26.0),
            egui::Align2::LEFT_TOP,
            format!("{} · {}", when.format("%b %d, %H:%M"), util::human_size(e.size)),
            egui::FontId::proportional(11.5),
            Color32::from_gray(150),
        );
        if selected {
            painter.rect_stroke(rect.shrink(1.0), 8.0, egui::Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    fn editor_panel(&mut self, ui: &mut egui::Ui) {
        let shared = self.shared.clone();
        let Some(ed) = self.editor.as_mut() else { return };
        let mut close = false;
        let mut rescan = false;
        let mut preview_req: Option<f64> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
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

            let width = ui.available_width();
            let tex = ed.full_image.as_ref().or(ed.preview.as_ref());
            if let Some(t) = tex {
                let s = t.resolution_vec2();
                ui.add(egui::Image::new(t).fit_to_exact_size(Vec2::new(width, width * s.y / s.x)).corner_radius(6.0));
            } else {
                let (r, _) = ui.allocate_exact_size(Vec2::new(width, width * 9.0 / 16.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 6.0, Color32::BLACK);
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Play").clicked() {
                    util::open_path(&ed.path);
                }
                if ui.button("Show in folder").clicked() {
                    util::reveal(&ed.path);
                }
                let fav_label = if meta.favorite { "Unfavorite" } else { "Favorite" };
                if ui.button(fav_label).clicked() {
                    shared.library.lock().unwrap().update(&ed.path, |m| m.favorite = !m.favorite);
                    rescan = true;
                }
            });

            if let Some(info) = ed.info.clone().filter(|i| i.duration > 0.0) {
                ui.separator();
                ui.label(RichText::new("Trim").strong());
                let dur = info.duration;
                ui.spacing_mut().slider_width = (ui.available_width() - 110.0).max(120.0);
                let s_changed = ui
                    .add(
                        egui::Slider::new(&mut ed.start, 0.0..=dur)
                            .text("start")
                            .custom_formatter(|v, _| util::fmt_duration(v)),
                    )
                    .changed();
                let e_changed = ui
                    .add(
                        egui::Slider::new(&mut ed.end, 0.0..=dur)
                            .text("end")
                            .custom_formatter(|v, _| util::fmt_duration(v)),
                    )
                    .changed();
                if ed.end < ed.start + 0.5 {
                    if s_changed {
                        ed.end = (ed.start + 0.5).min(dur);
                    } else {
                        ed.start = (ed.end - 0.5).max(0.0);
                    }
                }
                if s_changed {
                    ed.wanted = Some((ed.start, Instant::now()));
                }
                if e_changed {
                    ed.wanted = Some((ed.end, Instant::now()));
                }
                ui.label(RichText::new(format!("Selection: {}", util::fmt_duration(ed.end - ed.start))).weak());
                ui.checkbox(&mut ed.precise, "Frame-accurate (re-encodes, slower)")
                    .on_hover_text("Off: cuts instantly at the nearest keyframe (up to ~2 s early).");
                ui.horizontal_wrapped(|ui| {
                    let trimmed = ed.start > 0.05 || ed.end < dur - 0.05;
                    if ui.add_enabled(trimmed, egui::Button::new("Save as new clip")).clicked() {
                        library::spawn_trim(shared.clone(), ed.path.clone(), ed.start, ed.end, ed.precise, false);
                    }
                    let label = if ed.confirm_replace { "Click again to overwrite" } else { "Trim original" };
                    if ui.add_enabled(trimmed, egui::Button::new(label)).clicked() {
                        if ed.confirm_replace {
                            library::spawn_trim(shared.clone(), ed.path.clone(), ed.start, ed.end, ed.precise, true);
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
                        library::spawn_compress(shared.clone(), ed.path.clone(), ed.target_mb, keep);
                    }
                });
            }

            ui.separator();
            ui.label(RichText::new("Rename").strong());
            ui.horizontal(|ui| {
                // The button goes in first, so the text box gets exactly what is left.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clicked = ui.button("Rename").clicked();
                    ui.add(egui::TextEdit::singleline(&mut ed.rename).desired_width(f32::INFINITY));
                    if clicked {
                        match library::rename(&shared, &ed.path, &ed.rename) {
                            Ok(p) => {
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
        }
        if rescan {
            self.rescan();
        }
        if let Some(t) = preview_req {
            self.request_preview(&path, t);
        }
    }

    // ------------------------------------------------------------ settings

    fn settings(&mut self, ui: &mut egui::Ui) {
        let live = self.shared.config();
        let dirty = live != self.cfg;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(dirty, egui::Button::new(RichText::new("Apply").strong())).clicked() {
                self.apply(&live);
            }
            if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                self.cfg = live.clone();
            }
            if ui.button("Reset to defaults").clicked() {
                self.cfg = Config::default();
            }
            if dirty {
                ui.label(RichText::new("Unsaved changes").color(Color32::YELLOW));
            }
        });
        ui.separator();
        let sys = self.sysinfo.lock().unwrap().clone();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.settings_setup(ui, sys.as_ref());
            self.settings_capture(ui, sys.as_ref());
            self.settings_nvenc(ui);
            self.settings_replay(ui);
            self.settings_audio(ui, sys.as_ref());
            self.settings_hotkeys(ui);
            self.settings_storage(ui);
            self.settings_general(ui);
            ui.add_space(30.0);
        });
    }

    fn apply(&mut self, old: &Config) {
        let new = self.cfg.clone();
        if let Err(e) = new.save() {
            self.toast(format!("Could not save settings: {e:#}"), true);
        }
        *self.shared.config.lock().unwrap() = new.clone();
        self.hotkeys.update(&new.hotkeys);
        self.shared.log(self.hotkeys.status());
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

    fn settings_capture(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        section(ui, "Video");
        let c = &mut self.cfg;
        egui::Grid::new("video").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Capture backend");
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
            ui.end_row();
            if let Some(err) = sys.and_then(|s| s.backend_error.as_ref()) {
                ui.label("");
                ui.colored_label(RED, err);
                ui.end_row();
            }

            ui.label("Capture");
            choice_combo(ui, "capture", &mut c.capture_source, sys.map(|s| s.captures.as_slice()));
            ui.end_row();

            if cfg!(windows) {
                ui.label("Capture method");
                egui::ComboBox::from_id_salt("wincap")
                    .selected_text(match c.windows_capture {
                        WindowsCapture::Ddagrab => "Desktop Duplication (fast)",
                        WindowsCapture::Gdigrab => "GDI (compatible)",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut c.windows_capture,
                            WindowsCapture::Ddagrab,
                            "Desktop Duplication (fast)",
                        );
                        ui.selectable_value(&mut c.windows_capture, WindowsCapture::Gdigrab, "GDI (compatible)");
                    });
                ui.end_row();
            }

            ui.label("Codec");
            choice_combo(ui, "codec", &mut c.codec, sys.map(|s| s.codecs.as_slice()));
            ui.end_row();

            ui.label("Frame rate");
            ui.horizontal(|ui| {
                for f in [30, 60, 120, 144] {
                    ui.selectable_value(&mut c.fps, f, format!("{f}"));
                }
                ui.add(egui::DragValue::new(&mut c.fps).range(10..=240).suffix(" fps"));
            });
            ui.end_row();

            ui.label("Resolution");
            egui::ComboBox::from_id_salt("res").selected_text(c.resolution.label()).show_ui(ui, |ui| {
                for r in Resolution::ALL {
                    ui.selectable_value(&mut c.resolution, r, r.label());
                }
            });
            ui.end_row();

            ui.label("Rate control");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut c.rate_control, RateControl::Quality, "Constant quality");
                ui.selectable_value(&mut c.rate_control, RateControl::Bitrate, "Constant bitrate");
            });
            ui.end_row();

            match c.rate_control {
                RateControl::Quality => {
                    ui.label("Quality");
                    ui.horizontal(|ui| {
                        for q in QualityPreset::ALL {
                            ui.selectable_value(&mut c.quality, q, q.label());
                        }
                    });
                }
                RateControl::Bitrate => {
                    ui.label("Bitrate");
                    ui.add(egui::DragValue::new(&mut c.bitrate_kbps).range(1000..=150_000).speed(100).suffix(" kbps"));
                }
            }
            ui.end_row();

            ui.label("Container");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut c.container, Container::Mp4, "MP4 (plays everywhere)");
                ui.selectable_value(&mut c.container, Container::Mkv, "MKV (crash-safe)");
            });
            ui.end_row();

            ui.label("");
            ui.vertical(|ui| {
                ui.checkbox(&mut c.record_cursor, "Record mouse cursor");
                ui.checkbox(&mut c.constant_framerate, "Constant frame rate (for video editors)");
            });
            ui.end_row();
        });
    }

    fn settings_setup(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        section(ui, "Setup check");
        let Some(sys) = sys else {
            ui.add(egui::Spinner::new());
            return;
        };
        for c in &sys.checks {
            let (mark, color) = match c.level {
                Level::Ok => ("OK", GREEN),
                Level::Warn => ("Warning", Color32::YELLOW),
                Level::Missing => ("Missing", RED),
            };
            let (mut mark, mut color, mut detail) = (mark, color, c.detail.clone());
            // Only the running app knows whether its hotkeys actually got set up.
            if c.name == "Global hotkeys" {
                (mark, color, detail) = match self.hotkeys.mode() {
                    Mode::Portal => ("OK", GREEN, "provided by your desktop".into()),
                    Mode::InputDevices => ("OK", GREEN, "reading keyboards directly".into()),
                    Mode::Global => ("OK", GREEN, "registered with the system".into()),
                    Mode::Starting => ("Waiting", Color32::YELLOW, "waiting for your desktop".into()),
                    Mode::Unavailable => ("Warning", Color32::YELLOW, "not set up; see Hotkeys below".into()),
                };
            }
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(color, mark);
                ui.label(RichText::new(c.name).strong());
                ui.label(detail);
            });
            if let Some(fix) = &c.fix {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(16.0);
                    ui.add(egui::Label::new(RichText::new(fix).monospace()).selectable(true));
                });
            }
        }
        if ui.button("Check again").clicked() {
            self.refresh_sysinfo();
        }
    }

    fn settings_nvenc(&mut self, ui: &mut egui::Ui) {
        section(ui, "NVIDIA encoder (NVENC)");
        ui.label(
            RichText::new(
                "Used when the encoder is NVENC (automatic on NVIDIA GPUs). Other encoders ignore these settings.",
            )
            .weak()
            .small(),
        );
        ui.add_space(4.0);
        let c = &mut self.cfg;
        egui::Grid::new("nvenc").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Speed / quality");
            egui::ComboBox::from_id_salt("nvenc_preset").selected_text(c.nvenc_preset.label()).width(320.0).show_ui(
                ui,
                |ui| {
                    for p in NvencPreset::ALL {
                        ui.selectable_value(&mut c.nvenc_preset, p, p.label());
                    }
                },
            );
            ui.end_row();

            ui.label("Multi-pass");
            egui::ComboBox::from_id_salt("nvenc_multipass")
                .selected_text(c.nvenc_multipass.label())
                .width(320.0)
                .show_ui(ui, |ui| {
                    for m in NvencMultipass::ALL {
                        ui.selectable_value(&mut c.nvenc_multipass, m, m.label());
                    }
                });
            ui.end_row();

            ui.label("");
            ui.checkbox(
                &mut c.nvenc_spatial_aq,
                "Spatial adaptive quantization (slightly sharper, about 18% larger files)",
            );
            ui.end_row();
        });
    }

    fn settings_replay(&mut self, ui: &mut egui::Ui) {
        section(ui, "Replay buffer");
        let c = &mut self.cfg;
        egui::Grid::new("replay").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Default clip length");
            ui.horizontal_wrapped(|ui| {
                for s in [15, 30, 60, 120, 300, 600] {
                    ui.selectable_value(&mut c.clip_seconds, s, fmt_secs(s));
                }
                ui.add(egui::DragValue::new(&mut c.clip_seconds).range(5..=3600).suffix(" s"));
            });
            ui.end_row();
            ui.label("Keep buffer in");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut c.buffer_in_ram, true, "RAM");
                ui.selectable_value(&mut c.buffer_in_ram, false, "Disk");
            });
            ui.end_row();
            ui.label("");
            let secs = c.buffer_seconds();
            let mbps = match c.rate_control {
                RateControl::Bitrate => c.bitrate_kbps as f64 / 1000.0,
                RateControl::Quality => [8.0, 14.0, 22.0, 35.0][c.quality.index()] * c.fps as f64 / 60.0,
            };
            ui.label(
                RichText::new(format!(
                    "Buffer length: {} (the longest clip any hotkey saves). Estimated size: ~{}.",
                    fmt_secs(secs),
                    util::human_size((mbps * 1e6 / 8.0 * secs as f64) as u64)
                ))
                .weak(),
            );
            ui.end_row();
        });
    }

    fn settings_audio(&mut self, ui: &mut egui::Ui, sys: Option<&SysInfo>) {
        section(ui, "Audio");
        let mut refresh = false;
        let c = &mut self.cfg;
        egui::Grid::new("audio").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.checkbox(&mut c.record_system_audio, "System audio");
            ui.add_enabled_ui(c.record_system_audio, |ui| {
                choice_combo(ui, "sysaudio", &mut c.system_audio_device, sys.map(|s| s.outputs.as_slice()));
            });
            ui.end_row();
            ui.checkbox(&mut c.record_mic, "Microphone");
            ui.add_enabled_ui(c.record_mic, |ui| {
                choice_combo(ui, "mic", &mut c.mic_device, sys.map(|s| s.inputs.as_slice()));
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut c.separate_audio_tracks, "Separate tracks for system audio and mic")
                .on_hover_text("Lets you adjust or mute your voice later in a video editor.");
            ui.end_row();
            ui.label("App tracks");
            ui.vertical(|ui| {
                let Some(playing) = sys.and_then(|s| s.apps.as_ref()) else {
                    ui.label(RichText::new("Needs gpu-screen-recorder on Linux, or Windows.").weak());
                    return;
                };
                let mut names = c.app_audio_tracks.clone();
                for app in playing {
                    if !names.iter().any(|n| n.eq_ignore_ascii_case(app)) {
                        names.push(app.clone());
                    }
                }
                for name in names {
                    let mut on = c.app_audio_tracks.iter().any(|a| a.eq_ignore_ascii_case(&name));
                    if ui.checkbox(&mut on, &name).changed() {
                        if on {
                            c.app_audio_tracks.push(name.clone());
                        } else {
                            c.app_audio_tracks.retain(|a| !a.eq_ignore_ascii_case(&name));
                        }
                    }
                }
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_app).hint_text("App name").desired_width(160.0));
                    let name = self.new_app.trim().to_string();
                    if ui.add_enabled(!name.is_empty(), egui::Button::new("Add")).clicked() {
                        c.app_audio_tracks.push(name);
                        self.new_app.clear();
                    }
                    refresh |= ui.button("Refresh list").clicked();
                });
                ui.label(
                    RichText::new(
                        "Each ticked app is recorded on its own track, after system audio and mic, \
                         and is left out of system audio. Apps appear here while they play sound. \
                         To record only the ticked apps, untick System audio above.",
                    )
                    .weak()
                    .small(),
                );
                #[cfg(windows)]
                ui.label(
                    RichText::new("Needs Windows 10 version 2004 or newer. With two or more apps, Windows system sounds are not recorded.")
                        .weak()
                        .small(),
                );
            });
            ui.end_row();
            ui.label("Audio codec");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut c.audio_codec, AudioCodec::Aac, "AAC");
                ui.selectable_value(&mut c.audio_codec, AudioCodec::Opus, "Opus");
                ui.add(egui::DragValue::new(&mut c.audio_bitrate_kbps).range(64..=320).suffix(" kbps"));
            });
            ui.end_row();
        });
        if refresh {
            self.refresh_sysinfo();
        }
    }

    fn settings_hotkeys(&mut self, ui: &mut egui::Ui) {
        section(ui, "Hotkeys");
        let color = if self.hotkeys.mode() == Mode::Unavailable { Color32::YELLOW } else { Color32::GRAY };
        ui.label(RichText::new(self.hotkeys.status()).color(color));
        #[cfg(target_os = "linux")]
        self.hotkey_fallbacks(ui);
        ui.add_space(4.0);
        let default_secs = self.cfg.clip_seconds;
        let mut remove = None;
        let mut start_capture = None;
        egui::Grid::new("hotkeys").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
            for (i, b) in self.cfg.hotkeys.iter_mut().enumerate() {
                let capturing = self.capture_bind == Some(i);
                let label = if capturing {
                    "Press a key… (Esc cancels)".to_string()
                } else if b.hotkey.is_empty() {
                    "Not set".into()
                } else {
                    b.hotkey.clone()
                };
                let btn = egui::Button::new(RichText::new(label).monospace()).min_size(Vec2::new(170.0, 0.0));
                if ui.add(btn.selected(capturing)).on_hover_text("Click, then press the key combination").clicked() {
                    start_capture = Some(i);
                }
                egui::ComboBox::from_id_salt(("action", i)).selected_text(b.action.label(default_secs)).show_ui(
                    ui,
                    |ui| {
                        let is_clip = matches!(b.action, Action::SaveClip { .. });
                        if ui.selectable_label(is_clip, "Save clip").clicked() && !is_clip {
                            b.action = Action::SaveClip { seconds: 0 };
                        }
                        ui.selectable_value(&mut b.action, Action::Screenshot, "Screenshot");
                        ui.selectable_value(&mut b.action, Action::ToggleRecording, "Start/stop recording");
                    },
                );
                if let Action::SaveClip { seconds } = &mut b.action {
                    ui.horizontal(|ui| {
                        let mut custom = *seconds != 0;
                        if ui.checkbox(&mut custom, "custom length").changed() {
                            *seconds = if custom { 60 } else { 0 };
                        }
                        if custom {
                            ui.add(egui::DragValue::new(seconds).range(5..=3600).suffix(" s"));
                        }
                    });
                } else {
                    ui.label("");
                }
                if ui.button("Remove").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            self.cfg.hotkeys.remove(i);
        }
        if let Some(i) = start_capture {
            self.capture_bind = Some(i);
            let live = self.shared.config();
            self.hotkeys.suspend(true, &live.hotkeys);
        }
        if ui.button("+ Add hotkey").clicked() {
            self.cfg.hotkeys.push(Bind { hotkey: String::new(), action: Action::SaveClip { seconds: 0 } });
        }
        ui.label(
            RichText::new("Tip: add several clip hotkeys with different lengths, e.g. F8 = 30 s and Shift+F8 = 5 min. Keys like PrintScreen or Mouse4 can be typed into config.toml.")
                .weak()
                .small(),
        );
    }

    /// The two ways to get hotkeys when the desktop can't provide them.
    #[cfg(target_os = "linux")]
    fn hotkey_fallbacks(&mut self, ui: &mut egui::Ui) {
        use crate::keybinds::{self, Desktop};
        let wayland = util::is_wayland();
        let needed = self.hotkeys.mode() == Mode::Unavailable;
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
    }

    #[cfg(target_os = "linux")]
    fn change_access(&mut self, grant: bool) {
        self.access_busy.store(true, Ordering::SeqCst);
        let (busy, result, ctx) =
            (self.access_busy.clone(), self.access_result.clone(), self.shared.ctx.get().cloned());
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
            self.hotkeys.suspend(false, &live.hotkeys);
        }
    }

    fn settings_storage(&mut self, ui: &mut egui::Ui) {
        section(ui, "Storage");
        let c = &mut self.cfg;
        egui::Grid::new("storage").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Clips folder");
            let mut s = c.output_dir.to_string_lossy().into_owned();
            if ui.add(egui::TextEdit::singleline(&mut s).desired_width(420.0)).changed() {
                c.output_dir = PathBuf::from(s);
            }
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut c.organize_by_game, "Sort clips into a folder per game / app");
            ui.end_row();
            ui.label("Storage limit");
            ui.horizontal(|ui| {
                let mut on = c.max_storage_gb > 0.0;
                if ui.checkbox(&mut on, "Delete oldest clips above").changed() {
                    c.max_storage_gb = if on { 50.0 } else { 0.0 };
                }
                if on {
                    ui.add(egui::DragValue::new(&mut c.max_storage_gb).range(1.0..=10_000.0).suffix(" GB"));
                    ui.label(RichText::new("(favorites and screenshots are kept)").weak());
                }
            });
            ui.end_row();
        });
    }

    fn settings_general(&mut self, ui: &mut egui::Ui) {
        section(ui, "General");
        let c = &mut self.cfg;
        ui.checkbox(&mut c.notifications, "Desktop notification when a clip is saved");
        ui.checkbox(&mut c.start_buffer_on_launch, "Start the replay buffer when NimbleClips opens");
        ui.checkbox(&mut c.launch_on_startup, "Launch NimbleClips when I log in");
        ui.checkbox(&mut c.start_minimized, "Start minimized");
        ui.add_space(4.0);
        ui.label(RichText::new(format!("Settings file: {}", Config::path().display())).weak().small());
        let info = self.sysinfo.lock().unwrap().clone();
        if let Some(i) = info
            && !i.ffmpeg_found
        {
            ui.colored_label(
                Color32::YELLOW,
                format!(
                    "ffmpeg not found: thumbnails, trimming and compressing need it. {}",
                    crate::diag::ffmpeg_fix()
                ),
            );
        }
    }

    fn log_tab(&mut self, ui: &mut egui::Ui) {
        let app_log: Vec<String> = self.shared.log.lock().unwrap().iter().cloned().collect();
        let backend = self.shared.backend_log.lock().unwrap().clone();
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.label(RichText::new("NimbleClips").strong());
            for l in &app_log {
                ui.label(RichText::new(l).monospace().small());
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Capture process output").strong());
            ui.label(RichText::new(if backend.is_empty() { "(nothing yet)" } else { &backend }).monospace().small());
        });
    }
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
        // Hotkeys matter only through the buffer length.
        c.hotkeys.clear();
        c
    };
    strip(a) != strip(b) || a.buffer_seconds() != b.buffer_seconds()
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(12.0);
    ui.label(RichText::new(title).size(17.0).strong());
    ui.add_space(4.0);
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
    egui::ComboBox::from_id_salt(id).selected_text(truncate(&current, 48)).width(320.0).show_ui(ui, |ui| {
        for c in choices {
            ui.selectable_value(value, c.id.clone(), &c.label);
        }
    });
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
        if self.hotkeys.mode() == Mode::Starting
            || status.recording_since.is_some()
            || status.starting
            || !self.toasts.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        let setup_needed =
            self.sysinfo.lock().unwrap().as_ref().is_some_and(|s| s.checks.iter().any(|c| c.level == Level::Missing));
        if setup_needed && self.tab != Tab::Settings {
            egui::Panel::top("setup").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(RED, "Something needed for recording isn't installed.");
                    if ui.button("Show how to fix it").clicked() {
                        self.tab = Tab::Settings;
                    }
                });
            });
        }
        let has_bottom = !self.toasts.is_empty()
            || !self.shared.jobs.lock().unwrap().is_empty()
            || self.hotkeys.mode() == Mode::Unavailable;
        if has_bottom {
            egui::Panel::bottom("bottom").show(ui, |ui| {
                ui.add_space(4.0);
                self.bottom_bar(ui);
                ui.add_space(4.0);
            });
        }
        match self.tab {
            Tab::Library => {
                egui::Panel::left("filters").resizable(false).exact_size(190.0).show(ui, |ui| self.library_sidebar(ui));
                if self.editor.is_some() {
                    egui::Panel::right("editor").resizable(true).default_size(380.0).min_size(300.0).show(ui, |ui| {
                        // A panel grows to fit its contents, and the editor sizes itself from
                        // the panel. Drawing into a child keeps that from feeding back.
                        let area = ui.available_rect_before_wrap();
                        ui.allocate_rect(area, egui::Sense::hover());
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
                        child.set_clip_rect(area.expand(4.0).intersect(ui.clip_rect()));
                        self.editor_panel(&mut child);
                    });
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.add_space(6.0);
                    self.library_grid(ui);
                });
            }
            Tab::Settings => {
                egui::CentralPanel::default().show(ui, |ui| self.settings(ui));
            }
            Tab::Log => {
                egui::CentralPanel::default().show(ui, |ui| self.log_tab(ui));
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(h) = self.engine.take() {
            let _ = h.join();
        }
    }
}
