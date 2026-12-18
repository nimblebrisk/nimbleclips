//! The clip library: where files go, per-file metadata (game, favorite), storage
//! limits, and the trim / compress jobs.

use crate::engine::{Event, Job, Shared, mark_library_dirty};
use crate::recorder::tracks;
use crate::util;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKind {
    Clip,
    Recording,
    Screenshot,
}

impl MediaKind {
    pub fn folder(self) -> &'static str {
        match self {
            Self::Clip => "Clips",
            Self::Recording => "Recordings",
            Self::Screenshot => "Screenshots",
        }
    }
    pub fn noun(self) -> &'static str {
        match self {
            Self::Clip => "Clip",
            Self::Recording => "Recording",
            Self::Screenshot => "Screenshot",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Meta {
    pub game: Option<String>,
    pub favorite: bool,
    pub kind: Option<MediaKind>,
    pub duration: Option<f64>,
    /// What is on each audio track, noted when the clip was saved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Db {
    items: HashMap<String, Meta>,
}

fn key(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

impl Db {
    fn path() -> PathBuf {
        util::data_dir().join("library.json")
    }
    pub fn load() -> Db {
        std::fs::read(Self::path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(json) = serde_json::to_vec(self) {
            let _ = std::fs::write(Self::path(), json);
        }
    }
    pub fn get(&self, p: &Path) -> Meta {
        self.items.get(&key(p)).cloned().unwrap_or_default()
    }
    pub fn update(&mut self, p: &Path, f: impl FnOnce(&mut Meta)) {
        f(self.items.entry(key(p)).or_default());
        self.save();
    }
    pub fn rename(&mut self, from: &Path, to: &Path) {
        if let Some(m) = self.items.remove(&key(from)) {
            self.items.insert(key(to), m);
            self.save();
        }
    }
    pub fn remove(&mut self, p: &Path) {
        if self.items.remove(&key(p)).is_some() {
            self.save();
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: MediaKind,
    pub game: String,
    pub size: u64,
    pub modified: SystemTime,
    pub favorite: bool,
    pub duration: Option<f64>,
}

impl Entry {
    pub fn name(&self) -> String {
        self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

fn media_kind_of(path: &Path) -> Option<MediaKind> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "mov" | "webm" => Some(MediaKind::Clip),
        "png" | "jpg" | "jpeg" => Some(MediaKind::Screenshot),
        _ => None,
    }
}

/// Every clip, recording and screenshot under `root`, newest first.
pub fn scan(root: &Path, db: &Db) -> Vec<Entry> {
    let mut out = Vec::new();
    fn walk(dir: &Path, root: &Path, depth: u32, db: &Db, out: &mut Vec<Entry>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                if depth < 3 {
                    walk(&path, root, depth + 1, db, out);
                }
                continue;
            }
            let Some(by_ext) = media_kind_of(&path) else { continue };
            let m = db.get(&path);
            let top = path
                .strip_prefix(root)
                .ok()
                .and_then(|r| r.components().next())
                .map(|c| c.as_os_str().to_string_lossy().into_owned());
            let kind = m.kind.unwrap_or(match (by_ext, top.as_deref()) {
                (MediaKind::Screenshot, _) => MediaKind::Screenshot,
                (_, Some("Recordings")) => MediaKind::Recording,
                _ => MediaKind::Clip,
            });
            let folder_game = path
                .parent()
                .filter(|p| *p != root)
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !["Clips", "Recordings", "Screenshots"].contains(&n.as_str()));
            out.push(Entry {
                kind,
                game: m.game.or(folder_game).unwrap_or_default(),
                size: meta.len(),
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                favorite: m.favorite,
                duration: m.duration,
                path,
            });
        }
    }
    walk(root, root, 0, db, &mut out);
    out.sort_by_key(|e| std::cmp::Reverse(e.modified));
    out
}

/// Move a freshly captured file into the library, tag it, notify, and enforce limits.
pub fn finalize(shared: &Arc<Shared>, raw: &Path, kind: MediaKind, game: String) -> Result<PathBuf> {
    let cfg = shared.config();
    let game_dir = util::sanitize(&game);
    let mut dir = cfg.output_dir.join(kind.folder());
    if cfg.organize_by_game && kind != MediaKind::Recording {
        dir = dir.join(&game_dir);
    }
    let ext = raw.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    let dest = util::unique_path(&dir, &format!("{game_dir} {}", util::timestamp()), ext);
    util::move_file(raw, &dest)?;
    shared.library.lock().unwrap().update(&dest, |m| {
        m.kind = Some(kind);
        m.game = Some(game.clone());
        if kind != MediaKind::Screenshot {
            m.tracks = crate::recorder::tracks::names(&cfg);
        }
    });
    shared.log(format!("{} saved: {}", kind.noun(), dest.display()));
    crate::sound::play_if(
        &cfg,
        match kind {
            MediaKind::Clip => crate::sound::Sound::Clip,
            MediaKind::Screenshot => crate::sound::Sound::Screenshot,
            MediaKind::Recording => crate::sound::Sound::RecordStop,
        },
    );
    if cfg.notifications {
        util::notify(&format!("{} saved", kind.noun()), &dest.file_name().unwrap_or_default().to_string_lossy());
    }
    enforce_storage_limit(shared);
    mark_library_dirty(shared);
    shared.event(Event::Saved { path: dest.clone(), kind });
    Ok(dest)
}

/// Delete the oldest non-favorite videos until the library fits the size limit.
pub fn enforce_storage_limit(shared: &Shared) {
    let cfg = shared.config();
    if cfg.max_storage_gb <= 0.0 {
        return;
    }
    let limit = (cfg.max_storage_gb as f64 * 1e9) as u64;
    let entries = scan(&cfg.output_dir, &shared.library.lock().unwrap());
    let mut total: u64 = entries.iter().map(|e| e.size).sum();
    for e in entries.iter().rev() {
        if total <= limit {
            break;
        }
        if e.favorite || e.kind == MediaKind::Screenshot {
            continue;
        }
        if std::fs::remove_file(&e.path).is_ok() {
            total = total.saturating_sub(e.size);
            shared.library.lock().unwrap().remove(&e.path);
            shared.log(format!("Storage limit: deleted {}", e.path.display()));
        }
    }
}

pub fn delete(shared: &Shared, path: &Path) -> Result<()> {
    std::fs::remove_file(path).with_context(|| format!("deleting {}", path.display()))?;
    shared.library.lock().unwrap().remove(path);
    mark_library_dirty(shared);
    Ok(())
}

/// File `path` under another game: its tag, its name if that starts with the old
/// game's, and its folder when the library is sorted by game.
pub fn set_game(shared: &Shared, path: &Path, game: &str) -> Result<PathBuf> {
    let game = game.trim();
    if game.is_empty() {
        bail!("a game needs a name");
    }
    let cfg = shared.config();
    let meta = shared.library.lock().unwrap().get(path);
    let parent = path.parent().context("no parent folder")?;
    let folder = util::sanitize(game);
    // Only files already inside a kind's folder are sorted into game folders.
    let sorted = [MediaKind::Clip, MediaKind::Screenshot].into_iter().find(|k| {
        let base = cfg.output_dir.join(k.folder());
        cfg.organize_by_game && (parent == base || parent.parent() == Some(base.as_path()))
    });
    let dir = sorted.map_or_else(|| parent.to_path_buf(), |k| cfg.output_dir.join(k.folder()).join(&folder));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let old = meta.game.or_else(|| {
        let name = parent.file_name()?.to_string_lossy().into_owned();
        stem.starts_with(&format!("{name} ")).then_some(name)
    });
    let new_stem = match old.and_then(|o| stem.strip_prefix(&format!("{} ", util::sanitize(&o))).map(str::to_string)) {
        Some(rest) => format!("{folder} {rest}"),
        None => stem.clone(),
    };
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    let mut dest = dir.join(format!("{new_stem}.{ext}"));
    if dest != path {
        dest = util::unique_path(&dir, &new_stem, ext);
        util::move_file(path, &dest)?;
        shared.library.lock().unwrap().rename(path, &dest);
    }
    shared.library.lock().unwrap().update(&dest, |m| m.game = Some(game.to_string()));
    mark_library_dirty(shared);
    Ok(dest)
}

pub fn rename(shared: &Shared, path: &Path, new_stem: &str) -> Result<PathBuf> {
    let stem = util::sanitize(new_stem);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let dest = path.with_file_name(format!("{stem}.{ext}"));
    if dest == path {
        return Ok(dest);
    }
    if dest.exists() {
        bail!("a file named {stem}.{ext} already exists");
    }
    std::fs::rename(path, &dest)?;
    shared.library.lock().unwrap().rename(path, &dest);
    mark_library_dirty(shared);
    Ok(dest)
}

// ---------------------------------------------------------------- jobs

static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

fn new_job(shared: &Shared, label: String) -> u64 {
    let id = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    shared.jobs.lock().unwrap().push(Job { id, label, progress: 0.0, done: false, result: None });
    shared.repaint();
    id
}

fn set_progress(shared: &Shared, id: u64, p: f32) {
    if let Some(j) = shared.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
        j.progress = p.clamp(0.0, 1.0);
    }
    shared.repaint();
}

fn finish_job(shared: &Shared, id: u64, r: Result<PathBuf>) {
    match &r {
        Ok(p) => shared.log(format!("Exported {}", p.display())),
        Err(e) => shared.error(format!("Export failed: {e:#}")),
    }
    if let Some(j) = shared.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
        j.done = true;
        j.progress = 1.0;
        j.result = Some(r.map_err(|e| format!("{e:#}")));
    }
    mark_library_dirty(shared);
}

/// Run ffmpeg, mapping its progress output onto [base, base+span] of the job.
fn run_ffmpeg_progress(shared: &Shared, id: u64, args: &[String], duration: f64, base: f32, span: f32) -> Result<()> {
    let mut child = util::command("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-progress", "pipe:1", "-nostats"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not start ffmpeg")?;
    let tail: util::Tail = Default::default();
    util::keep_tail(child.stderr.take().unwrap(), tail.clone());
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok())
            && duration > 0.0
        {
            set_progress(shared, id, base + span * (us / 1e6 / duration) as f32);
        }
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("ffmpeg failed: {}", util::tail_string(&tail, 5));
    }
    Ok(())
}

fn copy_meta(shared: &Shared, from: &Path, to: &Path) {
    let m = shared.library.lock().unwrap().get(from);
    shared.library.lock().unwrap().update(to, |n| {
        n.game = m.game;
        n.kind = m.kind;
        n.tracks = m.tracks;
        n.duration = None;
    });
}

/// Cut [start, end]. `precise` re-encodes (frame-accurate); otherwise cuts at keyframes instantly.
/// `replace` overwrites the original.
/// `volumes`: one per audio track when they are to be changed, otherwise empty.
pub fn spawn_trim(
    shared: Arc<Shared>,
    src: PathBuf,
    start: f64,
    end: f64,
    precise: bool,
    replace: bool,
    volumes: Vec<f32>,
) {
    let id = new_job(&shared, format!("Trimming {}", src.file_name().unwrap_or_default().to_string_lossy()));
    std::thread::spawn(move || {
        let r = (|| -> Result<PathBuf> {
            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_string();
            let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let dir = src.parent().context("no parent folder")?;
            let out = if replace {
                dir.join(format!(".{stem}.trim.{ext}"))
            } else {
                util::unique_path(dir, &format!("{stem} (trimmed)"), &ext)
            };
            let dur = (end - start).max(0.1);
            let mut args: Vec<String> = vec![
                "-ss".into(),
                format!("{start:.3}"),
                "-i".into(),
                src.to_string_lossy().into(),
                "-t".into(),
                format!("{dur:.3}"),
                "-map".into(),
                "0:v".into(),
            ];
            if volumes.is_empty() {
                args.extend(["-map".into(), "0:a?".into()]);
            } else {
                let (graph, maps) = crate::player::audio_graph(&volumes, false);
                args.extend(["-filter_complex".into(), graph]);
                for m in maps {
                    args.extend(["-map".into(), m]);
                }
            }
            if precise {
                args.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf", "18"].map(String::from));
            } else {
                args.extend(["-c:v", "copy", "-avoid_negative_ts", "make_zero"].map(String::from));
            }
            // New volumes mean the sound has to be encoded again; the picture doesn't.
            if precise || !volumes.is_empty() {
                args.extend(["-c:a", "aac", "-b:a", "192k"].map(String::from));
            } else {
                args.extend(["-c:a", "copy"].map(String::from));
            }
            if ext == "mp4" || ext == "mov" {
                args.extend(["-movflags".into(), "+faststart".into()]);
            }
            args.push(out.to_string_lossy().into());
            run_ffmpeg_progress(&shared, id, &args, dur, 0.0, 1.0)?;
            if replace {
                std::fs::rename(&out, &src)?;
                shared.library.lock().unwrap().update(&src, |m| m.duration = None);
                Ok(src.clone())
            } else {
                copy_meta(&shared, &src, &out);
                Ok(out)
            }
        })();
        finish_job(&shared, id, r);
    });
}

/// Re-encode to fit in `target_mb` megabytes (two-pass H.264), ready to upload to chat
/// apps with size limits. Audio tracks are mixed into one unless `keep_tracks` is set.
pub fn spawn_compress(shared: Arc<Shared>, src: PathBuf, target_mb: f64, keep_tracks: bool, volumes: Vec<f32>) {
    let id = new_job(
        &shared,
        format!("Compressing {} to {target_mb} MB", src.file_name().unwrap_or_default().to_string_lossy()),
    );
    std::thread::spawn(move || {
        let r = (|| -> Result<PathBuf> {
            let info = util::probe(&src)?;
            if info.duration <= 0.0 {
                bail!("could not read the clip's duration");
            }
            // Leave ~5% for container overhead.
            let total_kbps = target_mb * 8388.608 / info.duration * 0.95; // MiB -> kbit
            let out_tracks = if keep_tracks { info.audio_streams } else { info.audio_streams.min(1) };
            // Several tracks share at most a quarter of the budget, so the video stays watchable.
            let track_kbps = match out_tracks {
                0 | 1 => 128.0,
                n => (total_kbps * 0.25 / n as f64).clamp(48.0, 128.0).floor(),
            };
            let video_kbps = (total_kbps - track_kbps * out_tracks as f64).max(100.0);
            let height = if video_kbps < 1000.0 {
                480
            } else if video_kbps < 2500.0 {
                720
            } else {
                1080
            }
            .min(if info.height > 0 { info.height } else { 1080 });

            let video_graph = format!("[0:v:0]scale=-2:{height}[v]");
            let mut graph = video_graph.clone();
            let audio_maps: Vec<String> = if info.audio_streams == 0 {
                Vec::new()
            } else {
                let mut levels = volumes.clone();
                levels.resize(info.audio_streams, 1.0);
                // Silence the mic track if the user muted it.
                let cfg = shared.config();
                if cfg.mic_muted {
                    if let Some(i) = tracks::mic_track_index(&cfg).filter(|&i| i < levels.len()) {
                        levels[i] = 0.0;
                    }
                }
                let (audio, maps) = crate::player::audio_graph(&levels, !keep_tracks);
                graph.push(';');
                graph.push_str(&audio);
                maps
            };
            let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let dir = src.parent().context("no parent folder")?;
            let out = util::unique_path(dir, &format!("{stem} ({target_mb} MB)"), "mp4");
            let passlog = util::cache_dir().join(format!("pass-{id}"));
            let vb = format!("{}k", video_kbps as u32);
            // Pass 1 only analyses video, so it gets the video part of the graph.
            let common = |pass: &str| -> Vec<String> {
                let g = if pass == "1" { video_graph.clone() } else { graph.clone() };
                vec![
                    "-i".into(),
                    src.to_string_lossy().into(),
                    "-filter_complex".into(),
                    g,
                    "-map".into(),
                    "[v]".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    "medium".into(),
                    "-b:v".into(),
                    vb.clone(),
                    "-pass".into(),
                    pass.into(),
                    "-passlogfile".into(),
                    passlog.to_string_lossy().into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                ]
            };
            let mut p1 = common("1");
            p1.extend(["-an", "-f", "null", "-"].map(String::from));
            run_ffmpeg_progress(&shared, id, &p1, info.duration, 0.0, 0.5)?;
            let mut p2 = common("2");
            if !audio_maps.is_empty() {
                for a in &audio_maps {
                    p2.extend(["-map".into(), a.clone()]);
                }
                p2.extend(["-c:a".into(), "aac".into(), "-b:a".into(), format!("{}k", track_kbps as u32)]);
            }
            p2.extend(["-movflags".into(), "+faststart".into(), out.to_string_lossy().into()]);
            let r = run_ffmpeg_progress(&shared, id, &p2, info.duration, 0.5, 0.5);
            for suffix in ["-0.log", "-0.log.mbtree"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", passlog.display()));
            }
            r?;
            copy_meta(&shared, &src, &out);
            Ok(out)
        })();
        finish_job(&shared, id, r);
    });
}

/// Per-track volume, optionally with noise suppression on the mic track. Each track
/// stays separate (no mixing): maps are `[a0]`, `[a1]`, … in file order.
fn audio_encode_graph(volumes: &[f32], mic_idx: Option<usize>, denoise: bool) -> (String, Vec<String>) {
    let mut parts: Vec<String> = Vec::new();
    let mut maps: Vec<String> = Vec::new();
    for (i, v) in volumes.iter().enumerate() {
        let vol = v.max(0.0);
        let mut filters: Vec<String> = Vec::new();
        if denoise && mic_idx == Some(i) {
            filters.push("afftdn=nr=12".into());
        }
        filters.push(format!("volume={vol:.2}"));
        parts.push(format!("[0:a:{i}]{}[a{i}]", filters.join(",")));
        maps.push(format!("[a{i}]"));
    }
    (parts.join(";"), maps)
}

/// Re-encode the audio of `src` (video copied) so the mic is silenced when
/// `mute_mic` is on and/or background noise is reduced when `denoise` is on, then
/// file the result in the library.
pub fn spawn_save_processed(
    shared: Arc<Shared>,
    src: PathBuf,
    kind: MediaKind,
    game: String,
    mute_mic: bool,
    denoise: bool,
) {
    let id =
        new_job(&shared, format!("Processing audio for {}", src.file_name().unwrap_or_default().to_string_lossy()));
    std::thread::spawn(move || {
        let r = (|| -> Result<PathBuf> {
            let info = util::probe(&src)?;
            if info.duration <= 0.0 {
                bail!("could not read the clip's duration");
            }
            let dur = info.duration.max(0.1);
            let cfg = shared.config();
            let mic_idx = if mute_mic || denoise { tracks::mic_track_index(&cfg) } else { None };
            let mut volumes: Vec<f32> = vec![1.0; info.audio_streams];
            if mute_mic {
                if let Some(i) = mic_idx.filter(|&i| i < volumes.len()) {
                    volumes[i] = 0.0;
                }
            }
            let (graph, maps) = audio_encode_graph(&volumes, mic_idx.filter(|_| denoise), denoise);
            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
            let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let dir = src.parent().context("no parent folder")?;
            let out = util::unique_path(dir, &format!("{stem} (processed)"), ext);
            let mut args: Vec<String> = vec![
                "-ss".into(),
                "0".into(),
                "-i".into(),
                src.to_string_lossy().into(),
                "-t".into(),
                format!("{dur:.3}"),
                "-map".into(),
                "0:v:0".into(),
                "-c:v".into(),
                "copy".into(),
                "-avoid_negative_ts".into(),
                "make_zero".into(),
            ];
            if maps.is_empty() {
                args.push("-an".into());
            } else {
                args.push("-filter_complex".into());
                args.push(graph);
                for m in maps {
                    args.push("-map".into());
                    args.push(m);
                }
                args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
            }
            if ext == "mp4" || ext == "mov" || ext == "mkv" {
                args.extend(["-movflags".into(), "+faststart".into()]);
            }
            args.push(out.to_string_lossy().into());
            run_ffmpeg_progress(&shared, id, &args, dur, 0.0, 1.0)?;
            let _ = std::fs::remove_file(&src);
            let moved = finalize(&shared, &out, kind, game)?;
            Ok(moved)
        })();
        finish_job(&shared, id, r);
    });
}

/// Export `src` as an animated GIF next to the original, via ffmpeg's two-pass
/// palette (useful where chat apps don't take video).
pub fn spawn_gif(shared: Arc<Shared>, src: PathBuf) {
    let id = new_job(&shared, format!("Exporting GIF {}", src.file_name().unwrap_or_default().to_string_lossy()));
    std::thread::spawn(move || {
        let r = (|| -> Result<PathBuf> {
            let info = util::probe(&src)?;
            if info.duration <= 0.0 {
                bail!("could not read the clip's duration");
            }
            let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let dir = src.parent().context("no parent folder")?;
            let out = util::unique_path(dir, &format!("{stem} (gif)"), "gif");
            let pal = util::cache_dir().join(format!("palette-{id}.png"));
            let scale = "scale=-2:720:flags=lanczos";
            let p1 = vec![
                "-i".into(),
                src.to_string_lossy().into(),
                "-vf".into(),
                format!("{scale},palettegen").into(),
                pal.to_string_lossy().into(),
            ];
            run_ffmpeg_progress(&shared, id, &p1, info.duration, 0.0, 0.5)?;
            let p2 = vec![
                "-i".into(),
                src.to_string_lossy().into(),
                "-i".into(),
                pal.to_string_lossy().into(),
                "-lavfi".into(),
                format!("{scale},paletteuse").into(),
                out.to_string_lossy().into(),
            ];
            let r = run_ffmpeg_progress(&shared, id, &p2, info.duration, 0.5, 0.5);
            let _ = std::fs::remove_file(&pal);
            r?;
            shared.log(format!("Exported GIF: {}", out.display()));
            Ok(out)
        })();
        finish_job(&shared, id, r);
    });
}

/// Join several clips into one (concat demuxer, stream-copied). Works best when the
/// clips share the same codec and resolution. The merged clip is filed under the
/// first clip's game.
pub fn spawn_merge(shared: Arc<Shared>, srcs: Vec<PathBuf>, game: String) {
    let id = new_job(&shared, format!("Merging {} clip{}", srcs.len(), if srcs.len() == 1 { "" } else { "s" }));
    std::thread::spawn(move || {
        let r = (|| -> Result<PathBuf> {
            if srcs.is_empty() {
                bail!("nothing to merge");
            }
            let list = util::cache_dir().join(format!("merge-{id}.txt"));
            let mut lines = String::new();
            for s in &srcs {
                let p = s.to_string_lossy().replace('\'', "'\\''");
                lines.push_str(&format!("file '{p}'\n"));
            }
            std::fs::write(&list, lines)?;
            let cfg = shared.config();
            let dir = cfg.output_dir.join("Clips");
            std::fs::create_dir_all(&dir)?;
            let out = util::unique_path(&dir, &format!("merged {}", util::timestamp()), "mkv");
            let args = vec![
                "-f".into(),
                "concat".into(),
                "-safe".into(),
                "0".into(),
                "-i".into(),
                list.to_string_lossy().into(),
                "-c".into(),
                "copy".into(),
                out.to_string_lossy().into(),
            ];
            run_ffmpeg_progress(&shared, id, &args, 0.0, 0.0, 1.0)?;
            let _ = std::fs::remove_file(&list);
            let moved = finalize(&shared, &out, MediaKind::Clip, game)?;
            Ok(moved)
        })();
        finish_job(&shared, id, r);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn wait_jobs(shared: &Shared) -> Vec<Job> {
        for _ in 0..600 {
            let jobs = shared.jobs.lock().unwrap().clone();
            if !jobs.is_empty() && jobs.iter().all(|j| j.done) {
                return jobs;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("jobs did not finish");
    }

    /// Needs ffmpeg with libx264; skipped when ffmpeg is missing.
    #[test]
    fn trim_and_compress() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("sample.mp4");
        // 10 s, two audio tracks, like a clip with separate system/mic audio.
        util::ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1280x720:r=30:d=10",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=10",
            "-f",
            "lavfi",
            "-i",
            "sine=f=660:d=10",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "60",
            "-c:a",
            "aac",
            &src.to_string_lossy(),
        ])
        .unwrap();
        let shared =
            Arc::new(Shared::new(Config { output_dir: dir.clone(), notifications: false, ..Config::default() }));

        spawn_trim(shared.clone(), src.clone(), 2.0, 6.0, false, false, Vec::new());
        spawn_trim(shared.clone(), src.clone(), 2.0, 6.0, true, false, Vec::new());
        spawn_compress(shared.clone(), src.clone(), 1.0, false, Vec::new());
        spawn_compress(shared.clone(), src.clone(), 1.5, true, vec![0.0, 1.5]);
        let jobs = wait_jobs(&shared);
        let outputs: Vec<PathBuf> = jobs.iter().map(|j| j.result.clone().unwrap().unwrap()).collect();

        let fast = util::probe(&outputs[0]).unwrap();
        assert!((fast.duration - 4.0).abs() < 2.1, "keyframe trim: {}", fast.duration);
        assert_eq!(fast.audio_streams, 2);
        let precise = util::probe(&outputs[1]).unwrap();
        assert!((precise.duration - 4.0).abs() < 0.2, "precise trim: {}", precise.duration);
        let small = util::probe(&outputs[2]).unwrap();
        assert_eq!(small.audio_streams, 1, "audio tracks are mixed down");
        let size = std::fs::metadata(&outputs[2]).unwrap().len();
        assert!(size <= 1024 * 1024, "compressed to {size} bytes");

        let kept = util::probe(&outputs[3]).unwrap();
        assert_eq!(kept.audio_streams, 2, "tracks are kept when asked");
        assert!(std::fs::metadata(&outputs[3]).unwrap().len() <= 1536 * 1024);

        // New volumes: both tracks stay, the muted one silent, without touching the picture.
        spawn_trim(shared.clone(), src.clone(), 0.0, 10.0, false, false, vec![0.0, 1.0]);
        let done = wait_jobs(&shared);
        let quiet = done.last().unwrap().result.clone().unwrap().unwrap();
        assert_eq!(util::probe(&quiet).unwrap().audio_streams, 2);
        let peak = |track: usize| -> f64 {
            let out = util::command("ffmpeg")
                .args(["-hide_banner", "-i"])
                .arg(&quiet)
                .args(["-map", &format!("0:a:{track}"), "-af", "volumedetect", "-f", "null", "-"])
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stderr).into_owned();
            text.split("max_volume: ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap()
        };
        assert!(peak(0) < -60.0 && peak(1) > -40.0, "{} {}", peak(0), peak(1));

        // Replace in place.
        spawn_trim(shared.clone(), src.clone(), 0.0, 5.0, true, true, Vec::new());
        wait_jobs(&shared);
        assert!((util::probe(&src).unwrap().duration - 5.0).abs() < 0.2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 10 s with two audio tracks (system sine, then mic sine), like a real clip.
    fn two_tracks(dir: &Path) -> PathBuf {
        let src = dir.join("sample.mp4");
        util::ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=10",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=10",
            "-f",
            "lavfi",
            "-i",
            "sine=f=660:d=10",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "60",
            "-c:a",
            "aac",
            &src.to_string_lossy(),
        ])
        .unwrap();
        src
    }

    #[test]
    fn mic_is_silenced_on_save() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-mic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = two_tracks(&dir);
        let cfg = Config {
            record_mic: true,
            separate_audio_tracks: true,
            output_dir: dir.clone(),
            notifications: false,
            ..Config::default()
        };
        let shared = Arc::new(Shared::new(cfg));
        // Audio: track 0 = system, track 1 = mic. Save with the mic muted.
        spawn_save_processed(shared.clone(), src, MediaKind::Clip, "Test".into(), true, false);
        let done = wait_jobs(&shared);
        let out = done.last().unwrap().result.clone().unwrap().unwrap();
        let info = util::probe(&out).unwrap();
        assert_eq!(info.audio_streams, 2);
        let peak = |track: usize| -> f64 {
            let o = util::command("ffmpeg")
                .args(["-hide_banner", "-i"])
                .arg(&out)
                .args(["-map", &format!("0:a:{track}"), "-af", "volumedetect", "-f", "null", "-"])
                .output()
                .unwrap();
            let t = String::from_utf8_lossy(&o.stderr);
            t.split("max_volume: ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap()
        };
        assert!(peak(0) > -40.0, "system audio should stay audible");
        assert!(peak(1) < -60.0, "mic should be silenced");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn denoise_keeps_tracks() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-denoise-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = two_tracks(&dir);
        let cfg = Config {
            record_mic: true,
            separate_audio_tracks: true,
            output_dir: dir.clone(),
            notifications: false,
            ..Config::default()
        };
        let shared = Arc::new(Shared::new(cfg));
        // Noise reduction only: both tracks survive, mic no longer muted.
        spawn_save_processed(shared.clone(), src, MediaKind::Clip, "Test".into(), false, true);
        let done = wait_jobs(&shared);
        let out = done.last().unwrap().result.clone().unwrap().unwrap();
        assert_eq!(util::probe(&out).unwrap().audio_streams, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gif_export() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-gif-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = two_tracks(&dir);
        let shared =
            Arc::new(Shared::new(Config { output_dir: dir.clone(), notifications: false, ..Config::default() }));
        spawn_gif(shared.clone(), src.clone());
        let done = wait_jobs(&shared);
        let out = done.last().unwrap().result.clone().unwrap().unwrap();
        assert!(out.extension().and_then(|e| e.to_str()) == Some("gif"));
        assert!(std::fs::metadata(&out).unwrap().len() > 1024);
        // GIF header.
        let magic = std::fs::read(&out).unwrap();
        assert_eq!(&magic[..6], b"GIF89a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merging_clips() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-merge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = two_tracks(&dir);
        let b = dir.join("second.mp4");
        util::ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=660:d=3",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "30",
            "-c:a",
            "aac",
            &b.to_string_lossy(),
        ])
        .unwrap();
        let shared =
            Arc::new(Shared::new(Config { output_dir: dir.clone(), notifications: false, ..Config::default() }));
        spawn_merge(shared.clone(), vec![a, b], "Test".into());
        let done = wait_jobs(&shared);
        let out = done.last().unwrap().result.clone().unwrap().unwrap();
        // Copied streams and different stream counts still make a playable mkv.
        let info = util::probe(&out).unwrap();
        assert!((info.duration - 13.0).abs() < 1.0, "duration {}", info.duration);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moving_to_another_game() {
        let root = std::env::temp_dir().join(format!("nimbleclips-move-{}", std::process::id()));
        let from = root.join("Clips/Desktop");
        std::fs::create_dir_all(&from).unwrap();
        let cfg = Config { output_dir: root.clone(), organize_by_game: true, ..Config::default() };
        let shared = Shared::new(cfg);
        let file = from.join("Desktop 2026-01-02 03-04-05.mp4");
        std::fs::write(&file, b"x").unwrap();
        shared.library.lock().unwrap().update(&file, |m| {
            m.game = Some("Desktop".into());
            m.favorite = true;
        });
        let moved = set_game(&shared, &file, "Minecraft").unwrap();
        assert_eq!(moved, root.join("Clips/Minecraft/Minecraft 2026-01-02 03-04-05.mp4"));
        assert!(moved.is_file() && !file.exists());
        let meta = shared.library.lock().unwrap().get(&moved);
        assert!(meta.favorite && meta.game.as_deref() == Some("Minecraft"));
        // A name the user chose is kept.
        let named = moved.with_file_name("best jump.mp4");
        std::fs::rename(&moved, &named).unwrap();
        assert_eq!(set_game(&shared, &named, "Celeste").unwrap(), root.join("Clips/Celeste/best jump.mp4"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
