//! "Is everything installed?" checks, with the command that fixes each problem.
//! Shown in Settings and printed by `nimbleclips doctor`.

use crate::util;
use std::process::Stdio;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// Works, but something is limited.
    Warn,
    /// Recording or a main feature won't work.
    Missing,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
    /// A command or instruction that solves the problem.
    pub fix: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distro {
    Arch,
    Debian,
    Fedora,
    Suse,
    Other,
}

/// Classify the contents of /etc/os-release.
pub fn distro_from(os_release: &str) -> Distro {
    let ids: Vec<&str> = os_release
        .lines()
        .filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE=")))
        .flat_map(|v| v.trim_matches(['"', '\'']).split_whitespace())
        .collect();
    let has = |names: &[&str]| ids.iter().any(|id| names.contains(id));
    if has(&["arch"]) {
        Distro::Arch
    } else if has(&["debian", "ubuntu"]) {
        Distro::Debian
    } else if has(&["fedora", "rhel"]) {
        Distro::Fedora
    } else if has(&["suse", "opensuse"]) {
        Distro::Suse
    } else {
        Distro::Other
    }
}

fn distro() -> Distro {
    distro_from(&std::fs::read_to_string("/etc/os-release").unwrap_or_default())
}

pub fn ffmpeg_fix() -> String {
    if cfg!(windows) {
        return "Run the NimbleClips setup file again (it includes ffmpeg), or put ffmpeg.exe next to nimbleclips.exe.".into();
    }
    match distro() {
        Distro::Arch => "sudo pacman -S ffmpeg",
        Distro::Debian => "sudo apt install ffmpeg",
        Distro::Fedora => "Enable RPM Fusion, then: sudo dnf swap ffmpeg-free ffmpeg --allowerasing",
        Distro::Suse => "sudo zypper install ffmpeg",
        Distro::Other => "Install ffmpeg with your package manager.",
    }
    .into()
}

pub fn recorder_fix() -> String {
    match distro() {
        Distro::Arch => "sudo pacman -S gpu-screen-recorder",
        _ => "flatpak install flathub com.dec05eba.gpu_screen_recorder",
    }
    .into()
}

fn ffmpeg_has_x264() -> bool {
    util::command("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("libx264"))
}

fn check(name: &'static str, level: Level, detail: impl Into<String>, fix: Option<String>) -> Check {
    Check { name, level, detail: detail.into(), fix }
}

/// Runs external programs, so call it off the UI thread.
pub fn run() -> Vec<Check> {
    let mut v = Vec::new();
    #[cfg(target_os = "linux")]
    {
        use crate::recorder::gsr::{self, Install};
        v.push(match gsr::installed() {
            Some(Install::Native) => check("Screen recorder", Level::Ok, "gpu-screen-recorder", None),
            Some(Install::Flatpak) => check("Screen recorder", Level::Ok, "gpu-screen-recorder (Flatpak)", None),
            None if util::is_wayland() => check(
                "Screen recorder",
                Level::Missing,
                "gpu-screen-recorder is needed to record on Wayland.",
                Some(recorder_fix()),
            ),
            None => check(
                "Screen recorder",
                Level::Warn,
                "Using ffmpeg. gpu-screen-recorder records on the GPU and is much lighter.",
                Some(recorder_fix()),
            ),
        });
    }
    if !util::has_tool("ffmpeg", "-version") {
        v.push(check("ffmpeg", Level::Missing, "Needed for thumbnails, trimming and compressing.", Some(ffmpeg_fix())));
    } else if !ffmpeg_has_x264() {
        v.push(check(
            "ffmpeg",
            Level::Warn,
            "This ffmpeg has no libx264, so compressing and frame-accurate trimming won't work.",
            Some(ffmpeg_fix()),
        ));
    } else {
        v.push(check("ffmpeg", Level::Ok, "installed", None));
    }
    #[cfg(target_os = "linux")]
    v.push(if crate::hotkey::can_read_input_devices() {
        check("Global hotkeys", Level::Ok, "reading keyboards directly", None)
    } else if !util::is_wayland() {
        check("Global hotkeys", Level::Ok, "X11 hotkeys", None)
    } else {
        check(
            "Global hotkeys",
            Level::Warn,
            "Wayland needs one of these: keyboard access, or keys bound in your desktop to `nimbleclips save`.",
            Some("sudo usermod -aG input $USER   (then log out and back in)".into()),
        )
    });
    v
}

/// Terminal report for `nimbleclips doctor`. Returns false if something essential is missing.
pub fn print_report() -> bool {
    let checks = run();
    for c in &checks {
        let mark = match c.level {
            Level::Ok => "ok     ",
            Level::Warn => "warning",
            Level::Missing => "MISSING",
        };
        println!("[{mark}] {}: {}", c.name, c.detail);
        if let Some(fix) = &c.fix {
            println!("          fix: {fix}");
        }
    }
    checks.iter().all(|c| c.level != Level::Missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_distro_families() {
        assert_eq!(distro_from("ID=cachyos\nID_LIKE=arch"), Distro::Arch);
        assert_eq!(distro_from("ID=linuxmint\nID_LIKE=\"ubuntu debian\""), Distro::Debian);
        assert_eq!(distro_from("ID=bazzite\nID_LIKE=\"fedora\""), Distro::Fedora);
        assert_eq!(distro_from("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\""), Distro::Suse);
        assert_eq!(distro_from("ID=nixos"), Distro::Other);
    }
}
