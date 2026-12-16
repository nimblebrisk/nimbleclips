//! Portable backend: one long-running ffmpeg writes 2-second MPEG-TS segments to a
//! scratch folder, and a pruner thread deletes the ones that fall out of the buffer.
//! Saving a clip concatenates the newest segments (MPEG-TS joins byte-for-byte) and
//! remuxes them into MP4/MKV without re-encoding, so it takes about a second.
//!
//! Windows: Desktop Duplication (ddagrab) or GDI capture; system audio and microphone
//! are captured with WASAPI by us and piped to ffmpeg's stdin.
//! Linux X11: x11grab plus PulseAudio/PipeWire sources.

use super::{Choice, Recorder, tracks};
use crate::config::WindowsCapture;
use crate::config::{AudioCodec, Config, Container, RateControl};
use crate::util::{self, Tail};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const SEG: u32 = 2;

fn candidates() -> Vec<&'static str> {
    let mut v = vec!["h264_nvenc", "hevc_nvenc", "av1_nvenc"];
    if cfg!(windows) {
        v.extend(["h264_amf", "hevc_amf", "av1_amf", "h264_qsv", "hevc_qsv", "av1_qsv"]);
    } else {
        v.extend(["h264_vaapi", "hevc_vaapi", "av1_vaapi"]);
    }
    v.extend(["libx264", "libx265", "libsvtav1"]);
    v
}

const VAAPI_DEVICE: &str = "/dev/dri/renderD128";

pub fn encoder_label(id: &str) -> String {
    let (codec, vendor) = id.split_once('_').unwrap_or((id, ""));
    let codec = match codec {
        "h264" | "libx264" => "H.264",
        "hevc" | "libx265" => "HEVC / H.265",
        "av1" | "libsvtav1" => "AV1",
        other => other,
    };
    let vendor = match (id, vendor) {
        ("auto", _) => return "Automatic (best GPU encoder)".into(),
        (_, "nvenc") => "NVIDIA",
        (_, "amf") => "AMD",
        (_, "qsv") => "Intel",
        (_, "vaapi") => "VA-API GPU",
        _ => "CPU",
    };
    format!("{codec} ({vendor})")
}

/// Encoders that actually work on this machine (listed by ffmpeg *and* pass a test encode).
/// Cached for the life of the process; the first call takes a second or two.
pub fn encoders() -> &'static [String] {
    static CACHE: OnceLock<Vec<String>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let listed = util::command("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .stdin(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let present: Vec<&str> =
            candidates().into_iter().filter(|c| listed.split_whitespace().any(|w| w == *c)).collect();
        let handles: Vec<_> = present
            .into_iter()
            .map(|enc| std::thread::spawn(move || test_encoder(enc).then(|| enc.to_string())))
            .collect();
        let mut ok = vec!["auto".to_string()];
        ok.extend(handles.into_iter().filter_map(|h| h.join().ok().flatten()));
        ok
    })
}

fn test_encoder(enc: &str) -> bool {
    let mut c = util::command("ffmpeg");
    c.args(["-hide_banner", "-loglevel", "error"]);
    let vaapi = enc.ends_with("_vaapi");
    if vaapi {
        c.args(["-vaapi_device", VAAPI_DEVICE]);
    }
    c.args(["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30", "-frames:v", "5", "-vf"]);
    c.arg(if vaapi {
        "format=nv12,hwupload"
    } else if enc.starts_with("lib") {
        "format=yuv420p"
    } else {
        "format=nv12"
    });
    c.args(["-c:v", enc, "-f", "null", "-"]);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.status().is_ok_and(|s| s.success())
}

fn resolve_encoder(codec: &str) -> Result<String> {
    let available = encoders();
    if codec != "auto" && !codec.is_empty() {
        if available.iter().any(|e| e == codec) {
            return Ok(codec.to_string());
        }
        bail!("encoder {codec} is not available on this machine");
    }
    // Prefer GPU H.264: fast and plays everywhere.
    for pick in ["h264_nvenc", "h264_amf", "h264_qsv", "h264_vaapi", "libx264"] {
        if available.iter().any(|e| e == pick) {
            return Ok(pick.to_string());
        }
    }
    bail!("no usable video encoder found in ffmpeg")
}

/// Encoder setups to try in turn until one starts, as (encoder, copy frames to memory).
/// `gpu_frames`: the screen capture hands over frames that are still on the GPU.
fn attempts(enc: &str, auto: bool, gpu_frames: bool, has_x264: bool) -> Vec<(String, bool)> {
    let mut list = vec![(enc.to_string(), false)];
    // Some AMD and Intel encoders pass the startup test but reject captured GPU frames.
    if gpu_frames && (enc.ends_with("_amf") || enc.ends_with("_qsv")) {
        list.push((enc.to_string(), true));
    }
    // Better to record on the CPU than not at all, unless the user picked the codec.
    if auto && has_x264 && enc != "libx264" {
        list.push(("libx264".to_string(), false));
    }
    list
}

fn encoder_args(enc: &str, cfg: &Config) -> Vec<String> {
    let q = cfg.quality.index();
    let k = cfg.bitrate_kbps;
    let mut a: Vec<String> = vec!["-c:v".into(), enc.into()];
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    let quality = cfg.rate_control == RateControl::Quality;
    let family = enc.rsplit('_').next().unwrap_or(enc);
    match family {
        "nvenc" => {
            a.extend(
                [
                    "-preset",
                    cfg.nvenc_preset.ffmpeg(),
                    "-tune",
                    "hq",
                    "-forced-idr",
                    "1",
                    "-spatial-aq",
                    if cfg.nvenc_spatial_aq { "1" } else { "0" },
                    "-multipass",
                    cfg.nvenc_multipass.ffmpeg(),
                ]
                .map(String::from),
            );
            if quality {
                a.extend(["-rc", "vbr", "-cq", ["30", "25", "21", "18"][q], "-b:v", "0"].map(String::from));
            } else {
                a.extend(["-rc", "cbr"].map(String::from));
            }
        }
        "amf" => {
            if quality {
                let v = ["28", "24", "21", "18"][q];
                push(&["-rc", "cqp", "-qp_i", v, "-qp_p", v]);
            } else {
                push(&["-rc", "cbr"]);
            }
        }
        "qsv" => {
            push(&["-preset", "veryfast"]);
            if quality {
                push(&["-global_quality", ["28", "24", "21", "18"][q]]);
            }
        }
        "vaapi" => {
            if quality {
                push(&["-rc_mode", "CQP", "-qp", ["28", "24", "21", "18"][q]]);
            } else {
                push(&["-rc_mode", "CBR"]);
            }
        }
        _ => match enc {
            "libx264" => {
                push(&["-preset", "veryfast"]);
                if quality {
                    push(&["-crf", ["26", "23", "20", "17"][q]]);
                }
            }
            "libx265" => {
                push(&["-preset", "superfast"]);
                if quality {
                    push(&["-crf", ["30", "27", "24", "21"][q]]);
                }
            }
            "libsvtav1" => {
                push(&["-preset", "10"]);
                if quality {
                    push(&["-crf", ["40", "35", "30", "26"][q]]);
                }
            }
            _ => {}
        },
    }
    if !quality {
        let (b, buf) = (format!("{k}k"), format!("{}k", k * 2));
        a.extend(["-b:v".into(), b.clone(), "-maxrate".into(), b, "-bufsize".into(), buf]);
    }
    // A keyframe at every segment boundary, so every segment can start a clip.
    a.extend([
        "-g".into(),
        (cfg.fps * SEG).to_string(),
        "-force_key_frames".into(),
        format!("expr:gte(t,n_forced*{SEG})"),
    ]);
    a
}

fn audio_args(cfg: &Config) -> Vec<String> {
    let codec = match cfg.audio_codec {
        AudioCodec::Aac => "aac",
        AudioCodec::Opus => "libopus",
    };
    vec!["-c:a".into(), codec.into(), "-b:a".into(), format!("{}k", cfg.audio_bitrate_kbps)]
}

/// Linux X11 monitors from xrandr, as "WxH+X+Y".
#[cfg(not(windows))]
fn x11_monitors() -> Vec<(String, String)> {
    let out = util::command("xrandr").arg("--listmonitors").output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let mut v = Vec::new();
    // " 0: +*DP-1 1920/527x1080/296+0+0  DP-1"
    for line in text.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let geo = parts[2];
        let Some((w_part, rest)) = geo.split_once('x') else { continue };
        let w = w_part.split('/').next().unwrap_or("");
        let mut it = rest.splitn(2, '+');
        let h = it.next().unwrap_or("").split('/').next().unwrap_or("");
        let pos = it.next().unwrap_or("0+0");
        v.push((format!("{w}x{h}+{pos}"), parts[3].to_string()));
    }
    v
}

pub fn captures() -> Vec<Choice> {
    #[cfg(windows)]
    {
        let mut v = vec![Choice::new("", "Automatic (main display)")];
        for i in 0..4 {
            v.push(Choice::new(i.to_string(), format!("Display {}", i + 1)));
        }
        v
    }
    #[cfg(not(windows))]
    {
        let mut v = vec![Choice::new("", "Whole desktop")];
        for (geo, name) in x11_monitors() {
            v.push(Choice::new(geo.clone(), format!("Monitor {name} ({geo})")));
        }
        v
    }
}

pub fn audio_devices() -> (Vec<Choice>, Vec<Choice>) {
    #[cfg(windows)]
    {
        let (o, i) = super::wasapi::list_devices();
        let mut outs = vec![Choice::new("", "Default output")];
        let mut ins = vec![Choice::new("", "Default input")];
        outs.extend(o.into_iter().map(|n| Choice::new(n.clone(), n)));
        ins.extend(i.into_iter().map(|n| Choice::new(n.clone(), n)));
        (outs, ins)
    }
    #[cfg(not(windows))]
    {
        let mut outs = vec![Choice::new("", "Default output")];
        let mut ins = vec![Choice::new("", "Default input")];
        let text = util::command("pactl")
            .args(["list", "short", "sources"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        for line in text.lines() {
            let Some(name) = line.split('\t').nth(1) else { continue };
            if name.ends_with(".monitor") {
                outs.push(Choice::new(name, name));
            } else {
                ins.push(Choice::new(name, name));
            }
        }
        (outs, ins)
    }
}

pub struct FfmpegRec {
    child: Child,
    tail: Tail,
    dir: PathBuf,
    rec_parts: PathBuf,
    rec_start: Arc<Mutex<Option<u64>>>,
    stop: Arc<AtomicBool>,
    container: Container,
    desc: String,
    #[cfg(windows)]
    _audio: Option<super::wasapi::AudioPipe>,
}

fn segments(dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let n = name.strip_prefix("seg_")?.strip_suffix(".ts")?.parse().ok()?;
                    Some((n, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|(n, _)| *n);
    v
}

impl FfmpegRec {
    pub fn start(cfg: &Config, staging: &Path) -> Result<FfmpegRec> {
        let enc = resolve_encoder(&cfg.codec)?;
        let auto = cfg.codec.is_empty() || cfg.codec == "auto";
        let gpu_frames = cfg!(windows) && matches!(cfg.windows_capture, WindowsCapture::Ddagrab);
        let has_x264 = encoders().iter().any(|e| e == "libx264");
        let mut failures: Vec<String> = Vec::new();
        for (enc, copy_frames) in attempts(&enc, auto, gpu_frames, has_x264) {
            match Self::launch(cfg, staging, &enc, copy_frames) {
                Ok(rec) => {
                    // Keep the reasons in the log, to explain why this setup is in use.
                    let mut tail = rec.tail.lock().unwrap();
                    for f in &failures {
                        tail.push_back(format!("an earlier encoder setup failed: {f}"));
                    }
                    if copy_frames {
                        tail.push_back(format!("{enc}: copying captured frames through system memory"));
                    }
                    drop(tail);
                    return Ok(rec);
                }
                Err(e) => failures.push(format!("{e:#}")),
            }
        }
        bail!("{}", failures.join("\n"))
    }

    fn launch(cfg: &Config, staging: &Path, enc: &str, copy_frames: bool) -> Result<FfmpegRec> {
        let dir = util::buffer_dir(cfg.buffer_in_ram);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let rec_parts = staging.join("rec-parts");
        let _ = std::fs::remove_dir_all(&rec_parts);

        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "warning", "-y"].map(String::from).to_vec();
        let push = |args: &mut Vec<String>, items: &[&str]| args.extend(items.iter().map(|s| s.to_string()));
        let fps = cfg.fps.to_string();
        let cursor = if cfg.record_cursor { "1" } else { "0" };
        let vaapi = enc.ends_with("_vaapi");
        if vaapi {
            push(&mut args, &["-vaapi_device", VAAPI_DEVICE]);
        }

        // ---- video input
        #[allow(unused_mut)]
        let mut gpu_frames = false;
        #[cfg(windows)]
        {
            let idx = if cfg.capture_source.is_empty() { "0" } else { cfg.capture_source.as_str() };
            match cfg.windows_capture {
                WindowsCapture::Ddagrab => {
                    gpu_frames = true;
                    let src = format!("ddagrab=output_idx={idx}:framerate={fps}:draw_mouse={cursor}");
                    push(&mut args, &["-f", "lavfi", "-i", &src]);
                }
                WindowsCapture::Gdigrab => {
                    push(&mut args, &["-f", "gdigrab", "-framerate", &fps, "-draw_mouse", cursor, "-i", "desktop"]);
                }
            }
        }
        #[cfg(not(windows))]
        {
            args.push("-nostdin".into());
            let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
            push(&mut args, &["-f", "x11grab", "-framerate", &fps, "-draw_mouse", cursor]);
            match cfg.capture_source.split_once('+') {
                Some((size, pos)) => {
                    let pos = pos.replacen('+', ",", 1);
                    push(&mut args, &["-video_size", size, "-i", &format!("{display}+{pos}")]);
                }
                None => push(&mut args, &["-i", &display]),
            }
        }

        // ---- audio inputs
        let mut filters: Vec<String> = Vec::new();
        let mut audio_maps: Vec<String> = Vec::new();
        #[cfg(windows)]
        {
            // Our WASAPI capture sends 2 channels per track, side by side.
            let count = tracks::plan(cfg).len();
            if count > 0 {
                let channels = (count * 2).to_string();
                push(&mut args, &["-f", "f32le", "-ar", "48000", "-ac", &channels, "-i", "pipe:0"]);
                for i in 0..count {
                    filters.push(format!("[1:a]pan=stereo|c0=c{}|c1=c{}[a{i}]", i * 2, i * 2 + 1));
                    audio_maps.push(format!("[a{i}]"));
                }
            }
        }
        #[cfg(not(windows))]
        {
            let (sys, mic) = (cfg.record_system_audio, cfg.record_mic);
            let mut idx = 1;
            let mut inputs = Vec::new();
            let sys_dev =
                if cfg.system_audio_device.is_empty() { "@DEFAULT_MONITOR@" } else { &cfg.system_audio_device };
            let mic_dev = if cfg.mic_device.is_empty() { "default" } else { &cfg.mic_device };
            for (on, dev) in [(sys, sys_dev), (mic, mic_dev)] {
                if on {
                    push(&mut args, &["-f", "pulse", "-i", dev]);
                    inputs.push(format!("{idx}:a"));
                    idx += 1;
                }
            }
            if inputs.len() == 2 && !cfg.separate_audio_tracks {
                filters.push("[1:a][2:a]amix=inputs=2:duration=longest:normalize=0[a]".into());
                audio_maps.push("[a]".into());
            } else {
                audio_maps.extend(inputs);
            }
        }

        // ---- video filter chain
        let software_enc = enc.starts_with("lib");
        let limit = cfg.resolution.limit();
        let mut chain: Vec<String> = Vec::new();
        // NVENC can't take Desktop Duplication frames directly, so they are copied to system
        // memory first (one BGRA copy per frame, which is cheap next to encoding). QSV and AMF
        // can read them on the GPU.
        let needs_download = copy_frames || software_enc || limit.is_some() || enc.ends_with("_nvenc");
        if gpu_frames && needs_download {
            chain.extend(["hwdownload".into(), "format=bgra".into()]);
            gpu_frames = false;
        }
        if gpu_frames {
            if enc.ends_with("_qsv") {
                chain.extend(["hwmap=derive_device=qsv".into(), "format=qsv".into()]);
            }
        } else {
            if let Some((w, h)) = limit {
                chain.push(format!(
                    "scale=w='min({w},iw)':h='min({h},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2"
                ));
            }
            chain.push(if software_enc { "format=yuv420p" } else { "format=nv12" }.into());
            if vaapi {
                chain.push("hwupload".into());
            }
        }
        if chain.is_empty() {
            chain.push("null".into());
        }
        filters.insert(0, format!("[0:v]{}[v]", chain.join(",")));
        push(&mut args, &["-filter_complex", &filters.join(";"), "-map", "[v]"]);
        for m in &audio_maps {
            push(&mut args, &["-map", m]);
        }
        args.extend(encoder_args(enc, cfg));
        if !audio_maps.is_empty() {
            args.extend(audio_args(cfg));
        }
        let pattern = dir.join("seg_%08d.ts");
        push(
            &mut args,
            &[
                "-max_muxing_queue_size",
                "2048",
                "-f",
                "segment",
                "-segment_time",
                &SEG.to_string(),
                "-segment_format",
                "mpegts",
                "-reset_timestamps",
                "0",
                "-segment_start_number",
                "0",
                &pattern.to_string_lossy(),
            ],
        );

        let mut cmd = util::command("ffmpeg");
        cmd.args(&args).stdout(Stdio::null()).stderr(Stdio::piped());
        cmd.stdin(if cfg!(windows) && !audio_maps.is_empty() { Stdio::piped() } else { Stdio::null() });
        util::die_with_parent(&mut cmd);
        let mut child = cmd.spawn().context("could not start ffmpeg")?;
        util::attach_to_job(&child);
        let tail: Tail = Default::default();
        util::keep_tail(child.stderr.take().unwrap(), tail.clone());
        {
            let mut t = tail.lock().unwrap();
            t.push_back(format!("ffmpeg {}", args.join(" ")));
        }

        #[cfg(windows)]
        let audio = child.stdin.take().map(|stdin| {
            super::wasapi::AudioPipe::start(
                stdin,
                tracks::plan(cfg),
                cfg.system_audio_device.clone(),
                cfg.mic_device.clone(),
                tail.clone(),
            )
        });
        #[cfg(not(windows))]
        if !tracks::selected_apps(cfg).is_empty() {
            tail.lock().unwrap().push_back("separate app tracks need gpu-screen-recorder; ignoring them".into());
        }

        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                bail!("ffmpeg exited ({status}):\n{}", util::tail_string(&tail, 8));
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let stop = Arc::new(AtomicBool::new(false));
        let rec_start: Arc<Mutex<Option<u64>>> = Default::default();
        spawn_pruner(dir.clone(), rec_parts.clone(), cfg.buffer_seconds(), rec_start.clone(), stop.clone());

        let desc = format!("ffmpeg · {} · {} fps · {} s buffer", encoder_label(enc), cfg.fps, cfg.buffer_seconds());
        Ok(FfmpegRec {
            child,
            tail,
            dir,
            rec_parts,
            rec_start,
            stop,
            container: cfg.container,
            desc,
            #[cfg(windows)]
            _audio: audio,
        })
    }

    /// Join segments into one file in `staging` without re-encoding.
    fn join(&self, parts: &[PathBuf], staging: &Path, prefix: &str) -> Result<PathBuf> {
        if parts.is_empty() {
            bail!("the replay buffer is still empty");
        }
        let stamp = util::timestamp();
        let tmp = staging.join(format!(".{prefix}-{stamp}.ts"));
        {
            let mut out = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            for p in parts {
                let mut f = std::fs::File::open(p)?;
                std::io::copy(&mut f, &mut out)?;
            }
        }
        let out = util::unique_path(staging, &format!("{prefix}-{stamp}"), self.container.ext());
        let mut args = vec!["-fflags", "+genpts+discardcorrupt", "-i"];
        let tmp_s = tmp.to_string_lossy().into_owned();
        let out_s = out.to_string_lossy().into_owned();
        args.push(&tmp_s);
        args.extend(["-map", "0", "-c", "copy"]);
        if self.container == Container::Mp4 {
            args.extend(["-movflags", "+faststart"]);
        }
        args.push(&out_s);
        let r = util::ffmpeg(&args);
        let _ = std::fs::remove_file(&tmp);
        r.map(|_| out)
    }
}

fn spawn_pruner(
    dir: PathBuf,
    rec_parts: PathBuf,
    buffer_secs: u32,
    rec_start: Arc<Mutex<Option<u64>>>,
    stop: Arc<AtomicBool>,
) {
    let keep = (buffer_secs.div_ceil(SEG) + 3) as usize;
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
            let segs = segments(&dir);
            if segs.len() <= keep {
                continue;
            }
            let start = *rec_start.lock().unwrap();
            for (n, path) in &segs[..segs.len() - keep] {
                if start.is_some_and(|s| *n >= s) {
                    // Part of an ongoing recording: move it out of the (possibly RAM) buffer.
                    let _ = std::fs::create_dir_all(&rec_parts);
                    let _ = util::move_file(path, &rec_parts.join(path.file_name().unwrap()));
                } else {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    });
}

impl Recorder for FfmpegRec {
    fn describe(&self) -> String {
        self.desc.clone()
    }

    fn save_clip(&mut self, seconds: u32, staging: &Path) -> Result<PathBuf> {
        let segs = segments(&self.dir);
        // +1 because the newest segment is still being written.
        let n = (seconds.div_ceil(SEG) + 1) as usize;
        let parts: Vec<PathBuf> = segs[segs.len().saturating_sub(n)..].iter().map(|(_, p)| p.clone()).collect();
        self.join(&parts, staging, "clip")
    }

    fn screenshot(&mut self, staging: &Path) -> Result<PathBuf> {
        let segs = segments(&self.dir);
        // The newest segment may have only a few frames so far; use it only if it has some data.
        let pick = segs
            .iter()
            .rev()
            .take(2)
            .find(|(_, p)| std::fs::metadata(p).map(|m| m.len() > 64 * 1024).unwrap_or(false))
            .context("the replay buffer is still empty")?;
        let out = staging.join(format!("shot-{}.png", util::timestamp()));
        util::last_frame(&pick.1, &out)?;
        Ok(out)
    }

    fn start_recording(&mut self, _staging: &Path) -> Result<()> {
        let last = segments(&self.dir).last().map(|(n, _)| *n).unwrap_or(0);
        *self.rec_start.lock().unwrap() = Some(last);
        Ok(())
    }

    fn stop_recording(&mut self, staging: &Path) -> Result<PathBuf> {
        let start = self.rec_start.lock().unwrap().take().context("not recording")?;
        let mut parts: Vec<(u64, PathBuf)> = segments(&self.rec_parts);
        parts.extend(segments(&self.dir).into_iter().filter(|(n, _)| *n >= start));
        parts.sort_by_key(|(n, _)| *n);
        parts.dedup_by_key(|(n, _)| *n);
        let paths: Vec<PathBuf> = parts.into_iter().map(|(_, p)| p).collect();
        let r = self.join(&paths, staging, "recording");
        let _ = std::fs::remove_dir_all(&self.rec_parts);
        r
    }

    fn health(&mut self) -> Result<()> {
        if let Some(status) = self.child.try_wait()? {
            bail!("ffmpeg stopped ({status}):\n{}", util::tail_string(&self.tail, 8));
        }
        Ok(())
    }

    fn log_tail(&self) -> String {
        util::tail_string(&self.tail, 60)
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Kill ffmpeg first so a blocked audio write fails and the audio thread can exit.
        util::kill_child(&mut self.child);
        #[cfg(windows)]
        {
            self._audio = None;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::attempts;

    #[test]
    fn encoder_fallbacks() {
        let list = |enc, auto, gpu| {
            attempts(enc, auto, gpu, true)
                .into_iter()
                .map(|(e, copy)| format!("{e}{}", if copy { "+copy" } else { "" }))
                .collect::<Vec<_>>()
        };
        assert_eq!(list("h264_amf", true, true), ["h264_amf", "h264_amf+copy", "libx264"]);
        assert_eq!(list("hevc_qsv", false, true), ["hevc_qsv", "hevc_qsv+copy"]);
        assert_eq!(list("h264_amf", false, false), ["h264_amf"]);
        assert_eq!(list("h264_nvenc", true, true), ["h264_nvenc", "libx264"]);
        assert_eq!(list("libx264", true, true), ["libx264"]);
    }
}
