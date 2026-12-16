//! Linux backend: gpu-screen-recorder in replay mode.
//!
//! It captures on the GPU (X11, Wayland via KMS or the desktop portal; NVIDIA, AMD, Intel),
//! keeps the replay buffer in RAM, and saves any number of seconds on request through
//! its IPC socket. Older versions without IPC are driven with signals instead.

use super::{Choice, Recorder};
use crate::config::{AudioCodec, Config, RateControl};
use crate::util::{self, Tail};
use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const BIN: &str = "gpu-screen-recorder";
const FLATPAK_ID: &str = "com.dec05eba.gpu_screen_recorder";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    Native,
    /// Installed from Flathub; run through `flatpak run`.
    Flatpak,
}

/// How gpu-screen-recorder is installed, preferring the native package.
pub fn installed() -> Option<Install> {
    if util::has_tool(BIN, "--version") {
        return Some(Install::Native);
    }
    let flatpak = util::command("flatpak")
        .args(["info", FLATPAK_ID])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    flatpak.is_ok_and(|s| s.success()).then_some(Install::Flatpak)
}

/// A command that runs gpu-screen-recorder, however it is installed.
fn command_for(install: Option<Install>) -> Command {
    if install == Some(Install::Flatpak) {
        let mut c = util::command("flatpak");
        // Without --die-with-parent the sandboxed recorder would outlive us.
        c.args(["run", "--die-with-parent", &format!("--command={BIN}"), FLATPAK_ID]);
        c
    } else {
        util::command(BIN)
    }
}

/// Keyframe interval passed to gpu-screen-recorder (`-keyint`), in seconds.
const GSR_KEYINT_SECS: u32 = 2;

pub struct Gsr {
    child: Child,
    install: Install,
    tail: Tail,
    ipc: Option<PathBuf>,
    capture: String,
    cursor: bool,
    recording: bool,
    desc: String,
}

fn output(args: &[&str]) -> String {
    command_for(installed())
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

pub fn codecs() -> Vec<Choice> {
    let info = output(&["--info"]);
    let mut in_section = false;
    let mut v = vec![Choice::new("auto", "Automatic")];
    for line in info.lines() {
        if let Some(section) = line.strip_prefix("section=") {
            in_section = section == "video_codecs";
        } else if in_section && !line.trim().is_empty() {
            let id = line.trim();
            let label = match id {
                "h264" => "H.264 (most compatible)".to_string(),
                "hevc" => "HEVC / H.265 (smaller files)".to_string(),
                "av1" => "AV1 (smallest files, newer GPUs)".to_string(),
                "h264_software" => "H.264 on the CPU (no GPU encoder needed)".to_string(),
                other => other.replace('_', " "),
            };
            v.push(Choice::new(id, label));
        }
    }
    v
}

fn is_nvidia() -> bool {
    output(&["--info"]).lines().any(|l| l == "vendor|nvidia")
}

pub fn captures() -> Vec<Choice> {
    let mut v = vec![Choice::new("", "Automatic (first monitor)")];
    for line in output(&["--list-capture-options"]).lines() {
        let (id, extra) = line.split_once('|').unwrap_or((line, ""));
        match id {
            "portal" => v.push(Choice::new("portal", "Desktop portal (pick a window or screen)")),
            "focused" => v.push(Choice::new("focused", "Focused window")),
            "screen" => v.push(Choice::new("screen", "First monitor")),
            "region" | "" => {}
            id if id.starts_with("/dev/") => {}
            id => v.push(Choice::new(id, format!("Monitor {id} ({extra})"))),
        }
    }
    v
}

/// (system audio sources, microphones). Empty id = system default.
pub fn audio_devices() -> (Vec<Choice>, Vec<Choice>) {
    let mut outs = vec![Choice::new("", "Default output")];
    let mut ins = vec![Choice::new("", "Default input")];
    for line in output(&["--list-audio-devices"]).lines() {
        let Some((id, label)) = line.split_once('|') else { continue };
        if id.starts_with("default_") {
            continue;
        }
        if id.ends_with(".monitor") {
            outs.push(Choice::new(id, label));
        } else {
            ins.push(Choice::new(id, label));
        }
    }
    (outs, ins)
}

fn default_capture() -> String {
    let monitors: Vec<String> = output(&["--list-capture-options"])
        .lines()
        .filter_map(|l| l.split_once('|').map(|(id, _)| id.to_string()))
        .filter(|id| !id.starts_with("/dev/"))
        .collect();
    match monitors.first() {
        Some(m) => m.clone(),
        None if util::is_wayland() => "portal".into(),
        None => "screen".into(),
    }
}

fn supports_ipc() -> bool {
    let help = command_for(installed()).arg("--help").stdin(Stdio::null()).output();
    help.map(|o| {
        let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
        text.contains("-ipc")
    })
    .unwrap_or(false)
}

impl Gsr {
    pub fn start(cfg: &Config, staging: &Path) -> Result<Gsr> {
        let capture = if cfg.capture_source.is_empty() { default_capture() } else { cfg.capture_source.clone() };
        let rec_dir = staging.join("rec");
        std::fs::create_dir_all(&rec_dir)?;

        let mut args: Vec<String> = Vec::new();
        let mut arg = |a: &str, b: String| {
            args.push(a.to_string());
            args.push(b);
        };
        arg("-w", capture.clone());
        arg("-c", cfg.container.ext().into());
        arg("-f", cfg.fps.to_string());
        let codec = cfg.codec.trim();
        if let Some(base) = codec.strip_suffix("_software") {
            arg("-k", base.into());
            arg("-encoder", "cpu".into());
        } else if !codec.is_empty() {
            arg("-k", codec.into());
        }
        match cfg.rate_control {
            RateControl::Quality => {
                arg("-bm", "qp".into());
                arg("-q", ["medium", "high", "very_high", "ultra"][cfg.quality.index()].into());
            }
            RateControl::Bitrate => {
                arg("-bm", "cbr".into());
                arg("-q", cfg.bitrate_kbps.to_string());
            }
        }
        // -tune is documented as NVIDIA-only (NVENC), so don't send it to other vendors.
        if is_nvidia() && !codec.ends_with("_software") {
            arg("-tune", cfg.nvenc_preset.gsr_tune().into());
        }
        arg("-keyint", GSR_KEYINT_SECS.to_string());
        arg("-fm", if cfg.constant_framerate { "cfr" } else { "vfr" }.into());
        arg("-cursor", if cfg.record_cursor { "yes" } else { "no" }.into());
        if let Some((w, h)) = cfg.resolution.limit() {
            arg("-s", format!("{w}x{h}"));
        }
        let sys = if cfg.system_audio_device.is_empty() {
            "default_output".to_string()
        } else {
            format!("device:{}", cfg.system_audio_device)
        };
        let mic =
            if cfg.mic_device.is_empty() { "default_input".to_string() } else { format!("device:{}", cfg.mic_device) };
        let sources: Vec<String> = [(cfg.record_system_audio, sys), (cfg.record_mic, mic)]
            .into_iter()
            .filter_map(|(on, s)| on.then_some(s))
            .collect();
        if cfg.separate_audio_tracks {
            for s in &sources {
                arg("-a", s.clone());
            }
        } else if !sources.is_empty() {
            arg("-a", sources.join("|"));
        }
        if !sources.is_empty() {
            arg(
                "-ac",
                match cfg.audio_codec {
                    AudioCodec::Aac => "aac",
                    AudioCodec::Opus => "opus",
                }
                .into(),
            );
            arg("-ab", cfg.audio_bitrate_kbps.to_string());
        }
        arg("-r", cfg.buffer_seconds().to_string());
        arg("-replay-storage", if cfg.buffer_in_ram { "ram" } else { "disk" }.into());
        arg("-o", staging.to_string_lossy().into_owned());
        arg("-ro", rec_dir.to_string_lossy().into_owned());
        if capture == "portal" {
            arg("-restore-portal-session", "yes".into());
        }
        // Sockets left behind by a previous run that was killed (only one NimbleClips runs at a time).
        // The Flatpak sandbox can't see the host's runtime folder, but it can see the cache folder.
        let runtime = if installed() == Some(Install::Flatpak) {
            util::cache_dir()
        } else {
            dirs::runtime_dir().unwrap_or_else(std::env::temp_dir)
        };
        for e in std::fs::read_dir(&runtime).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with("nimbleclips-gsr-") {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let ipc = supports_ipc().then(|| runtime.join(format!("nimbleclips-gsr-{}.sock", std::process::id())));
        if let Some(p) = &ipc {
            let _ = std::fs::remove_file(p);
            arg("-ipc", p.to_string_lossy().into_owned());
        }

        let install = installed();
        let mut cmd = command_for(install);
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        util::die_with_parent(&mut cmd);
        let mut child = cmd.spawn().context("could not start gpu-screen-recorder")?;
        let tail: Tail = Default::default();
        util::keep_tail(child.stdout.take().unwrap(), tail.clone());
        util::keep_tail(child.stderr.take().unwrap(), tail.clone());

        // Catch immediate failures (bad codec, no permission) so they show up as an error.
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                bail!("gpu-screen-recorder exited ({status}):\n{}", util::tail_string(&tail, 8));
            }
            if ipc.as_ref().is_some_and(|p| p.exists()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let desc = format!(
            "gpu-screen-recorder · {} · {} · {} fps · {} s buffer",
            capture,
            if codec.is_empty() { "auto" } else { codec },
            cfg.fps,
            cfg.buffer_seconds()
        );
        Ok(Gsr {
            child,
            install: install.unwrap_or(Install::Native),
            tail,
            ipc,
            capture,
            cursor: cfg.record_cursor,
            recording: false,
            desc,
        })
    }

    fn request(&self, name: &str, data: serde_json::Value) -> Result<serde_json::Value> {
        let path = self.ipc.as_ref().context("no ipc")?;
        let mut s = UnixStream::connect(path).context(
            "gpu-screen-recorder is not ready yet (if it is waiting for the screen-share dialog, pick a screen)",
        )?;
        s.set_read_timeout(Some(Duration::from_secs(120)))?;
        let req = serde_json::json!({ "id": 1, "name": name, "data": data });
        s.write_all(format!("{req}\n").as_bytes())?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        let reply: serde_json::Value =
            serde_json::from_str(line.trim()).context("bad reply from gpu-screen-recorder")?;
        if reply["result"] != "ok" {
            bail!("{}", reply["data"].as_str().unwrap_or("gpu-screen-recorder reported an error"));
        }
        Ok(reply["data"].clone())
    }

    fn signal(&self, sig: i32) {
        unsafe {
            libc::kill(self.child.id() as i32, sig);
        }
    }
}

/// Wait for a file that appears in `dir` after `since` and has stopped growing.
fn wait_new_file(dir: &Path, since: SystemTime, timeout: Duration) -> Result<PathBuf> {
    let deadline = Instant::now() + timeout;
    let mut last: Option<(PathBuf, u64)> = None;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        let newest = std::fs::read_dir(dir)?
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                (m.is_file() && m.modified().ok()? >= since).then(|| (e.path(), m.len()))
            })
            .max_by_key(|(p, _)| p.clone());
        if let Some((p, size)) = newest {
            if size > 0 && last.as_ref() == Some(&(p.clone(), size)) {
                return Ok(p);
            }
            last = Some((p, size));
        }
    }
    bail!("timed out waiting for gpu-screen-recorder to write the file")
}

impl Recorder for Gsr {
    fn describe(&self) -> String {
        self.desc.clone()
    }

    fn save_clip(&mut self, seconds: u32, staging: &Path) -> Result<PathBuf> {
        // Clips can only start on a keyframe, so the start is rounded back by up to one
        // keyframe interval. Ask for that much extra so the clip is never shorter than requested.
        let seconds = seconds + GSR_KEYINT_SECS;
        if self.ipc.is_some() {
            let data = self.request("save-replay", serde_json::json!({ "seconds": seconds }))?;
            return Ok(PathBuf::from(data.as_str().context("no file path in reply")?));
        }
        // Old version: save the whole buffer with SIGUSR1, then cut it down.
        let since = SystemTime::now();
        self.signal(libc::SIGUSR1);
        let full = wait_new_file(staging, since, Duration::from_secs(60))?;
        let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_string();
        let out = staging.join(format!("clip-{}.{ext}", util::timestamp()));
        let r = util::ffmpeg(&[
            "-sseof",
            &format!("-{seconds}"),
            "-i",
            &full.to_string_lossy(),
            "-map",
            "0",
            "-c",
            "copy",
            &out.to_string_lossy(),
        ]);
        match r {
            Ok(()) => {
                let _ = std::fs::remove_file(&full);
                Ok(out)
            }
            Err(_) => Ok(full), // keep the full replay rather than lose it
        }
    }

    fn screenshot(&mut self, staging: &Path) -> Result<PathBuf> {
        let out = staging.join(format!("shot-{}.png", util::timestamp()));
        if self.capture != "portal" {
            // A direct capture: lossless and instant.
            let status = command_for(Some(self.install))
                .args(["-w", &self.capture, "-cursor", if self.cursor { "yes" } else { "no" }, "-o"])
                .arg(&out)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if status.is_ok_and(|s| s.success()) && out.exists() {
                return Ok(out);
            }
        }
        // Portal capture (or direct failed): grab the newest frame of the replay buffer.
        let clip = self.save_clip(3, staging)?;
        let r = util::last_frame(&clip, &out);
        let _ = std::fs::remove_file(&clip);
        r.map(|_| out)
    }

    fn start_recording(&mut self, _staging: &Path) -> Result<()> {
        if self.ipc.is_some() {
            self.request("start-replay-recording", serde_json::Value::Null)?;
        } else {
            self.signal(libc::SIGRTMIN());
        }
        self.recording = true;
        Ok(())
    }

    fn stop_recording(&mut self, staging: &Path) -> Result<PathBuf> {
        self.recording = false;
        if self.ipc.is_some() {
            let data = self.request("stop-replay-recording", serde_json::Value::Null)?;
            return Ok(PathBuf::from(data.as_str().context("no file path in reply")?));
        }
        // The file was being written until now, so its mtime is recent; wait for it to settle.
        let since = SystemTime::now() - Duration::from_secs(2);
        self.signal(libc::SIGRTMIN());
        wait_new_file(&staging.join("rec"), since, Duration::from_secs(60))
    }

    fn health(&mut self) -> Result<()> {
        if let Some(status) = self.child.try_wait()? {
            bail!("gpu-screen-recorder stopped ({status}):\n{}", util::tail_string(&self.tail, 8));
        }
        Ok(())
    }

    fn log_tail(&self) -> String {
        util::tail_string(&self.tail, 60)
    }

    fn shutdown(&mut self) {
        // Signals sent to `flatpak run` don't reach the sandboxed recorder, so ask it over IPC.
        if self.install == Install::Flatpak {
            let _ = self.request("stop", serde_json::Value::Null);
        } else {
            self.signal(libc::SIGINT);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        util::kill_child(&mut self.child);
        if let Some(p) = &self.ipc {
            let _ = std::fs::remove_file(p);
        }
    }
}
