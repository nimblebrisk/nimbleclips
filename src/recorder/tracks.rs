//! Which sounds go on which audio track, shared by both capture backends.

use crate::config::Config;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Everything played through the chosen output device.
    System,
    /// Everything played except these apps, which have tracks of their own.
    SystemExcept(Vec<String>),
    Mic,
    App(String),
}

/// The apps the user wants on their own tracks, without blanks or repeats.
pub fn selected_apps(cfg: &Config) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in &cfg.app_audio_tracks {
        let name = name.trim();
        // '|' separates sources in gpu-screen-recorder's syntax.
        if !name.is_empty() && !name.contains('|') && !out.iter().any(|a| a.eq_ignore_ascii_case(name)) {
            out.push(name.to_string());
        }
    }
    out
}

/// One entry per track, in file order; each track mixes its sources.
/// System audio (and mic) come first, because many players only play the first track.
pub fn plan(cfg: &Config) -> Vec<Vec<Source>> {
    let apps = selected_apps(cfg);
    let system = cfg.record_system_audio.then(|| match apps.is_empty() {
        true => Source::System,
        false => Source::SystemExcept(apps.clone()),
    });
    let mic = cfg.record_mic.then_some(Source::Mic);
    let mut tracks: Vec<Vec<Source>> = if cfg.separate_audio_tracks {
        [system, mic].into_iter().flatten().map(|s| vec![s]).collect()
    } else {
        let mixed: Vec<Source> = [system, mic].into_iter().flatten().collect();
        if mixed.is_empty() { Vec::new() } else { vec![mixed] }
    };
    tracks.extend(apps.into_iter().map(|a| vec![Source::App(a)]));
    tracks
}

/// What to call each track of `plan`, in the same order.
pub fn names(cfg: &Config) -> Vec<String> {
    plan(cfg)
        .iter()
        .map(|track| {
            track
                .iter()
                .map(|s| match s {
                    Source::System | Source::SystemExcept(_) => "System audio".to_string(),
                    Source::Mic => "Microphone".to_string(),
                    Source::App(name) => name.clone(),
                })
                .collect::<Vec<_>>()
                .join(" + ")
        })
        .collect()
}

/// The index of the track that carries the microphone, if the mic is on.
pub fn mic_track_index(cfg: &Config) -> Option<usize> {
    plan(cfg).iter().position(|track| track.iter().any(|s| matches!(s, Source::Mic)))
}

/// The `-a` argument of gpu-screen-recorder for each track.
#[cfg_attr(windows, allow(dead_code))]
pub fn gsr_args(cfg: &Config) -> Vec<String> {
    let device = |name: &str, default: &str| {
        if name.is_empty() { default.to_string() } else { format!("device:{name}") }
    };
    plan(cfg)
        .iter()
        .map(|track| {
            track
                .iter()
                .map(|s| match s {
                    Source::System => device(&cfg.system_audio_device, "default_output"),
                    Source::Mic => device(&cfg.mic_device, "default_input"),
                    Source::App(name) => format!("app:{name}"),
                    Source::SystemExcept(apps) => {
                        apps.iter().map(|a| format!("app-inverse:{a}")).collect::<Vec<_>>().join("|")
                    }
                })
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(sys: bool, mic: bool, separate: bool, apps: &[&str]) -> Config {
        Config {
            record_system_audio: sys,
            record_mic: mic,
            separate_audio_tracks: separate,
            app_audio_tracks: apps.iter().map(|a| a.to_string()).collect(),
            ..Config::default()
        }
    }

    #[test]
    fn without_apps_nothing_changes() {
        assert_eq!(gsr_args(&cfg(true, true, false, &[])), ["default_output|default_input"]);
        assert_eq!(gsr_args(&cfg(true, true, true, &[])), ["default_output", "default_input"]);
        assert!(gsr_args(&cfg(false, false, true, &[])).is_empty());
    }

    #[test]
    fn selected_apps_get_tracks_and_leave_the_system_track() {
        assert_eq!(
            gsr_args(&cfg(true, true, true, &["Discord", " discord ", "", "Spotify"])),
            ["app-inverse:Discord|app-inverse:Spotify", "default_input", "app:Discord", "app:Spotify"]
        );
        assert_eq!(
            gsr_args(&cfg(true, true, false, &["Discord"])),
            ["app-inverse:Discord|default_input", "app:Discord"]
        );
        // System audio off: only the ticked apps (and the mic, if on).
        assert_eq!(gsr_args(&cfg(false, false, false, &["Discord", "Spotify"])), ["app:Discord", "app:Spotify"]);
        assert_eq!(gsr_args(&cfg(false, true, true, &["Discord"])), ["default_input", "app:Discord"]);
    }
}
