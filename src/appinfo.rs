//! Best-effort name of the focused application, used to tag clips by game.

/// Name of the focused app, or "Desktop" when it can't be determined.
pub fn focused_app() -> String {
    detect()
        .map(|n| prettify(&n))
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("nimbleclips"))
        .unwrap_or_else(|| "Desktop".into())
}

fn prettify(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for suffix in [".exe", "-Win64-Shipping", "-Win32-Shipping", "_x64", "_x86", "-x64", ".x86_64", "_dx12", "_dx11"] {
        if s.to_ascii_lowercase().ends_with(&suffix.to_ascii_lowercase()) {
            s.truncate(s.len() - suffix.len());
        }
    }
    // Reverse-DNS app ids: org.kde.dolphin -> dolphin
    if s.matches('.').count() >= 2 && !s.contains(' ') {
        s = s.rsplit('.').next().unwrap_or(&s).to_string();
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => s,
    }
}

#[cfg_attr(windows, allow(dead_code))]
/// Steam/Proton games report class "steam_app_<id>", where the title is more useful.
fn pick(class: &str, title: &str) -> Option<String> {
    let class = class.trim();
    let title = title.trim();
    if class.is_empty() || class.starts_with("steam_app_") || class.eq_ignore_ascii_case("gamescope") {
        (!title.is_empty()).then(|| title.to_string()).or_else(|| (!class.is_empty()).then(|| class.to_string()))
    } else {
        Some(class.to_string())
    }
}

/// File name of the program a window belongs to, e.g. "cs2.exe".
#[cfg(windows)]
pub fn exe_of(hwnd: windows_sys::Win32::Foundation::HWND) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(std::path::Path::new(&path).file_name()?.to_string_lossy().into_owned())
    }
}

#[cfg(windows)]
fn detect() -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let exe = exe_of(hwnd)?;
    let stem = std::path::Path::new(&exe).file_stem()?.to_string_lossy().into_owned();
    (!stem.eq_ignore_ascii_case("explorer")).then_some(stem)
}

#[cfg(not(windows))]
fn detect() -> Option<String> {
    use crate::util::command;
    let json = |prog: &str, args: &[&str]| -> Option<serde_json::Value> {
        let out = command(prog).args(args).output().ok()?;
        out.status.success().then(|| serde_json::from_slice(&out.stdout).ok()).flatten()
    };
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();

    if std::env::var_os("NIRI_SOCKET").is_some() {
        let v = json("niri", &["msg", "--json", "focused-window"])?;
        return pick(&s(&v, "app_id"), &s(&v, "title"));
    }
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        let v = json("hyprctl", &["activewindow", "-j"])?;
        return pick(&s(&v, "class"), &s(&v, "title"));
    }
    if std::env::var_os("SWAYSOCK").is_some() {
        let tree = json("swaymsg", &["-t", "get_tree"])?;
        fn find(n: &serde_json::Value) -> Option<&serde_json::Value> {
            if n.get("focused").and_then(|f| f.as_bool()) == Some(true) {
                return Some(n);
            }
            for key in ["nodes", "floating_nodes"] {
                for c in n.get(key).and_then(|a| a.as_array()).into_iter().flatten() {
                    if let Some(f) = find(c) {
                        return Some(f);
                    }
                }
            }
            None
        }
        let n = find(&tree)?;
        let class = n.get("app_id").and_then(|x| x.as_str()).map(str::to_string).unwrap_or_else(|| {
            n.pointer("/window_properties/class").and_then(|x| x.as_str()).unwrap_or("").to_string()
        });
        return pick(&class, &s(n, "name"));
    }
    if std::env::var_os("DISPLAY").is_some() && !crate::util::is_wayland() {
        let root = command("xprop").args(["-root", "_NET_ACTIVE_WINDOW"]).output().ok()?;
        let root = String::from_utf8_lossy(&root.stdout);
        let id = root.split_whitespace().last()?.trim_end_matches(',').to_string();
        let out = command("xprop").args(["-id", &id, "WM_CLASS", "_NET_WM_NAME"]).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut class = String::new();
        let mut title = String::new();
        for line in text.lines() {
            let quoted: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
            if line.starts_with("WM_CLASS") {
                class = quoted.last().unwrap_or(&"").to_string();
            } else if line.starts_with("_NET_WM_NAME") {
                title = quoted.first().unwrap_or(&"").to_string();
            }
        }
        return pick(&class, &title);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(prettify("FortniteClient-Win64-Shipping"), "FortniteClient");
        assert_eq!(prettify("cs2.exe"), "Cs2");
        assert_eq!(prettify("org.kde.dolphin"), "Dolphin");
        assert_eq!(pick("steam_app_1172470", "Apex Legends").unwrap(), "Apex Legends");
        assert_eq!(pick("firefox", "Some page").unwrap(), "firefox");
    }
}
