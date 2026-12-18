//! Playing a clip inside the window, using the ffmpeg we already depend on: one process
//! decodes pictures to raw frames that become textures, another decodes and mixes the
//! sound for the speakers. Pausing or seeking simply restarts both at the new place.

use crate::util;
use anyhow::{Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::Instant;

/// Widest picture decoded; more would be wasted in the window.
const MAX_WIDTH: u32 = 1280;
const MAX_FPS: f64 = 60.0;

/// The filter that applies each track's volume, and what to map afterwards.
/// `mix` combines all tracks into one; otherwise each stays on its own.
pub fn audio_graph(volumes: &[f32], mix: bool) -> (String, Vec<String>) {
    let mut parts: Vec<String> =
        volumes.iter().enumerate().map(|(i, v)| format!("[0:a:{i}]volume={:.2}[a{i}]", v.max(0.0))).collect();
    let mut maps: Vec<String> = (0..volumes.len()).map(|i| format!("[a{i}]")).collect();
    if mix && volumes.len() > 1 {
        let inputs: String = maps.concat();
        parts.push(format!("{inputs}amix=inputs={}:normalize=0[a]", volumes.len()));
        maps = vec!["[a]".into()];
    }
    (parts.join(";"), maps)
}

/// Size to decode at: no wider than the source or the limit, both sides even.
fn picture_size(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (640, 360);
    }
    let w = width.min(MAX_WIDTH) & !1;
    let h = ((w as u64 * height as u64 / width as u64) as u32) & !1;
    (w.max(2), h.max(2))
}

fn spawn(mut cmd: std::process::Command) -> Result<Child> {
    util::die_with_parent(&mut cmd);
    let child = cmd.stderr(Stdio::null()).spawn().context("could not start playback")?;
    util::attach_to_job(&child);
    Ok(child)
}

struct Frame {
    number: u64,
    rgba: Vec<u8>,
}

pub struct Player {
    path: PathBuf,
    pub duration: f64,
    size: (u32, u32),
    fps: f64,
    /// One per audio track.
    pub volumes: Vec<f32>,
    /// Where the current run began.
    from: f64,
    /// Set once the first picture has arrived.
    started: Option<Instant>,
    playing: bool,
    /// Stop here (the end of the trimmed part).
    stop_at: f64,
    video: Option<Child>,
    frames: Option<Receiver<Frame>>,
    waiting: Option<Frame>,
    sound: Option<audio::Sound>,
    /// Why there is no sound, if it failed.
    pub sound_error: Option<String>,
}

impl Player {
    pub fn new(path: &Path, duration: f64, width: u32, height: u32, fps: f64, tracks: usize) -> Player {
        Player {
            path: path.into(),
            duration,
            size: picture_size(width, height),
            fps: if fps > 1.0 { fps.min(MAX_FPS) } else { 30.0 },
            volumes: vec![1.0; tracks],
            from: 0.0,
            started: None,
            playing: false,
            stop_at: duration,
            video: None,
            frames: None,
            waiting: None,
            sound: None,
            sound_error: None,
        }
    }

    /// The file was renamed.
    pub fn set_path(&mut self, path: &Path) {
        self.pause();
        self.path = path.into();
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn position(&self) -> f64 {
        match self.started {
            Some(t) if self.playing => (self.from + t.elapsed().as_secs_f64()).min(self.stop_at),
            _ => self.from,
        }
    }

    pub fn play(&mut self, from: f64, stop_at: f64) -> Result<()> {
        self.halt();
        let stop_at = stop_at.clamp(0.0, self.duration);
        // Play pressed at the end starts over.
        let from = if from >= stop_at - 0.1 { 0.0 } else { from.max(0.0) };
        self.from = from;
        self.stop_at = stop_at;
        self.decode(from, false)?;
        self.playing = true;
        Ok(())
    }

    pub fn pause(&mut self) {
        self.from = self.position();
        self.halt();
    }

    /// Move to `t`: keeps playing if it was, otherwise shows that one picture.
    pub fn seek(&mut self, t: f64) -> Result<()> {
        let t = t.clamp(0.0, self.duration);
        if self.playing {
            return self.play(t, self.duration.max(self.stop_at));
        }
        self.halt();
        // There is no picture after the very last one.
        self.from = t.min((self.duration - 0.1).max(0.0));
        self.decode(self.from, true)
    }

    fn decode(&mut self, from: f64, still: bool) -> Result<()> {
        let (w, h) = self.size;
        let mut cmd = util::command("ffmpeg");
        cmd.args(["-nostdin", "-v", "error", "-ss", &format!("{from:.3}"), "-i"]).arg(&self.path);
        cmd.args(["-map", "0:v:0", "-an", "-vf", &format!("fps={},scale={w}:{h}", self.fps)]);
        if still {
            cmd.args(["-frames:v", "1"]);
        }
        cmd.args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"]).stdin(Stdio::null()).stdout(Stdio::piped());
        let mut child = spawn(cmd)?;
        let mut out = child.stdout.take().context("no picture output")?;
        // A short queue: ffmpeg waits for us rather than running ahead.
        let (tx, rx) = sync_channel(6);
        let bytes = w as usize * h as usize * 4;
        std::thread::spawn(move || {
            for number in 0.. {
                let mut rgba = vec![0; bytes];
                if out.read_exact(&mut rgba).is_err() || tx.send(Frame { number, rgba }).is_err() {
                    break;
                }
            }
        });
        self.video = Some(child);
        self.frames = Some(rx);
        Ok(())
    }

    /// Call every frame of the window. Returns a new picture when there is one to show.
    pub fn update(&mut self) -> Option<Vec<u8>> {
        let mut show = None;
        let mut ended = false;
        loop {
            if self.waiting.is_none() {
                match self.frames.as_ref().map(|f| f.try_recv()) {
                    Some(Ok(f)) => self.waiting = Some(f),
                    Some(Err(TryRecvError::Disconnected)) => ended = true,
                    _ => {}
                }
            }
            let Some(frame) = &self.waiting else { break };
            if self.playing && self.started.is_none() {
                // The first picture is here: start the sound and the clock together.
                match audio::Sound::start(&self.path, self.from, &self.volumes) {
                    Ok(s) => self.sound = s,
                    Err(e) => self.sound_error = Some(format!("{e:#}")),
                }
                self.started = Some(Instant::now());
            }
            let due = self.from + frame.number as f64 / self.fps;
            if self.playing && due > self.position() + 0.001 {
                break;
            }
            show = self.waiting.take().map(|f| f.rgba);
            if !self.playing {
                break;
            }
        }
        // A single picture has been delivered and nothing more is coming.
        if ended && !self.playing && self.waiting.is_none() {
            self.frames = None;
        }
        // Nothing could be decoded at all.
        if ended && self.playing && self.started.is_none() && self.waiting.is_none() {
            self.halt();
        }
        if self.playing && self.started.is_some() {
            let finished = self.position() >= self.stop_at - 0.001 || (ended && self.waiting.is_none());
            if finished {
                self.from = self.stop_at;
                self.halt();
            }
        }
        show
    }

    /// Whether the window should keep repainting to show pictures.
    pub fn busy(&self) -> bool {
        self.playing || self.frames.is_some()
    }

    fn halt(&mut self) {
        self.playing = false;
        self.started = None;
        self.waiting = None;
        self.frames = None;
        self.sound = None;
        if let Some(mut c) = self.video.take() {
            util::kill_child(&mut c);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.halt();
    }
}

/// ffmpeg arguments producing the mixed sound as raw 32-bit floats on stdout.
fn sound_command(path: &Path, from: f64, volumes: &[f32], rate: u32, channels: u16) -> std::process::Command {
    let (mut graph, maps) = audio_graph(volumes, true);
    let out = format!(
        "{}aresample={rate},aformat=sample_fmts=flt:channel_layouts={}[out]",
        maps[0],
        if channels == 1 { "mono" } else { "stereo" }
    );
    graph = format!("{graph};{out}");
    let mut cmd = util::command("ffmpeg");
    cmd.args(["-nostdin", "-v", "error", "-ss", &format!("{from:.3}"), "-i"]).arg(path);
    cmd.args(["-filter_complex", &graph, "-map", "[out]", "-ac", &channels.to_string(), "-ar", &rate.to_string()]);
    cmd.args(["-f", "f32le", "pipe:1"]).stdin(Stdio::null()).stdout(Stdio::piped());
    cmd
}

#[cfg(not(windows))]
mod audio {
    //! Linux: ffmpeg's output is piped into whatever plays raw sound on this desktop.
    use super::*;
    use std::process::Command;
    use std::sync::OnceLock;

    pub struct Sound {
        decoder: Child,
        output: Child,
    }

    /// (program, arguments for 48 kHz stereo floats on stdin)
    const PLAYERS: [(&str, &[&str]); 3] = [
        (
            "pacat",
            &[
                "--playback",
                "--format=float32le",
                "--rate=48000",
                "--channels=2",
                "--latency-msec=80",
                "--client-name=NimbleClips",
            ],
        ),
        ("pw-cat", &["--playback", "--format=f32", "--rate=48000", "--channels=2", "--latency=80ms", "-"]),
        ("aplay", &["-q", "-t", "raw", "-f", "FLOAT_LE", "-r", "48000", "-c", "2"]),
    ];

    fn player() -> Option<(&'static str, &'static [&'static str])> {
        static FOUND: OnceLock<Option<usize>> = OnceLock::new();
        let i = *FOUND.get_or_init(|| PLAYERS.iter().position(|(name, _)| util::has_tool(name, "--version")));
        i.map(|i| PLAYERS[i])
    }

    impl Sound {
        pub fn start(path: &Path, from: f64, volumes: &[f32]) -> Result<Option<Sound>> {
            if volumes.iter().all(|v| *v <= 0.0) {
                return Ok(None);
            }
            let (name, args) = player().context("no sound player found (install pulseaudio-utils or pipewire)")?;
            let mut decoder = spawn(sound_command(path, from, volumes, 48_000, 2))?;
            let pipe = decoder.stdout.take().context("no sound output")?;
            let mut cmd = Command::new(name);
            cmd.args(args).stdin(pipe).stdout(Stdio::null());
            match spawn(cmd) {
                Ok(output) => Ok(Some(Sound { decoder, output })),
                Err(e) => {
                    util::kill_child(&mut decoder);
                    Err(e)
                }
            }
        }
    }

    impl Drop for Sound {
        fn drop(&mut self) {
            util::kill_child(&mut self.output);
            util::kill_child(&mut self.decoder);
        }
    }
}

#[cfg(windows)]
mod audio {
    //! Windows: the samples go to the default output device.
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::collections::VecDeque;

    pub struct Sound {
        decoder: Child,
        _stream: cpal::Stream,
    }

    impl Sound {
        pub fn start(path: &Path, from: f64, volumes: &[f32]) -> Result<Option<Sound>> {
            if volumes.iter().all(|v| *v <= 0.0) {
                return Ok(None);
            }
            let device = cpal::default_host().default_output_device().context("no sound output device")?;
            let config = device.default_output_config().context("no sound output format")?.config();
            let device_channels = config.channels.max(1) as usize;
            // ffmpeg delivers stereo (or mono); extra surround channels stay silent.
            let channels: u16 = if device_channels == 1 { 1 } else { 2 };
            let mut decoder = spawn(sound_command(path, from, volumes, config.sample_rate, channels))?;
            let mut pipe = decoder.stdout.take().context("no sound output")?;
            let (tx, rx) = sync_channel::<Vec<f32>>(8);
            std::thread::spawn(move || {
                let mut bytes = vec![0u8; 4096 * channels as usize];
                while pipe.read_exact(&mut bytes).is_ok() {
                    let samples = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                    if tx.send(samples).is_err() {
                        break;
                    }
                }
            });
            let mut queue: VecDeque<f32> = VecDeque::new();
            let stream = device
                .build_output_stream(
                    config,
                    move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                        for frame in out.chunks_mut(device_channels) {
                            if queue.is_empty()
                                && let Ok(chunk) = rx.try_recv()
                            {
                                queue.extend(chunk);
                            }
                            for (i, sample) in frame.iter_mut().enumerate() {
                                *sample = if i < channels as usize { queue.pop_front().unwrap_or(0.0) } else { 0.0 };
                            }
                        }
                    },
                    |e| eprintln!("playback sound: {e}"),
                    None,
                )
                .context("could not open the sound output")?;
            stream.play().context("could not start the sound")?;
            Ok(Some(Sound { decoder, _stream: stream }))
        }
    }

    impl Drop for Sound {
        fn drop(&mut self) {
            util::kill_child(&mut self.decoder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn graphs() {
        assert_eq!(audio_graph(&[1.0], true), ("[0:a:0]volume=1.00[a0]".into(), vec!["[a0]".into()]));
        let (graph, maps) = audio_graph(&[0.5, 2.0], true);
        assert_eq!(graph, "[0:a:0]volume=0.50[a0];[0:a:1]volume=2.00[a1];[a0][a1]amix=inputs=2:normalize=0[a]");
        assert_eq!(maps, ["[a]"]);
        assert_eq!(audio_graph(&[0.0, 1.0], false).1, ["[a0]", "[a1]"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(picture_size(2560, 1440), (1280, 720));
        assert_eq!(picture_size(801, 601), (800, 600));
        assert_eq!(picture_size(0, 0), (640, 360));
    }

    /// Needs ffmpeg. Plays a silent-volume clip to the end and seeks within it.
    #[test]
    fn plays_and_seeks() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-player-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("c.mp4");
        util::ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            &clip.to_string_lossy(),
        ])
        .unwrap();
        let mut p = Player::new(&clip, 2.0, 320, 180, 30.0, 0);
        let wait = |p: &mut Player| {
            for _ in 0..300 {
                if let Some(f) = p.update() {
                    return Some(f);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        };
        p.seek(1.0).unwrap();
        assert_eq!(wait(&mut p).unwrap().len(), 320 * 180 * 4);
        assert!(!p.playing() && (p.position() - 1.0).abs() < 0.01);

        p.play(1.0, 2.0).unwrap();
        let began = Instant::now();
        let mut pictures = 0;
        while p.playing() && began.elapsed() < Duration::from_secs(8) {
            pictures += u32::from(p.update().is_some());
            std::thread::sleep(Duration::from_millis(5));
        }
        // One second of video at 30 fps, played at normal speed.
        assert!(!p.playing() && (pictures as i32 - 30).abs() <= 6, "{pictures} pictures");
        assert!(began.elapsed() > Duration::from_millis(850) && (p.position() - 2.0).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
