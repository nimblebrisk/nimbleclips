//! The clip's timeline: one lane of waveform per audio track, the trim handles and
//! the playhead, all on one bar.

use crate::theme::{ACCENT, MUTED};
use crate::util;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Columns of loudness kept per track; more than a wide window has pixels for.
const COLUMNS: usize = 1600;
const RATE: f64 = 8000.0;
const LANE: f32 = 30.0;
/// How close to a handle a press has to be to grab it.
const REACH: f32 = 9.0;

/// Loudness over time for every track, filled in from a background thread.
/// `window` is the visible part of the clip in seconds; `None` means the whole clip.
pub struct Waveforms {
    path: PathBuf,
    duration: f64,
    tracks: Arc<Mutex<Vec<Vec<f32>>>>,
    cancel: Arc<AtomicBool>,
    window: Mutex<Option<(f64, f64)>>,
}

impl Waveforms {
    pub fn load(path: &Path, duration: f64, window: Option<(f64, f64)>, count: usize, ctx: egui::Context) -> Waveforms {
        let tracks = Arc::new(Mutex::new(vec![Vec::new(); count]));
        let cancel = Arc::new(AtomicBool::new(false));
        let window = Mutex::new(window);
        let (path, out, stop): (PathBuf, _, _) = (path.into(), tracks.clone(), cancel.clone());
        let path_clone = path.clone();
        let (ws, we) = *window.lock().unwrap().as_ref().unwrap_or(&(0.0, duration));
        std::thread::spawn(move || {
            for i in 0..count {
                let peaks = peaks(&path_clone, i, ws, we, &stop);
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                out.lock().unwrap()[i] = peaks;
                ctx.request_repaint();
            }
        });
        Waveforms { path, duration, tracks, cancel, window }
    }

    /// Re-decode when the visible window changes so the zoom stays sharp.
    pub fn set_window(&mut self, window: Option<(f64, f64)>) {
        let mut current = self.window.lock().unwrap();
        if *current == window {
            return;
        }
        *current = window;
        let cancel = Arc::new(AtomicBool::new(false));
        let old = std::mem::replace(&mut self.cancel, cancel);
        old.store(true, Ordering::Relaxed);
        let (ws, we) = window.unwrap_or((0.0, self.duration));
        let mut tracks = self.tracks.lock().unwrap();
        for t in tracks.iter_mut() {
            t.clear();
        }
        let count = tracks.len();
        let (path, out, stop): (PathBuf, _, _) = (self.path.clone(), self.tracks.clone(), self.cancel.clone());
        drop(tracks);
        std::thread::spawn(move || {
            for i in 0..count {
                let peaks = peaks(&path, i, ws, we, &stop);
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                out.lock().unwrap()[i] = peaks;
            }
        });
    }
}

/// The loudest sample (0 to 1) in each of `COLUMNS` equal slices of `[t_start, t_end]`.
fn peaks(path: &Path, track: usize, t_start: f64, t_end: f64, cancel: &AtomicBool) -> Vec<f32> {
    let mut cmd = util::command("ffmpeg");
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-ss",
        &format!("{t_start:.3}"),
        "-t",
        &format!("{:.3}", t_end - t_start),
        "-i",
    ])
    .arg(path);
    cmd.args(["-map", &format!("0:a:{track}"), "-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "pipe:1"]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    util::die_with_parent(&mut cmd);
    let Ok(mut child) = cmd.spawn() else { return Vec::new() };
    util::attach_to_job(&child);
    let mut out = vec![0.0f32; COLUMNS];
    let total = ((t_end - t_start) * RATE).max(1.0);
    if let Some(mut pipe) = child.stdout.take() {
        let mut buf = [0u8; 16384];
        let mut sample = 0usize;
        // A read can end half way through a sample.
        let mut held = 0;
        while !cancel.load(Ordering::Relaxed) {
            let n = match pipe.read(&mut buf[held..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => n + held,
            };
            for b in buf[..n].chunks_exact(2) {
                let column = ((sample as f64 / total * COLUMNS as f64) as usize).min(COLUMNS - 1);
                let level = i16::from_le_bytes([b[0], b[1]]).unsigned_abs() as f32 / 32768.0;
                out[column] = out[column].max(level);
                sample += 1;
            }
            held = n % 2;
            if held == 1 {
                buf[0] = buf[n - 1];
            }
        }
    }
    util::kill_child(&mut child);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Start,
    End,
    Head,
}

/// Which part a press at `x` takes hold of, given where the two handles are.
fn pick(x: f32, start_x: f32, end_x: f32) -> Grab {
    let (to_start, to_end) = ((x - start_x).abs(), (x - end_x).abs());
    if to_start.min(to_end) > REACH {
        Grab::Head
    } else if to_start < to_end || (to_start == to_end && x < start_x) {
        Grab::Start
    } else {
        Grab::End
    }
}

pub struct View<'a> {
    pub duration: f64,
    pub start: f64,
    pub end: f64,
    pub position: f64,
    pub waveforms: &'a Waveforms,
    pub names: &'a [String],
    pub volumes: &'a [f32],
}

/// Draws the bar over `window` (`None` = whole clip). While it is held, returns what
/// is being moved and to what time. `grab` remembers what the press took hold of.
/// Dragging a handle past a window edge pans the window along with it.
pub fn show(ui: &mut Ui, view: View, window: &mut Option<(f64, f64)>, grab: &mut Option<Grab>) -> Option<(Grab, f64)> {
    let tracks = view.waveforms.tracks.lock().unwrap();
    let lanes = tracks.len().max(1);
    let size = Vec2::new(ui.available_width(), LANE * lanes as f32 + 4.0);
    let (outer, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    // Room at both ends so the handles are not cut off.
    let rect = outer.shrink2(Vec2::new(6.0, 0.0));
    let (ws, we) = window.unwrap_or((0.0, view.duration));
    let span = (we - ws).max(0.01);
    let x_of = |t: f64| rect.left() + ((t - ws) / span).clamp(0.0, 1.0) as f32 * rect.width();
    let t_of = |x: f32| ws + ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * span;
    let (start_x, end_x) = (x_of(view.start), x_of(view.end));

    let painter = ui.painter_at(outer);
    painter.rect_filled(rect, 4.0, Color32::from_gray(16));
    for (i, peaks) in tracks.iter().enumerate() {
        let middle = rect.top() + 2.0 + LANE * (i as f32 + 0.5);
        let gain = view.volumes.get(i).copied().unwrap_or(1.0);
        let mut x = rect.left();
        while x < rect.right() && !peaks.is_empty() {
            // The loudest column under this two-point wide bar.
            let last = peaks.len().saturating_sub(1);
            let from = (((x - rect.left()) / rect.width() * peaks.len() as f32) as usize).min(last);
            let to = ((x + 2.0 - rect.left()) / rect.width() * peaks.len() as f32).ceil() as usize;
            let level = peaks[from..to.clamp(from + 1, last + 1)].iter().fold(0.0f32, |a, b| a.max(*b));
            // Square root, so quiet speech is still visible.
            let half = (level * gain).min(1.0).sqrt() * (LANE * 0.5 - 2.0);
            let inside = x >= start_x && x <= end_x;
            let color = if inside { ACCENT } else { Color32::from_gray(70) };
            let bar =
                Rect::from_min_max(Pos2::new(x, middle - half.max(0.5)), Pos2::new(x + 1.5, middle + half.max(0.5)));
            painter.rect_filled(bar, 0.0, color);
            x += 2.0;
        }
        if let Some(name) = view.names.get(i) {
            let at = Pos2::new(rect.left() + 6.0, middle - LANE * 0.5 + 2.0);
            let galley = painter.layout_no_wrap(name.clone(), FontId::proportional(10.0), MUTED);
            let back = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(3.0, 0.0));
            painter.rect_filled(back, 3.0, Color32::from_black_alpha(180));
            painter.galley(at, galley, MUTED);
        }
    }
    if tracks.is_empty() {
        painter.text(rect.center(), Align2::CENTER_CENTER, "no sound", FontId::proportional(11.0), MUTED);
    }
    // The selected part, its two handles, then the playhead over everything.
    let selection = Rect::from_x_y_ranges(start_x..=end_x, rect.y_range());
    painter.rect_stroke(selection, 3.0, Stroke::new(1.5, ACCENT), egui::StrokeKind::Inside);
    for x in [start_x, end_x] {
        let handle = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(8.0, rect.height()));
        painter.rect_filled(handle, 3.0, ACCENT);
        painter.vline(x, rect.center().y - 6.0..=rect.center().y + 6.0, Stroke::new(1.5, Color32::WHITE));
    }
    painter.vline(x_of(view.position), outer.y_range(), Stroke::new(2.0, Color32::WHITE));

    let hover = response.hover_pos().map(|p| pick(p.x, start_x, end_x));
    if matches!(grab.or(hover), Some(Grab::Start | Grab::End)) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    // A quick click arrives as `clicked` without ever being seen held down.
    if !(response.is_pointer_button_down_on() || response.clicked() || response.dragged()) {
        *grab = None;
        return None;
    }
    let pointer = response.interact_pointer_pos()?;
    let held = *grab.get_or_insert_with(|| {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pointer);
        pick(origin.x, start_x, end_x)
    });
    // Drag a handle past a window edge and the window pans along with it.
    if response.dragged() {
        let delta_t = (response.drag_delta().x / rect.width() * span as f32) as f64;
        match held {
            Grab::Start if ws > 0.0 && view.start <= ws + 0.75 => {
                let mut nws = (ws + delta_t).max(0.0);
                let nwe = (nws + span).min(view.duration);
                nws = (nwe - span).max(0.0);
                *window = Some((nws, nwe));
            }
            Grab::End if we < view.duration && view.end >= we - 0.75 => {
                let mut nwe = (we + delta_t).min(view.duration);
                let nws = (nwe - span).max(0.0);
                nwe = (nws + span).min(view.duration);
                *window = Some((nws, nwe));
            }
            _ => {}
        }
    }
    Some((held, t_of(pointer.x)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_take_the_nearest_handle() {
        assert_eq!(pick(100.0, 10.0, 200.0), Grab::Head);
        assert_eq!(pick(14.0, 10.0, 200.0), Grab::Start);
        assert_eq!(pick(195.0, 10.0, 200.0), Grab::End);
        // Handles on top of each other: the side pressed decides.
        assert_eq!(pick(48.0, 50.0, 50.0), Grab::Start);
        assert_eq!(pick(52.0, 50.0, 50.0), Grab::End);
    }

    /// Needs ffmpeg. Quiet for the first half, loud for the second.
    #[test]
    fn waveform_follows_the_sound() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let file = std::env::temp_dir().join(format!("nimbleclips-wave-{}.wav", std::process::id()));
        util::ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=2",
            "-af",
            "volume='if(lt(t,1),0.1,4)':eval=frame",
            &file.to_string_lossy(),
        ])
        .unwrap();
        let p = peaks(&file, 0, 0.0, 2.0, &AtomicBool::new(false));
        let loudest = |r: std::ops::Range<usize>| p[r].iter().fold(0.0f32, |a, b| a.max(*b));
        let (quiet, loud) = (loudest(0..COLUMNS / 3), loudest(COLUMNS * 2 / 3..COLUMNS));
        assert!(quiet > 0.0 && loud > quiet * 10.0, "{quiet} {loud}");
        let _ = std::fs::remove_file(&file);
    }

    /// Presses, drags and clicks on the bar as the window would deliver them.
    #[test]
    fn dragging_and_clicking() {
        let ctx = egui::Context::default();
        let waveforms = Waveforms::load(Path::new("unused"), 10.0, None, 0, ctx.clone());
        let mut grab = None;
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1012.0, 400.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut got = None;
            let mut output = ctx.run_ui(input, |ui| {
                let view = View {
                    duration: 10.0,
                    start: 2.0,
                    end: 8.0,
                    position: 0.0,
                    waveforms: &waveforms,
                    names: &[],
                    volumes: &[],
                };
                let at = ui.cursor().min;
                let width = ui.available_width();
                got = show(ui, view, &mut None, &mut grab).map(|(g, t)| (g, t, at, width));
            });
            // Nothing is drawn here, so the font texture goes unused.
            output.textures_delta.clear();
            got
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        // Find where the bar is by pressing in the middle of it.
        frame(vec![]);
        let middle = Pos2::new(506.0, 20.0);
        frame(vec![egui::Event::PointerMoved(middle)]);
        let (part, t, at, width) = frame(vec![button(middle, true)]).expect("press is seen");
        assert_eq!(part, Grab::Head);
        frame(vec![button(middle, false)]);
        assert!(frame(vec![]).is_none(), "let go");
        let x_of = |t: f32| at.x + 6.0 + t / 10.0 * (width - 12.0);
        assert!((t - ((middle.x - x_of(0.0)) / (width - 12.0) * 10.0) as f64).abs() < 0.01, "{t}");

        // Take the start handle and drag it to 4 s; it keeps hold past the other handle.
        let from = Pos2::new(x_of(2.0), middle.y);
        frame(vec![egui::Event::PointerMoved(from)]);
        frame(vec![button(from, true)]);
        for target in [4.0, 9.0] {
            let to = Pos2::new(x_of(target), middle.y);
            let (part, t, ..) = frame(vec![egui::Event::PointerMoved(to)]).unwrap();
            assert_eq!(part, Grab::Start);
            assert!((t - target as f64).abs() < 0.05, "{t}");
        }
        frame(vec![button(Pos2::new(x_of(9.0), middle.y), false)]);
        frame(vec![]);

        // A click that goes down and up within one frame still seeks.
        let click = Pos2::new(x_of(5.0), middle.y);
        frame(vec![egui::Event::PointerMoved(click)]);
        let (part, t, ..) = frame(vec![button(click, true), button(click, false)]).expect("quick click");
        assert!(part == Grab::Head && (t - 5.0).abs() < 0.05, "{part:?} {t}");
    }
}
