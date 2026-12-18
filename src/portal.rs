//! Global hotkeys through the desktop portal (org.freedesktop.portal.GlobalShortcuts).
//!
//! This is the way Wayland intends: we ask for named shortcuts, the desktop assigns the
//! keys and tells us when they are pressed. We never see other typing.

use crate::config::{Action, fmt_secs};
use crate::engine::Cmd;
use crate::hotkey::{Hotkey, action_cmd};
use anyhow::{Context, Result, bail};
use futures_lite::{StreamExt, future::block_on};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use zbus::{Connection, Proxy};
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

pub const APP_ID: &str = "io.github.nimblebrisk.nimbleclips";
const DEST: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";

type Dict<'a> = HashMap<&'a str, Variant<'a>>;

/// One shortcut to request from the desktop.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub id: String,
    pub description: String,
    pub trigger: Option<String>,
    pub action: Action,
}

/// The XDG "shortcuts" spelling of a key combination, e.g. `CTRL+SHIFT+F8`.
/// None for keys a desktop shortcut can't use (mouse buttons).
pub fn trigger(hk: &Hotkey) -> Option<String> {
    let mut s = String::new();
    for (on, name) in [(hk.ctrl, "CTRL+"), (hk.alt, "ALT+"), (hk.shift, "SHIFT+"), (hk.meta, "LOGO+")] {
        if on {
            s.push_str(name);
        }
    }
    s.push_str(&xkb_name(&hk.key)?);
    Some(s)
}

/// The xkb keysym name for one of our key names.
pub fn xkb_name(key: &str) -> Option<String> {
    Some(
        match key {
            "Mouse4" | "Mouse5" => return None,
            "Space" => "space",
            "Enter" => "Return",
            "Backspace" => "BackSpace",
            "PageUp" => "Page_Up",
            "PageDown" => "Page_Down",
            "Minus" => "minus",
            "Equals" => "equal",
            "Comma" => "comma",
            "Period" => "period",
            "Slash" => "slash",
            "Backslash" => "backslash",
            "Semicolon" => "semicolon",
            "Quote" => "apostrophe",
            "Backtick" => "grave",
            "LeftBracket" => "bracketleft",
            "RightBracket" => "bracketright",
            "PrintScreen" => "Print",
            "ScrollLock" => "Scroll_Lock",
            k if k.len() == 1 => return Some(k.to_ascii_lowercase()),
            k if k.starts_with("Num") => return Some(format!("KP_{}", &k[3..])),
            k => k,
        }
        .to_string(),
    )
}

/// Desktops remember the key for each shortcut id and ignore later requests for another.
/// So the id includes the requested key: it stays the same between runs (keeping a key the
/// user changed in the desktop's settings) but is new when the key is changed here.
pub fn wanted(bindings: &[(Hotkey, Action)]) -> Vec<Wanted> {
    let mut out: Vec<Wanted> = Vec::new();
    for (hk, action) in bindings {
        let Some(trigger) = trigger(hk) else { continue };
        let (base, description) = match *action {
            Action::SaveClip { seconds: 0 } => ("save-clip".to_string(), "Save clip".to_string()),
            Action::SaveClip { seconds } => {
                (format!("save-clip-{seconds}"), format!("Save last {}", fmt_secs(seconds)))
            }
            Action::Screenshot => ("screenshot".into(), "Take screenshot".into()),
            Action::ToggleRecording => ("record".into(), "Start or stop recording".into()),
            Action::ToggleMic => ("mute-mic".into(), "Mute/unmute microphone".into()),
        };
        let base = format!("{base}-{}", trigger.to_ascii_lowercase().replace('+', "-"));
        let mut id = base.clone();
        let mut n = 2;
        while out.iter().any(|w| w.id == id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        out.push(Wanted { id, description, trigger: Some(trigger), action: *action });
    }
    out
}

// ---------------------------------------------------------------- desktop entry

/// Quote a path for the `Exec=` line of a desktop entry.
fn exec_quote(path: &str) -> String {
    let mut quoted = String::from("\"");
    for c in path.chars() {
        // Escaped once for the quoted argument, and once more for the string value.
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

fn system_entry_exists() -> bool {
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.split(':').any(|d| Path::new(d).join("applications").join(format!("{APP_ID}.desktop")).is_file())
}

/// The portal only accepts apps that have a desktop entry whose program exists.
/// A per-user one is enough, so no administrator rights are needed.
pub fn ensure_desktop_entry() -> Result<Option<PathBuf>> {
    let file = dirs::data_dir().context("no data directory")?.join("applications").join(format!("{APP_ID}.desktop"));
    if !file.exists() && system_entry_exists() {
        return Ok(None);
    }
    let exe = crate::util::own_exe()?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=NimbleClips\nComment=Game and desktop clipping\nExec={}\nIcon=io.github.nimblebrisk.nimbleclips\nTerminal=false\nCategories=AudioVideo;Video;Recorder;\nStartupWMClass={APP_ID}\n",
        exec_quote(&exe.to_string_lossy())
    );
    if std::fs::read_to_string(&file).is_ok_and(|old| old == entry) {
        return Ok(None);
    }
    std::fs::create_dir_all(file.parent().context("no parent")?)?;
    std::fs::write(&file, entry)?;
    Ok(Some(file))
}

// ---------------------------------------------------------------- D-Bus

/// Open a bus connection and tell the portal who we are.
fn register() -> Result<Connection> {
    // The desktop takes a moment to notice a desktop entry we only just wrote.
    let mut tries = 20;
    loop {
        // Register must be the first portal call on a connection, so retries need a new one.
        let (conn, result) = block_on(async {
            let conn = Connection::session().await?;
            let registry = proxy(&conn, PATH, "org.freedesktop.host.portal.Registry").await?;
            let result: zbus::Result<()> = registry.call("Register", &(APP_ID, Dict::new())).await;
            anyhow::Ok((conn, result))
        })?;
        let Err(e) = result else { return Ok(conn) };
        let e = e.to_string();
        if e.contains("App info not found") && tries > 0 {
            tries -= 1;
            std::thread::sleep(std::time::Duration::from_millis(500));
            continue;
        }
        // Older portals don't have this interface and don't need it.
        if !e.contains("UnknownMethod") && !e.contains("UnknownInterface") {
            eprintln!("portal app registration: {e}");
        }
        return Ok(conn);
    }
}

pub struct Portal {
    conn: Connection,
    /// Current session, and the action behind each shortcut id.
    current: Arc<Mutex<(String, HashMap<String, Action>)>>,
    counter: u32,
}

async fn proxy<'a>(conn: &Connection, path: &str, interface: &'a str) -> zbus::Result<Proxy<'a>> {
    Proxy::new(conn, DEST, path.to_string(), interface).await
}

impl Portal {
    /// Connect, identify ourselves and start listening for shortcut presses.
    pub fn connect(tx: Sender<Cmd>, suspended: Arc<AtomicBool>) -> Result<Portal> {
        let current: Arc<Mutex<(String, HashMap<String, Action>)>> = Default::default();
        let conn = register()?;

        let listen = conn.clone();
        let state = current.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            block_on(async {
                let Ok(shortcuts) = proxy(&listen, PATH, SHORTCUTS).await else { return };
                let Ok(mut presses) = shortcuts.receive_signal("Activated").await else { return };
                let _ = ready_tx.send(());
                while let Some(msg) = presses.next().await {
                    let body = msg.body();
                    let Ok((session, id, _, _)) =
                        body.deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedVariant>)>()
                    else {
                        continue;
                    };
                    if suspended.load(Ordering::Relaxed) {
                        continue;
                    }
                    let state = state.lock().unwrap();
                    if state.0 == session.as_str() {
                        if let Some(action) = state.1.get(&id) {
                            let _ = tx.send(action_cmd(*action));
                        }
                    }
                }
            })
        });
        ready_rx.recv_timeout(std::time::Duration::from_secs(10)).context("no GlobalShortcuts portal")?;
        Ok(Portal { conn, current, counter: 0 })
    }

    /// Call a portal method that answers later through a Request object.
    async fn request<B>(
        &self,
        shortcuts: &Proxy<'_>,
        method: &str,
        token: &str,
        body: &B,
    ) -> Result<HashMap<String, OwnedVariant>>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let sender = self.conn.unique_name().context("no bus name")?.trim_start_matches(':').replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{token}");
        // Subscribe before calling, so a quick answer isn't missed.
        let request = proxy(&self.conn, &path, "org.freedesktop.portal.Request").await?;
        let mut responses = request.receive_signal("Response").await?;
        let _: OwnedObjectPath = shortcuts.call(method, body).await?;
        let msg = responses.next().await.context("portal closed the request")?;
        let (code, results): (u32, HashMap<String, OwnedVariant>) = msg.body().deserialize()?;
        match code {
            0 => Ok(results),
            1 => bail!("the shortcut request was cancelled"),
            _ => bail!("the desktop could not set up shortcuts"),
        }
    }

    /// Ask for these shortcuts, replacing any earlier set. Blocks while the desktop shows
    /// its approval dialog. Returns "Save clip: F8" style lines for what was assigned.
    pub fn bind(&mut self, wanted: &[Wanted]) -> Result<Vec<String>> {
        self.counter += 1;
        let n = self.counter;
        let session = block_on(async {
            let shortcuts = proxy(&self.conn, PATH, SHORTCUTS).await?;
            let old = std::mem::take(&mut self.current.lock().unwrap().0);
            if !old.is_empty() {
                let old_session = proxy(&self.conn, &old, "org.freedesktop.portal.Session").await?;
                let _: zbus::Result<()> = old_session.call("Close", &()).await;
            }

            let create = format!("nc_create_{n}");
            let session_token = format!("nc_session_{n}");
            let options: Dict = HashMap::from([
                ("handle_token", Variant::from(create.as_str())),
                ("session_handle_token", Variant::from(session_token.as_str())),
            ]);
            let results = self.request(&shortcuts, "CreateSession", &create, &(options,)).await?;
            let session: String = results
                .get("session_handle")
                .and_then(|v| v.downcast_ref::<&str>().ok())
                .context("portal returned no session")?
                .to_string();

            let list: Vec<(&str, Dict)> = wanted
                .iter()
                .map(|w| {
                    let mut props: Dict = HashMap::from([("description", Variant::from(w.description.as_str()))]);
                    if let Some(t) = &w.trigger {
                        props.insert("preferred_trigger", Variant::from(t.as_str()));
                    }
                    (w.id.as_str(), props)
                })
                .collect();
            let bind = format!("nc_bind_{n}");
            let options: Dict = HashMap::from([("handle_token", Variant::from(bind.as_str()))]);
            let path = ObjectPath::try_from(session.as_str())?;
            let results = self.request(&shortcuts, "BindShortcuts", &bind, &(path, list, "", options)).await?;
            let assigned = results
                .get("shortcuts")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| Vec::<(String, HashMap<String, OwnedVariant>)>::try_from(v).ok())
                .unwrap_or_default();
            let lines: Vec<String> = assigned
                .iter()
                .filter_map(|(id, props)| {
                    let key = props.get("trigger_description")?.downcast_ref::<&str>().ok()?;
                    // GNOME words it as "Press F8".
                    let key = key.strip_prefix("Press ").unwrap_or(key);
                    let name = &wanted.iter().find(|w| &w.id == id)?.description;
                    (!key.is_empty()).then(|| format!("{name}: {key}"))
                })
                .collect();
            anyhow::Ok((session, lines))
        })?;
        let (session, lines) = session;
        // Some desktops accept the request but assign no key (Hyprland wants a config line).
        if lines.is_empty() {
            bail!("the desktop accepted the shortcuts but assigned no keys to them");
        }
        *self.current.lock().unwrap() = (session, wanted.iter().map(|w| (w.id.clone(), w.action)).collect());
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_follow_the_xdg_format() {
        let t = |s: &str| trigger(&Hotkey::parse(s).unwrap());
        assert_eq!(t("Ctrl+Shift+F8").unwrap(), "CTRL+SHIFT+F8");
        assert_eq!(t("Super+A").unwrap(), "LOGO+a");
        assert_eq!(t("Alt+PrintScreen").unwrap(), "ALT+Print");
        assert_eq!(t("Num5").unwrap(), "KP_5");
        assert_eq!(t("Mouse4"), None);
    }

    #[test]
    fn shortcut_ids_are_unique_and_stable() {
        let hk = |s: &str| Hotkey::parse(s).unwrap();
        let w = wanted(&[
            (hk("F8"), Action::SaveClip { seconds: 0 }),
            (hk("F8"), Action::SaveClip { seconds: 0 }),
            (hk("Shift+F8"), Action::SaveClip { seconds: 300 }),
            (hk("Mouse4"), Action::Screenshot),
        ]);
        let ids: Vec<&str> = w.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["save-clip-f8", "save-clip-f8-2", "save-clip-300-shift-f8"]);
    }

    #[test]
    fn exec_line_handles_awkward_paths() {
        assert_eq!(exec_quote("/a b/nimbleclips"), "\"/a b/nimbleclips\"");
        assert_eq!(exec_quote("/a$b%"), "\"/a\\\\$b%%\"");
    }
}
