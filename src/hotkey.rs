//! Global hotkeys.
//!
//! * Windows / macOS / Linux X11: the `global-hotkey` crate (OS-level registration).
//! * Linux (X11 and Wayland): reading keyboards and mice directly from /dev/input,
//!   which works under every compositor but needs membership in the `input` group.
//! * Anything else: bind keys in your desktop's settings to `nimbleclips save` etc.

use crate::config::{Action, Bind};
use crate::engine::Cmd;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, RwLock};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub key: String,
}

const NAMED_KEYS: &[&str] = &[
    "Space",
    "Enter",
    "Tab",
    "Escape",
    "Backspace",
    "Insert",
    "Delete",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Up",
    "Down",
    "Left",
    "Right",
    "Minus",
    "Equals",
    "Comma",
    "Period",
    "Slash",
    "Backslash",
    "Semicolon",
    "Quote",
    "Backtick",
    "LeftBracket",
    "RightBracket",
    "PrintScreen",
    "ScrollLock",
    "Pause",
    "Mouse4",
    "Mouse5",
];

/// Normalise a key name ("f8" -> "F8", "pgup" -> "PageUp"), or None if unknown.
pub fn canonical_key(name: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    let alias = match lower.as_str() {
        "esc" => "escape",
        "return" => "enter",
        "del" => "delete",
        "ins" => "insert",
        "pgup" => "pageup",
        "pgdn" | "pgdown" => "pagedown",
        "arrowup" => "up",
        "arrowdown" => "down",
        "arrowleft" => "left",
        "arrowright" => "right",
        "openbracket" | "[" => "leftbracket",
        "closebracket" | "]" => "rightbracket",
        "grave" | "`" => "backtick",
        "-" => "minus",
        "=" => "equals",
        "," => "comma",
        "." => "period",
        "/" => "slash",
        "\\" => "backslash",
        ";" => "semicolon",
        "'" => "quote",
        "prtsc" | "print" | "sysrq" => "printscreen",
        "extra1" | "mouseback" | "xbutton1" => "mouse4",
        "extra2" | "mouseforward" | "xbutton2" => "mouse5",
        other => other,
    };
    if alias.len() == 1 && alias.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Some(alias.to_ascii_uppercase());
    }
    if let Some(n) = alias.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        return (1..=24).contains(&n).then(|| format!("F{n}"));
    }
    if let Some(n) = alias.strip_prefix("num").and_then(|n| n.parse::<u8>().ok()) {
        return (n <= 9).then(|| format!("Num{n}"));
    }
    NAMED_KEYS.iter().find(|k| k.eq_ignore_ascii_case(alias)).map(|k| k.to_string())
}

impl Hotkey {
    pub fn parse(s: &str) -> Option<Hotkey> {
        let mut hk = Hotkey::default();
        for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => hk.ctrl = true,
                "shift" => hk.shift = true,
                "alt" | "option" => hk.alt = true,
                "super" | "meta" | "win" | "cmd" | "logo" => hk.meta = true,
                _ => {
                    if !hk.key.is_empty() {
                        return None;
                    }
                    hk.key = canonical_key(part)?;
                }
            }
        }
        (!hk.key.is_empty()).then_some(hk)
    }

    pub fn from_egui(key: eframe::egui::Key, m: eframe::egui::Modifiers) -> Option<Hotkey> {
        Some(Hotkey {
            ctrl: m.ctrl,
            shift: m.shift,
            alt: m.alt,
            meta: m.mac_cmd || (cfg!(not(target_os = "macos")) && m.command && !m.ctrl),
            key: canonical_key(key.name())?,
        })
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.meta {
            parts.push("Super");
        }
        parts.push(&self.key);
        write!(f, "{}", parts.join("+"))
    }
}

pub fn action_cmd(a: Action) -> Cmd {
    match a {
        Action::SaveClip { seconds } => Cmd::SaveClip(seconds),
        Action::Screenshot => Cmd::Screenshot,
        Action::ToggleRecording => Cmd::ToggleRecording,
        Action::ToggleMic => Cmd::ToggleMic,
    }
}

type Bindings = Arc<RwLock<Vec<(Hotkey, Action)>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Waiting for the desktop (it may be showing an approval dialog).
    Starting,
    Portal,
    InputDevices,
    Global,
    Unavailable,
}

#[derive(Clone)]
struct State {
    mode: Mode,
    status: String,
}

fn set_state(state: &Mutex<State>, mode: Mode, status: impl Into<String>) {
    let status = status.into();
    eprintln!("hotkeys: {status}");
    *state.lock().unwrap() = State { mode, status: status.into() };
}

pub struct Hotkeys {
    bindings: Bindings,
    /// While true, presses are ignored (the settings page is recording a new key).
    pub suspended: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
    global: Option<GlobalState>,
    /// Asks the portal thread to apply changed bindings.
    #[cfg(target_os = "linux")]
    rebind: Option<Sender<()>>,
    #[cfg(target_os = "linux")]
    tx: Sender<Cmd>,
}

struct GlobalState {
    manager: global_hotkey::GlobalHotKeyManager,
    registered: Vec<global_hotkey::hotkey::HotKey>,
    ids: Arc<Mutex<HashMap<u32, Action>>>,
}

fn parse_binds(binds: &[Bind]) -> Vec<(Hotkey, Action)> {
    binds.iter().filter_map(|b| Some((Hotkey::parse(&b.hotkey)?, b.action))).collect()
}

const MANUAL: &str = "Global hotkeys aren't set up yet. Use \"Copy keybinds\" below to add them to your \
                      desktop's settings, or allow keyboard access.";

/// Wayland: ask the desktop first, then read the keyboard directly, else leave it to the user.
#[cfg(target_os = "linux")]
fn run_portal(
    bindings: Bindings,
    suspended: Arc<AtomicBool>,
    tx: Sender<Cmd>,
    state: Arc<Mutex<State>>,
    changes: std::sync::mpsc::Receiver<()>,
) {
    use crate::portal;
    // Mouse buttons can't be desktop shortcuts; read just those directly when we're allowed to.
    let mouse_only = Arc::new(AtomicBool::new(true));
    let start_input = || input_devices::start(bindings.clone(), suspended.clone(), tx.clone(), mouse_only.clone());

    if let Err(e) = portal::ensure_desktop_entry() {
        eprintln!("could not write the desktop entry: {e:#}");
    }
    let mut wanted = portal::wanted(&bindings.read().unwrap());
    let result =
        portal::Portal::connect(tx.clone(), suspended.clone()).and_then(|mut p| p.bind(&wanted).map(|keys| (p, keys)));
    let describe = |keys: Vec<String>| format!("Global hotkeys provided by your desktop. {}", keys.join(", "));

    match result {
        Ok((mut p, keys)) => {
            set_state(&state, Mode::Portal, describe(keys));
            let has_mouse = bindings.read().unwrap().iter().any(|(h, _)| h.key.starts_with("Mouse"));
            if has_mouse {
                start_input();
            }
            while changes.recv().is_ok() {
                while changes.try_recv().is_ok() {}
                let new = portal::wanted(&bindings.read().unwrap());
                if new == wanted {
                    continue;
                }
                wanted = new;
                match p.bind(&wanted) {
                    Ok(keys) => set_state(&state, Mode::Portal, describe(keys)),
                    Err(e) => set_state(&state, Mode::Unavailable, format!("{MANUAL} ({e:#})")),
                }
            }
        }
        Err(e) => {
            eprintln!("desktop portal hotkeys unavailable: {e:#}");
            mouse_only.store(false, Ordering::Relaxed);
            if start_input() {
                set_state(&state, Mode::InputDevices, "Global hotkeys active (reading the keyboard directly).");
            } else {
                set_state(&state, Mode::Unavailable, MANUAL);
            }
        }
    }
}

impl Hotkeys {
    /// Must be called on the main thread (the OS hotkey APIs require it).
    pub fn start(tx: Sender<Cmd>, binds: &[Bind]) -> Hotkeys {
        let bindings: Bindings = Arc::new(RwLock::new(parse_binds(binds)));
        let suspended = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(State { mode: Mode::Unavailable, status: MANUAL.into() }));
        let mut hk = Hotkeys {
            bindings: bindings.clone(),
            suspended: suspended.clone(),
            state: state.clone(),
            global: None,
            #[cfg(target_os = "linux")]
            rebind: None,
            #[cfg(target_os = "linux")]
            tx: tx.clone(),
        };

        #[cfg(target_os = "linux")]
        {
            if crate::util::is_wayland() {
                let (changes_tx, changes_rx) = std::sync::mpsc::channel();
                hk.rebind = Some(changes_tx);
                set_state(&state, Mode::Starting, "Asking your desktop for global hotkeys…");
                std::thread::spawn(move || run_portal(bindings, suspended, tx, state, changes_rx));
                return hk;
            }
            if input_devices::start(bindings, suspended.clone(), tx.clone(), Default::default()) {
                set_state(&state, Mode::InputDevices, "Global hotkeys active (reading the keyboard directly).");
                return hk;
            }
        }

        match global_hotkey::GlobalHotKeyManager::new() {
            Ok(manager) => {
                let ids = Arc::new(Mutex::new(HashMap::new()));
                let thread_ids = ids.clone();
                std::thread::spawn(move || {
                    let rx = global_hotkey::GlobalHotKeyEvent::receiver();
                    while let Ok(ev) = rx.recv() {
                        if ev.state != global_hotkey::HotKeyState::Pressed || suspended.load(Ordering::Relaxed) {
                            continue;
                        }
                        if let Some(a) = thread_ids.lock().unwrap().get(&ev.id).copied() {
                            let _ = tx.send(action_cmd(a));
                        }
                    }
                });
                hk.global = Some(GlobalState { manager, registered: Vec::new(), ids });
                set_state(&hk.state, Mode::Global, "Global hotkeys active.");
                hk.update(binds);
            }
            Err(e) => set_state(&hk.state, Mode::Unavailable, format!("Could not register global hotkeys: {e}")),
        }
        hk
    }

    pub fn mode(&self) -> Mode {
        self.state.lock().unwrap().mode
    }

    pub fn status(&self) -> String {
        self.state.lock().unwrap().status.clone()
    }

    /// Try again after keyboard access was granted.
    #[cfg(target_os = "linux")]
    pub fn retry_input(&mut self) -> bool {
        if self.mode() != Mode::Unavailable {
            return false;
        }
        let started =
            input_devices::start(self.bindings.clone(), self.suspended.clone(), self.tx.clone(), Default::default());
        if started {
            set_state(&self.state, Mode::InputDevices, "Global hotkeys active (reading the keyboard directly).");
        }
        started
    }

    pub fn update(&mut self, binds: &[Bind]) {
        let parsed = parse_binds(binds);
        let mut problems = Vec::new();
        for b in binds {
            if Hotkey::parse(&b.hotkey).is_none() && !b.hotkey.trim().is_empty() {
                problems.push(format!("'{}' is not a valid hotkey", b.hotkey));
            }
        }
        *self.bindings.write().unwrap() = parsed.clone();
        #[cfg(target_os = "linux")]
        if let Some(rebind) = &self.rebind {
            let _ = rebind.send(());
        }

        if let Some(g) = &mut self.global {
            let _ = g.manager.unregister_all(&g.registered);
            g.registered.clear();
            let mut ids = g.ids.lock().unwrap();
            ids.clear();
            for (hk, action) in &parsed {
                match to_global(hk) {
                    Some(gh) => match g.manager.register(gh) {
                        Ok(()) => {
                            ids.insert(gh.id(), *action);
                            g.registered.push(gh);
                        }
                        Err(e) => problems.push(format!("{hk}: {e}")),
                    },
                    None => problems.push(format!("{hk} can't be used as a global hotkey here")),
                }
            }
            let status = if problems.is_empty() {
                "Global hotkeys active.".to_string()
            } else {
                format!("Some hotkeys could not be registered: {}", problems.join("; "))
            };
            set_state(&self.state, Mode::Global, status);
        } else if !problems.is_empty() {
            self.state.lock().unwrap().status = problems.join("; ");
        }
    }

    /// Temporarily release OS grabs so the key can reach our own window.
    pub fn suspend(&mut self, on: bool, binds: &[Bind]) {
        self.suspended.store(on, Ordering::Relaxed);
        if let Some(g) = &mut self.global {
            if on {
                let _ = g.manager.unregister_all(&g.registered);
                g.registered.clear();
            } else {
                self.update(binds);
            }
        }
    }
}

fn to_global(hk: &Hotkey) -> Option<global_hotkey::hotkey::HotKey> {
    let key = match hk.key.as_str() {
        "Mouse4" | "Mouse5" => return None,
        "Equals" => "Equal".to_string(),
        "Backtick" => "Backquote".to_string(),
        "LeftBracket" => "BracketLeft".to_string(),
        "RightBracket" => "BracketRight".to_string(),
        k if k.starts_with("Num") => format!("Numpad{}", &k[3..]),
        k => k.to_string(),
    };
    let mut s = String::new();
    if hk.ctrl {
        s.push_str("ctrl+");
    }
    if hk.shift {
        s.push_str("shift+");
    }
    if hk.alt {
        s.push_str("alt+");
    }
    if hk.meta {
        s.push_str("super+");
    }
    s.push_str(&key);
    s.parse().ok()
}

/// Whether keyboards can be read directly (membership in `input`, or per-device access).
#[cfg(target_os = "linux")]
pub fn can_read_input_devices() -> bool {
    input_devices::available()
}

#[cfg(target_os = "linux")]
mod input_devices {
    use super::*;
    use evdev::{Device, EventSummary, KeyCode};
    use std::collections::HashSet;
    use std::path::PathBuf;

    const CTRL: [u16; 2] = [29, 97];
    const SHIFT: [u16; 2] = [42, 54];
    const ALT: [u16; 2] = [56, 100];
    const META: [u16; 2] = [125, 126];

    /// Linux input event code for one of our key names.
    pub fn code(key: &str) -> Option<u16> {
        const ROWS: [(&str, u16); 3] = [("QWERTYUIOP", 16), ("ASDFGHJKL", 30), ("ZXCVBNM", 44)];
        if key.len() == 1 {
            let c = key.chars().next()?;
            if c.is_ascii_digit() {
                let d = c.to_digit(10)? as u16;
                return Some(if d == 0 { 11 } else { d + 1 });
            }
            for (row, start) in ROWS {
                if let Some(i) = row.find(c) {
                    return Some(start + i as u16);
                }
            }
            return None;
        }
        if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
            return match n {
                1..=10 => Some(58 + n),
                11 => Some(87),
                12 => Some(88),
                13..=24 => Some(170 + n),
                _ => None,
            };
        }
        if let Some(n) = key.strip_prefix("Num").and_then(|n| n.parse::<usize>().ok()) {
            return [82, 79, 80, 81, 75, 76, 77, 71, 72, 73].get(n).copied();
        }
        Some(match key {
            "Space" => 57,
            "Enter" => 28,
            "Tab" => 15,
            "Escape" => 1,
            "Backspace" => 14,
            "Insert" => 110,
            "Delete" => 111,
            "Home" => 102,
            "End" => 107,
            "PageUp" => 104,
            "PageDown" => 109,
            "Up" => 103,
            "Down" => 108,
            "Left" => 105,
            "Right" => 106,
            "Minus" => 12,
            "Equals" => 13,
            "Comma" => 51,
            "Period" => 52,
            "Slash" => 53,
            "Backslash" => 43,
            "Semicolon" => 39,
            "Quote" => 40,
            "Backtick" => 41,
            "LeftBracket" => 26,
            "RightBracket" => 27,
            "PrintScreen" => 99,
            "ScrollLock" => 70,
            "Pause" => 119,
            "Mouse4" => KeyCode::BTN_SIDE.0,
            "Mouse5" => KeyCode::BTN_EXTRA.0,
            _ => return None,
        })
    }

    pub fn available() -> bool {
        evdev::enumerate().any(|(_, d)| relevant(&d))
    }

    fn relevant(d: &Device) -> bool {
        d.supported_keys()
            .is_some_and(|k| k.contains(KeyCode::KEY_A) || k.contains(KeyCode::KEY_F8) || k.contains(KeyCode::BTN_SIDE))
    }

    struct Shared {
        bindings: Bindings,
        suspended: Arc<AtomicBool>,
        tx: Sender<Cmd>,
        mouse_only: Arc<AtomicBool>,
        pressed: Mutex<HashSet<u16>>,
        open: Mutex<HashSet<PathBuf>>,
    }

    pub fn start(bindings: Bindings, suspended: Arc<AtomicBool>, tx: Sender<Cmd>, mouse_only: Arc<AtomicBool>) -> bool {
        let devices: Vec<(PathBuf, Device)> = evdev::enumerate().filter(|(_, d)| relevant(d)).collect();
        if devices.is_empty() {
            return false;
        }
        let shared = Arc::new(Shared {
            bindings,
            suspended,
            tx,
            mouse_only,
            pressed: Mutex::new(HashSet::new()),
            open: Mutex::new(HashSet::new()),
        });
        for (path, dev) in devices {
            spawn_reader(shared.clone(), path, dev);
        }
        // Pick up keyboards and mice plugged in later.
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3));
                let Ok(entries) = std::fs::read_dir("/dev/input") else { continue };
                for e in entries.flatten() {
                    let path = e.path();
                    let is_event = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("event"));
                    if !is_event || shared.open.lock().unwrap().contains(&path) {
                        continue;
                    }
                    if let Ok(dev) = Device::open(&path)
                        && relevant(&dev)
                    {
                        spawn_reader(shared.clone(), path, dev);
                    }
                }
            }
        });
        true
    }

    fn spawn_reader(shared: Arc<Shared>, path: PathBuf, mut dev: Device) {
        shared.open.lock().unwrap().insert(path.clone());
        std::thread::spawn(move || {
            while let Ok(events) = dev.fetch_events() {
                for ev in events {
                    if let EventSummary::Key(_, code, value) = ev.destructure() {
                        handle(&shared, code.0, value);
                    }
                }
            }
            shared.open.lock().unwrap().remove(&path);
        });
    }

    fn handle(s: &Shared, ev_code: u16, value: i32) {
        let mut pressed = s.pressed.lock().unwrap();
        match value {
            0 => {
                pressed.remove(&ev_code);
            }
            1 => {
                pressed.insert(ev_code);
                let is_mod = [CTRL, SHIFT, ALT, META].iter().any(|m| m.contains(&ev_code));
                if is_mod || s.suspended.load(Ordering::Relaxed) {
                    return;
                }
                let down = |m: [u16; 2]| m.iter().any(|c| pressed.contains(c));
                let (ctrl, shift, alt, meta) = (down(CTRL), down(SHIFT), down(ALT), down(META));
                for (hk, action) in s.bindings.read().unwrap().iter() {
                    if code(&hk.key) == Some(ev_code)
                        && (!s.mouse_only.load(Ordering::Relaxed) || hk.key.starts_with("Mouse"))
                        && hk.ctrl == ctrl
                        && hk.shift == shift
                        && hk.alt == alt
                        && hk.meta == meta
                    {
                        let _ = s.tx.send(action_cmd(*action));
                    }
                }
            }
            _ => {} // 2 = key repeat
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints() {
        let hk = Hotkey::parse("ctrl + shift + f8").unwrap();
        assert!(hk.ctrl && hk.shift && !hk.alt);
        assert_eq!(hk.to_string(), "Ctrl+Shift+F8");
        assert_eq!(Hotkey::parse("Alt+pgup").unwrap().key, "PageUp");
        assert!(Hotkey::parse("Ctrl+").is_none());
        assert!(Hotkey::parse("A+B").is_none());
    }

    #[test]
    fn global_hotkey_names_resolve() {
        for k in ["F8", "A", "1", "Num5", "PageUp", "Equals", "Backtick", "LeftBracket", "PrintScreen", "Up"] {
            assert!(to_global(&Hotkey::parse(k).unwrap()).is_some(), "{k}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn evdev_codes() {
        use input_devices::code;
        assert_eq!(code("A"), Some(30));
        assert_eq!(code("M"), Some(50));
        assert_eq!(code("1"), Some(2));
        assert_eq!(code("0"), Some(11));
        assert_eq!(code("F8"), Some(66));
        assert_eq!(code("F12"), Some(88));
        assert_eq!(code("F13"), Some(183));
        assert_eq!(code("Num0"), Some(82));
        assert_eq!(code("Mouse4"), Some(0x113));
    }
}
