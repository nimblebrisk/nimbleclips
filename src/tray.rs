//! The notification-area icon: keeps NimbleClips reachable after its window is closed.
//!
//! Windows: the shell's notification area. Linux: StatusNotifierItem over D-Bus, which
//! KDE, most panels (waybar, etc.) and GNOME with an extension show. When the desktop has
//! no such area, `start` returns None and closing the window simply quits, as the
//! icon would otherwise be the only way back in and nobody could see it.

use crate::engine::{Cmd, Shared};
use std::sync::Arc;
use std::sync::mpsc::Sender;

const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// The app icon as RGBA pixels, with its size.
pub fn icon_rgba() -> (Vec<u8>, u32, u32) {
    let img =
        image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png).expect("built-in icon").into_rgba8();
    let (w, h) = img.dimensions();
    (img.into_raw(), w, h)
}

/// What the menu says right now.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Model {
    pub status: String,
    pub clip: String,
    pub record: String,
    pub buffer: String,
    pub running: bool,
}

pub fn model(shared: &Shared) -> Model {
    let status = shared.status.lock().unwrap().clone();
    let cfg = shared.config();
    let line = if status.recording_since.is_some() {
        "Recording".to_string()
    } else if status.running {
        let d = status.description.trim();
        // Game capture says what it is waiting for; others just say it is on.
        if d.starts_with("Waiting") { d.to_string() } else { "Replay buffer on".to_string() }
    } else if status.starting {
        "Starting…".into()
    } else {
        "Replay buffer off".into()
    };
    Model {
        status: line,
        clip: format!("Save last {}", crate::config::fmt_secs(cfg.clip_seconds)),
        record: if status.recording_since.is_some() { "Stop recording" } else { "Start recording" }.into(),
        buffer: if status.running || status.starting { "Turn replay buffer off" } else { "Turn replay buffer on" }
            .into(),
        running: status.running,
    }
}

fn send(tx: &Sender<Cmd>, cmd: Cmd) {
    let _ = tx.send(cmd);
}

// ---------------------------------------------------------------- Linux

#[cfg(target_os = "linux")]
pub struct Tray {
    handle: ksni::blocking::Handle<Item>,
}

#[cfg(target_os = "linux")]
struct Item {
    model: Model,
    shared: Arc<Shared>,
    tx: Sender<Cmd>,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for Item {
    fn id(&self) -> String {
        "io.github.nimblebrisk.nimbleclips".into()
    }

    fn title(&self) -> String {
        "NimbleClips".into()
    }

    fn icon_name(&self) -> String {
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let (mut data, width, height) = icon_rgba();
        for px in data.chunks_exact_mut(4) {
            px.rotate_right(1); // RGBA to ARGB
        }
        vec![ksni::Icon { width: width as i32, height: height as i32, data }]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "NimbleClips".into(), description: self.model.status.clone(), ..Default::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.shared.request_open();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        let item = |label: &str, enabled: bool, f: fn(&mut Item)| -> ksni::MenuItem<Item> {
            StandardItem { label: label.into(), enabled, activate: Box::new(f), ..Default::default() }.into()
        };
        let m = &self.model;
        vec![
            item("Open NimbleClips", true, |t| t.shared.request_open()),
            StandardItem { label: m.status.clone(), enabled: false, ..Default::default() }.into(),
            ksni::MenuItem::Separator,
            item(&m.clip, m.running, |t| send(&t.tx, Cmd::SaveClip(0))),
            item("Screenshot", m.running, |t| send(&t.tx, Cmd::Screenshot)),
            item(&m.record, m.running, |t| send(&t.tx, Cmd::ToggleRecording)),
            item(&m.buffer, true, |t| {
                let on = t.shared.status.lock().unwrap().running;
                send(&t.tx, if on { Cmd::StopBuffer } else { Cmd::StartBuffer });
            }),
            ksni::MenuItem::Separator,
            item("Quit", true, |t| t.shared.request_quit()),
        ]
    }
}

#[cfg(target_os = "linux")]
impl Tray {
    /// None when the desktop has no notification area to put it in.
    pub fn start(shared: &Arc<Shared>, tx: &Sender<Cmd>) -> Option<Tray> {
        use ksni::blocking::TrayMethods;
        let item = Item { model: model(shared), shared: shared.clone(), tx: tx.clone() };
        match item.spawn() {
            Ok(handle) => Some(Tray { handle }),
            Err(e) => {
                shared.log(format!("No system tray on this desktop ({e}); closing the window will quit."));
                None
            }
        }
    }

    pub fn refresh(&self, shared: &Shared) {
        let new = model(shared);
        self.handle.update(|t: &mut Item| {
            if t.model != new {
                t.model = new;
            }
        });
    }
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
pub struct Tray {
    icon: tray_icon::TrayIcon,
    open: tray_icon::menu::MenuItem,
    status: tray_icon::menu::MenuItem,
    clip: tray_icon::menu::MenuItem,
    shot: tray_icon::menu::MenuItem,
    record: tray_icon::menu::MenuItem,
    buffer: tray_icon::menu::MenuItem,
    last: std::cell::RefCell<Model>,
}

#[cfg(windows)]
impl Tray {
    /// Must be called on the thread that pumps window messages (the main thread).
    pub fn start(shared: &Arc<Shared>, tx: &Sender<Cmd>) -> Option<Tray> {
        use std::sync::Mutex;
        use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
        use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

        let m = model(shared);
        let open = MenuItem::new("Open NimbleClips", true, None);
        let status = MenuItem::new(&m.status, false, None);
        let clip = MenuItem::new(&m.clip, m.running, None);
        let shot = MenuItem::new("Screenshot", m.running, None);
        let record = MenuItem::new(&m.record, m.running, None);
        let buffer = MenuItem::new(&m.buffer, true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &status, &PredefinedMenuItem::separator(), &clip, &shot, &record, &buffer]).ok()?;
        menu.append_items(&[&PredefinedMenuItem::separator(), &quit]).ok()?;

        let (rgba, w, h) = icon_rgba();
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("NimbleClips")
            .with_icon(tray_icon::Icon::from_rgba(rgba, w, h).ok()?)
            .build()
            .map_err(|e| shared.log(format!("Could not create the tray icon: {e}")))
            .ok()?;

        let ids = [
            open.id().clone(),
            clip.id().clone(),
            shot.id().clone(),
            record.id().clone(),
            buffer.id().clone(),
            quit.id().clone(),
        ];
        let (s, t) = (shared.clone(), Mutex::new(tx.clone()));
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let tx = t.lock().unwrap();
            if e.id == ids[0] {
                s.request_open();
            } else if e.id == ids[1] {
                send(&tx, Cmd::SaveClip(0));
            } else if e.id == ids[2] {
                send(&tx, Cmd::Screenshot);
            } else if e.id == ids[3] {
                send(&tx, Cmd::ToggleRecording);
            } else if e.id == ids[4] {
                let on = s.status.lock().unwrap().running;
                send(&tx, if on { Cmd::StopBuffer } else { Cmd::StartBuffer });
            } else if e.id == ids[5] {
                s.request_quit();
            }
        })));
        let s = shared.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                s.request_open();
            }
        }));
        Some(Tray { icon, open, status, clip, shot, record, buffer, last: Default::default() })
    }

    pub fn refresh(&self, shared: &Shared) {
        let new = model(shared);
        if *self.last.borrow() == new {
            return;
        }
        self.status.set_text(&new.status);
        self.clip.set_text(&new.clip);
        self.record.set_text(&new.record);
        self.buffer.set_text(&new.buffer);
        for item in [&self.clip, &self.shot, &self.record] {
            item.set_enabled(new.running);
        }
        let _ = self.icon.set_tooltip(Some(format!("NimbleClips: {}", new.status)));
        let _ = &self.open;
        *self.last.borrow_mut() = new;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_decodes() {
        let (rgba, w, h) = icon_rgba();
        assert_eq!((w, h), (256, 256));
        assert_eq!(rgba.len(), 256 * 256 * 4);
    }

    #[test]
    fn menu_follows_status() {
        let shared = Shared::new(crate::config::Config::default());
        assert_eq!(model(&shared).status, "Replay buffer off");
        shared.status.lock().unwrap().running = true;
        shared.status.lock().unwrap().description = "Waiting for a fullscreen game".into();
        let m = model(&shared);
        assert_eq!(m.status, "Waiting for a fullscreen game");
        assert_eq!(m.buffer, "Turn replay buffer off");
        assert!(m.clip.starts_with("Save last "));
    }
}
