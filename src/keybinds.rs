//! Fallback for desktops where we can't get hotkeys ourselves: ready-made keybind
//! lines for the user's desktop that run `nimbleclips save` and friends.

use crate::config::{Action, Bind, fmt_secs};
use crate::hotkey::Hotkey;
use crate::portal::xkb_name;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    Niri,
    Hyprland,
    Sway,
    Kde,
    Gnome,
    Other,
}

impl Desktop {
    pub fn from_env(xdg_current_desktop: &str) -> Desktop {
        let d = xdg_current_desktop.to_ascii_lowercase();
        let has = |n: &str| d.split(':').any(|p| p == n);
        if has("niri") {
            Desktop::Niri
        } else if has("hyprland") {
            Desktop::Hyprland
        } else if has("sway") {
            Desktop::Sway
        } else if has("kde") {
            Desktop::Kde
        } else if has("gnome") {
            Desktop::Gnome
        } else {
            Desktop::Other
        }
    }

    pub fn current() -> Desktop {
        Desktop::from_env(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
    }

    pub fn name(self) -> &'static str {
        match self {
            Desktop::Niri => "niri",
            Desktop::Hyprland => "Hyprland",
            Desktop::Sway => "Sway",
            Desktop::Kde => "KDE Plasma",
            Desktop::Gnome => "GNOME",
            Desktop::Other => "your desktop",
        }
    }

    /// Where the copied text goes.
    pub fn instructions(self) -> &'static str {
        match self {
            Desktop::Niri => "Paste inside the binds { } block of your niri config (~/.config/niri/config.kdl).",
            Desktop::Hyprland => "Paste into ~/.config/hypr/hyprland.conf.",
            Desktop::Sway => "Paste into ~/.config/sway/config, then reload Sway.",
            Desktop::Kde => {
                "System Settings > Keyboard > Shortcuts > Add New > Command. Add each command with its key."
            }
            Desktop::Gnome => {
                "Settings > Keyboard > View and Customize Shortcuts > Custom Shortcuts. Add each command with its key."
            }
            Desktop::Other => "Add each command as a custom keyboard shortcut in your desktop's settings.",
        }
    }
}

fn args(action: Action) -> Vec<String> {
    match action {
        Action::SaveClip { seconds: 0 } => vec!["save".into()],
        Action::SaveClip { seconds } => vec!["save".into(), seconds.to_string()],
        Action::Screenshot => vec!["screenshot".into()],
        Action::ToggleRecording => vec!["record".into()],
        Action::ToggleMic => vec!["mute-mic".into()],
    }
}

/// Quote for a shell-like command line, only when needed.
fn quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// `program` is how to run us: "nimbleclips" or a full path.
pub fn snippet(desktop: Desktop, binds: &[Bind], program: &str) -> String {
    let mut lines = Vec::new();
    for b in binds {
        let Some(hk) = Hotkey::parse(&b.hotkey) else { continue };
        let Some(key) = xkb_name(&hk.key) else { continue };
        // Single letters are written uppercase in compositor configs.
        let key = if key.len() == 1 { key.to_ascii_uppercase() } else { key };
        let mods = |ctrl: &'static str, shift: &'static str, alt: &'static str, meta: &'static str| {
            [(hk.ctrl, ctrl), (hk.shift, shift), (hk.alt, alt), (hk.meta, meta)]
                .into_iter()
                .filter_map(|(on, name)| on.then_some(name))
                .collect::<Vec<_>>()
        };
        let command = std::iter::once(quote(program)).chain(args(b.action)).collect::<Vec<_>>().join(" ");
        let combo = |names: Vec<&str>| names.into_iter().chain([key.as_str()]).collect::<Vec<_>>().join("+");
        lines.push(match desktop {
            Desktop::Niri => {
                let argv: Vec<String> = std::iter::once(program.to_string())
                    .chain(args(b.action))
                    .map(|a| format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\"")))
                    .collect();
                format!("{} {{ spawn {}; }}", combo(mods("Ctrl", "Shift", "Alt", "Super")), argv.join(" "))
            }
            Desktop::Hyprland => {
                format!("bind = {}, {key}, exec, {command}", mods("CTRL", "SHIFT", "ALT", "SUPER").join(" "))
            }
            Desktop::Sway => format!("bindsym {} exec {command}", combo(mods("Ctrl", "Shift", "Mod1", "Mod4"))),
            Desktop::Kde | Desktop::Gnome | Desktop::Other => {
                let what = match b.action {
                    Action::SaveClip { seconds: 0 } => "Save clip".to_string(),
                    Action::SaveClip { seconds } => format!("Save last {}", fmt_secs(seconds)),
                    Action::Screenshot => "Screenshot".into(),
                    Action::ToggleRecording => "Start/stop recording".into(),
                    Action::ToggleMic => "Mute/unmute microphone".into(),
                };
                format!("{what}\n  key: {hk}\n  command: {command}")
            }
        });
    }
    lines.join("\n")
}

/// Prefer the short name when `nimbleclips` on PATH is this very program.
pub fn program() -> String {
    let Ok(exe) = crate::util::own_exe() else { return "nimbleclips".into() };
    let on_path = std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join("nimbleclips"))
            .find(|p| p.is_file())
            .is_some_and(|p| p.canonicalize().ok() == exe.canonicalize().ok())
    });
    if on_path { "nimbleclips".into() } else { exe.to_string_lossy().into_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binds() -> Vec<Bind> {
        vec![
            Bind { hotkey: "F8".into(), action: Action::SaveClip { seconds: 0 } },
            Bind { hotkey: "Ctrl+Shift+A".into(), action: Action::SaveClip { seconds: 300 } },
            Bind { hotkey: "Mouse4".into(), action: Action::Screenshot },
        ]
    }

    #[test]
    fn detects_desktops() {
        assert_eq!(Desktop::from_env("niri"), Desktop::Niri);
        assert_eq!(Desktop::from_env("ubuntu:GNOME"), Desktop::Gnome);
        assert_eq!(Desktop::from_env("KDE"), Desktop::Kde);
        assert_eq!(Desktop::from_env("Hyprland"), Desktop::Hyprland);
        assert_eq!(Desktop::from_env("XFCE"), Desktop::Other);
    }

    #[test]
    fn writes_each_compositor_syntax() {
        assert_eq!(
            snippet(Desktop::Niri, &binds(), "nimbleclips"),
            "F8 { spawn \"nimbleclips\" \"save\"; }\nCtrl+Shift+A { spawn \"nimbleclips\" \"save\" \"300\"; }"
        );
        assert_eq!(
            snippet(Desktop::Hyprland, &binds(), "/a b/nimbleclips"),
            "bind = , F8, exec, '/a b/nimbleclips' save\nbind = CTRL SHIFT, A, exec, '/a b/nimbleclips' save 300"
        );
        assert_eq!(
            snippet(Desktop::Sway, &binds(), "nimbleclips"),
            "bindsym F8 exec nimbleclips save\nbindsym Ctrl+Shift+A exec nimbleclips save 300"
        );
    }
}
