//! Telling the user a newer version exists. It never downloads or installs anything: the
//! banner links to the release page. Stable and pre-release versions are told apart by
//! the version number (`0.6.0` against `0.6.0-beta.1`), not by GitHub's pre-release flag.

use crate::engine::Shared;
use anyhow::{Context, Result};
use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const API: &str = "https://api.github.com/repos/nimblebrisk/nimbleclips/releases?per_page=15";
/// Only pages of our own releases are ever opened.
const PAGE_PREFIX: &str = "https://github.com/nimblebrisk/nimbleclips/";
const EVERY: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    /// Without the leading "v".
    pub version: String,
    pub url: String,
    pub prerelease: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available(Update),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    Number(u64),
    Text(String),
}

/// A version as semver orders it: a pre-release is older than its release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<Part>,
}

impl Version {
    pub fn parse(tag: &str) -> Option<Version> {
        let tag = tag.trim().trim_start_matches('v');
        let tag = tag.split('+').next()?;
        let (core, pre) = match tag.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (tag, None),
        };
        let mut nums = core.split('.').map(|n| n.parse::<u64>());
        let version = Version {
            core: [nums.next()?.ok()?, nums.next()?.ok()?, nums.next()?.ok()?],
            pre: pre
                .map(|p| {
                    p.split('.').map(|s| s.parse().map_or_else(|_| Part::Text(s.to_string()), Part::Number)).collect()
                })
                .unwrap_or_default(),
        };
        nums.next().is_none().then_some(version)
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self
                .pre
                .iter()
                .zip(&other.pre)
                .map(|(a, b)| match (a, b) {
                    (Part::Number(a), Part::Number(b)) => a.cmp(b),
                    (Part::Number(_), Part::Text(_)) => Ordering::Less,
                    (Part::Text(_), Part::Number(_)) => Ordering::Greater,
                    (Part::Text(a), Part::Text(b)) => a.cmp(b),
                })
                .find(|o| o.is_ne())
                .unwrap_or(self.pre.len().cmp(&other.pre.len())),
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The newest published release that is newer than `current`.
pub fn pick(releases: &str, current: &str, include_prereleases: bool) -> Result<Option<Update>> {
    let current = Version::parse(current).context("this program's version isn't a version number")?;
    let list: Vec<serde_json::Value> = serde_json::from_str(releases).context("unexpected reply from GitHub")?;
    let mut best: Option<(Version, Update)> = None;
    for r in &list {
        if r.get("draft").and_then(|d| d.as_bool()) == Some(true) {
            continue;
        }
        let Some(tag) = r.get("tag_name").and_then(|t| t.as_str()) else { continue };
        let Some(version) = Version::parse(tag) else { continue };
        if version.is_prerelease() && !include_prereleases {
            continue;
        }
        let url = r.get("html_url").and_then(|u| u.as_str()).unwrap_or("");
        if version <= current || !url.starts_with(PAGE_PREFIX) || best.as_ref().is_some_and(|(b, _)| *b >= version) {
            continue;
        }
        let update = Update {
            version: tag.trim_start_matches('v').to_string(),
            url: url.to_string(),
            prerelease: version.is_prerelease(),
        };
        best = Some((version, update));
    }
    Ok(best.map(|(_, u)| u))
}

#[allow(deprecated)] // the "no post-quantum" note: irrelevant for reading a public release list
fn fetch() -> Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .build(),
        )
        // Only the program name and version: nothing about the person or their setup.
        .user_agent(format!("NimbleClips/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut reply =
        agent.get(API).header("Accept", "application/vnd.github+json").call().context("could not reach GitHub")?;
    reply.body_mut().read_to_string().context("could not read GitHub's reply")
}

pub fn check_now(include_prereleases: bool) -> Result<Option<Update>> {
    pick(&fetch()?, env!("CARGO_PKG_VERSION"), include_prereleases)
}

// ---------------------------------------------------------------- what was already told

/// Kept apart from the settings so it never shows up as an unsaved change.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Seen {
    pub last_check: u64,
    /// The version whose banner was dismissed.
    pub dismissed: String,
    /// The version we already sent a notification about.
    pub notified: String,
}

fn seen_path() -> PathBuf {
    crate::config::Config::path().with_file_name("update-state.json")
}

pub fn load_seen() -> Seen {
    std::fs::read_to_string(seen_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_seen(seen: &Seen) {
    if let Ok(json) = serde_json::to_string(seen) {
        let _ = std::fs::write(seen_path(), json);
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Look for an update in the background; the answer lands in `shared.update`.
pub fn check_in_background(shared: &Arc<Shared>) {
    {
        let mut state = shared.update.lock().unwrap();
        if *state == State::Checking {
            return;
        }
        *state = State::Checking;
    }
    shared.repaint();
    let shared = shared.clone();
    std::thread::spawn(move || {
        let cfg = shared.config();
        let result = check_now(cfg.update_prereleases);
        let mut seen = load_seen();
        seen.last_check = now();
        let state = match result {
            Ok(Some(update)) => {
                if cfg.notifications && seen.notified != update.version {
                    crate::util::notify("NimbleClips update", &format!("Version {} is available.", update.version));
                    seen.notified = update.version.clone();
                }
                State::Available(update)
            }
            Ok(None) => State::UpToDate,
            Err(e) => State::Failed(format!("{e:#}")),
        };
        save_seen(&seen);
        *shared.update.lock().unwrap() = state;
        shared.repaint();
    });
}

/// Checks at start and then daily, if the user allows it.
pub fn start(shared: Arc<Shared>) {
    std::thread::spawn(move || {
        loop {
            // Wait until the program is up, and again if it was switched on later.
            std::thread::sleep(Duration::from_secs(8));
            if shared.quit.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            if shared.config().check_updates && now().saturating_sub(load_seen().last_check) >= EVERY.as_secs() {
                check_in_background(&shared);
            }
            std::thread::sleep(Duration::from_secs(3600));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn ordering_follows_semver() {
        assert!(v("0.6.0") > v("0.5.0"));
        assert!(v("v0.10.0") > v("0.9.9"));
        assert!(v("0.6.0") > v("0.6.0-beta.2"));
        assert!(v("0.6.0-beta.2") > v("0.6.0-beta.1"));
        assert!(v("0.6.0-beta.10") > v("0.6.0-beta.2"));
        assert!(v("0.6.0-rc.1") > v("0.6.0-beta.9"));
        assert!(v("0.6.0-beta.1") > v("0.5.0"));
        assert!(Version::parse("nightly").is_none() && Version::parse("1.2").is_none());
    }

    const SAMPLE: &str = r#"[
        {"tag_name":"v0.7.0-beta.1","draft":false,"prerelease":true,"html_url":"https://github.com/nimblebrisk/nimbleclips/releases/tag/v0.7.0-beta.1"},
        {"tag_name":"v0.6.0","draft":false,"prerelease":true,"html_url":"https://github.com/nimblebrisk/nimbleclips/releases/tag/v0.6.0"},
        {"tag_name":"v0.9.0","draft":true,"prerelease":false,"html_url":"https://github.com/nimblebrisk/nimbleclips/releases/tag/v0.9.0"},
        {"tag_name":"v0.5.0","draft":false,"prerelease":true,"html_url":"https://github.com/nimblebrisk/nimbleclips/releases/tag/v0.5.0"}
    ]"#;

    #[test]
    fn picks_by_version_not_by_github_flag() {
        // Every release is flagged as a pre-release on GitHub, yet 0.6.0 counts as stable.
        let stable = pick(SAMPLE, "0.5.0", false).unwrap().unwrap();
        assert_eq!((stable.version.as_str(), stable.prerelease), ("0.6.0", false));
        let beta = pick(SAMPLE, "0.5.0", true).unwrap().unwrap();
        assert_eq!((beta.version.as_str(), beta.prerelease), ("0.7.0-beta.1", true));
        // Drafts are never offered, and nothing newer means no update.
        assert!(pick(SAMPLE, "0.6.0", false).unwrap().is_none());
        assert!(pick(SAMPLE, "0.7.0-beta.1", true).unwrap().is_none());
    }

    #[test]
    fn ignores_pages_that_are_not_ours() {
        let evil = r#"[{"tag_name":"v9.0.0","draft":false,"html_url":"https://example.com/get-it"}]"#;
        assert!(pick(evil, "0.5.0", true).unwrap().is_none());
        assert!(pick("not json", "0.5.0", true).is_err());
    }
}
