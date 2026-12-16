//! Windows audio for the ffmpeg backend.
//!
//! ffmpeg can't record "what you hear" on Windows, so we capture it ourselves with
//! WASAPI loopback (plus the microphone and selected apps), resample to 48 kHz stereo,
//! mix each audio track, and write all tracks side by side (2 channels each) to ffmpeg's
//! stdin. The writer runs on the wall clock and fills gaps with silence, because
//! loopback delivers nothing at all while no sound is playing.

use super::tracks::Source;
use super::wasapi_apps;
use crate::util::Tail;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::io::Write;
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const RATE: f64 = 48_000.0;
/// Audio held back so device callbacks never run dry between writes.
const LATENCY: f64 = 0.06;
const MAX_QUEUE: f64 = 0.3;

pub fn list_devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let names = |devs: Option<Vec<cpal::Device>>| -> Vec<String> {
        devs.unwrap_or_default()
            .into_iter()
            .filter_map(|d| d.description().ok().map(|x| x.name().to_string()))
            .collect()
    };
    (names(host.output_devices().ok().map(|d| d.collect())), names(host.input_devices().ok().map(|d| d.collect())))
}

#[derive(Default)]
struct Queue {
    buf: VecDeque<f32>,
    primed: bool,
}

impl Queue {
    /// Take `n` stereo frames, padding with silence on underrun.
    fn take(&mut self, n: usize, out: &mut Vec<[f32; 2]>) {
        out.clear();
        if !self.primed && self.buf.len() as f64 >= RATE * 2.0 * LATENCY {
            self.primed = true;
        }
        for _ in 0..n {
            if self.primed && self.buf.len() >= 2 {
                let l = self.buf.pop_front().unwrap();
                let r = self.buf.pop_front().unwrap();
                out.push([l, r]);
            } else {
                self.primed = false;
                out.push([0.0, 0.0]);
            }
        }
    }
}

/// Stateful linear resampler to 48 kHz.
struct Resampler {
    step: f64,
    pos: f64,
    last: [f32; 2],
}

impl Resampler {
    fn new(in_rate: u32) -> Resampler {
        Resampler { step: in_rate as f64 / RATE, pos: 0.0, last: [0.0; 2] }
    }

    fn push(&mut self, frames: &[[f32; 2]], q: &mut VecDeque<f32>) {
        if frames.is_empty() {
            return;
        }
        if (self.step - 1.0).abs() < 1e-9 {
            for f in frames {
                q.extend(f);
            }
            return;
        }
        // Index 0 is the last frame of the previous callback.
        let last = self.last;
        let at = |i: usize| if i == 0 { last } else { frames[i - 1] };
        let n = frames.len() + 1;
        while self.pos < (n - 1) as f64 {
            let i = self.pos.floor() as usize;
            let t = (self.pos - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            q.push_back(a[0] + (b[0] - a[0]) * t);
            q.push_back(a[1] + (b[1] - a[1]) * t);
            self.pos += self.step;
        }
        self.pos -= (n - 1) as f64;
        self.last = frames[frames.len() - 1];
    }
}

fn to_f32(data: &cpal::Data) -> Vec<f32> {
    use cpal::SampleFormat as F;
    match data.sample_format() {
        F::F32 => data.as_slice::<f32>().map(|s| s.to_vec()),
        F::F64 => data.as_slice::<f64>().map(|s| s.iter().map(|&x| x as f32).collect()),
        F::I16 => data.as_slice::<i16>().map(|s| s.iter().map(|&x| x as f32 / 32768.0).collect()),
        F::I32 => data.as_slice::<i32>().map(|s| s.iter().map(|&x| x as f32 / 2147483648.0).collect()),
        F::U16 => data.as_slice::<u16>().map(|s| s.iter().map(|&x| (x as f32 - 32768.0) / 32768.0).collect()),
        F::U8 => data.as_slice::<u8>().map(|s| s.iter().map(|&x| (x as f32 - 128.0) / 128.0).collect()),
        _ => None,
    }
    .unwrap_or_default()
}

fn open(
    host: &cpal::Host,
    name: &str,
    loopback: bool,
    queue: Arc<Mutex<Queue>>,
    tail: Tail,
) -> anyhow::Result<cpal::Stream> {
    let matches = |d: &cpal::Device| d.description().is_ok_and(|x| x.name() == name);
    let device = if loopback {
        if name.is_empty() { host.default_output_device() } else { host.output_devices()?.find(matches) }
    } else if name.is_empty() {
        host.default_input_device()
    } else {
        host.input_devices()?.find(matches)
    }
    .ok_or_else(|| anyhow::anyhow!("audio device '{name}' not found"))?;

    // Building an input stream on an output device turns on WASAPI loopback.
    let supported = if loopback { device.default_output_config()? } else { device.default_input_config()? };
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    let mut rs = Resampler::new(config.sample_rate);
    let mut frames: Vec<[f32; 2]> = Vec::new();
    let what = if loopback { "system audio" } else { "microphone" };
    let err_tail = tail.clone();
    let stream = device.build_input_stream_raw(
        config,
        format,
        move |data: &cpal::Data, _: &cpal::InputCallbackInfo| {
            let samples = to_f32(data);
            frames.clear();
            frames.extend(
                samples.chunks_exact(channels.max(1)).map(|c| if c.len() >= 2 { [c[0], c[1]] } else { [c[0], c[0]] }),
            );
            push_capped(&queue, |buf| rs.push(&frames, buf));
        },
        move |e| err_tail.lock().unwrap().push_back(format!("{what} capture error: {e}")),
        None,
    )?;
    stream.play()?;
    tail.lock().unwrap().push_back(format!(
        "capturing {what} from {}",
        device.description().map(|d| d.name().to_string()).unwrap_or_default()
    ));
    Ok(stream)
}

type SharedQueue = Arc<Mutex<Queue>>;
/// The queues that add up to one source; more are added as apps appear.
type Feed = Arc<Mutex<Vec<SharedQueue>>>;

/// Drop the oldest audio if the device clock runs ahead of ours.
fn push_capped(queue: &SharedQueue, push: impl FnOnce(&mut VecDeque<f32>)) {
    let mut q = queue.lock().unwrap();
    push(&mut q.buf);
    if q.buf.len() > (RATE * 2.0 * MAX_QUEUE) as usize {
        let excess = q.buf.len() - (RATE * 2.0 * LATENCY) as usize;
        q.buf.drain(..excess & !1);
    }
}

#[derive(Clone)]
struct Capture {
    stop: Arc<AtomicBool>,
    tail: Tail,
}

impl Capture {
    fn log(&self, line: String) {
        self.tail.lock().unwrap().push_back(line);
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn pause(&self) {
        for _ in 0..10 {
            if !self.stopped() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// Record one app whenever it is running.
    fn app(self, name: String, queue: SharedQueue) -> JoinHandle<()> {
        std::thread::spawn(move || {
            let mut failed = false;
            while !self.stopped() {
                if let Some(pid) = wasapi_apps::find_app(&name) {
                    self.log(format!("capturing audio of {name}"));
                    let r = wasapi_apps::capture(pid, true, &self.stop, |f| {
                        push_capped(&queue, |b| b.extend(f.as_flattened()))
                    });
                    if let Err(e) = r {
                        if !failed {
                            self.log(format!("audio: could not capture {name}: {e}"));
                        }
                        failed = true;
                    }
                }
                self.pause();
            }
        })
    }

    /// Everything but one app. While it isn't running, that is just all system audio.
    fn all_but(self, name: String, device: String, queue: SharedQueue) -> JoinHandle<()> {
        std::thread::spawn(move || {
            let host = cpal::default_host();
            let mut unsupported = false;
            while !self.stopped() {
                if let Some(pid) = wasapi_apps::find_app(&name).filter(|_| !unsupported) {
                    let r = wasapi_apps::capture(pid, false, &self.stop, |f| {
                        push_capped(&queue, |b| b.extend(f.as_flattened()))
                    });
                    if let Err(e) = r {
                        self.log(format!("audio: could not leave {name} out of system audio: {e}"));
                        unsupported = true;
                    }
                } else {
                    let stream = open(&host, &device, true, queue.clone(), self.tail.clone())
                        .map_err(|e| self.log(format!("audio: {e:#}")));
                    while !self.stopped() && (unsupported || wasapi_apps::find_app(&name).is_none()) {
                        self.pause();
                    }
                    drop(stream);
                }
            }
        })
    }

    /// Everything but several apps: Windows can only exclude one, so record each
    /// other app and add them up.
    fn others(self, selected: Vec<String>, feed: Feed) -> JoinHandle<()> {
        std::thread::spawn(move || {
            let mut seen: Vec<String> = Vec::new();
            let mut threads = Vec::new();
            while !self.stopped() {
                for name in wasapi_apps::other_apps(&selected) {
                    if !seen.contains(&name) {
                        let queue = SharedQueue::default();
                        feed.lock().unwrap().push(queue.clone());
                        threads.push(self.clone().app(name.clone(), queue));
                        seen.push(name);
                    }
                }
                self.pause();
            }
            for t in threads {
                let _ = t.join();
            }
        })
    }
}

pub struct AudioPipe {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioPipe {
    /// Write `tracks` to ffmpeg. An empty device name means the default device.
    pub fn start(
        mut stdin: ChildStdin,
        tracks: Vec<Vec<Source>>,
        system_device: String,
        mic_device: String,
        tail: Tail,
    ) -> AudioPipe {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let thread = std::thread::spawn(move || {
            let host = cpal::default_host();
            let ctx = Capture { stop: stop2.clone(), tail: tail.clone() };
            // Streams must stay on this thread (they are not Send on every platform).
            let mut streams = Vec::new();
            let mut threads = Vec::new();
            let feeds: Vec<Vec<Feed>> = tracks
                .into_iter()
                .map(|track| {
                    track
                        .into_iter()
                        .map(|source| {
                            let queue = SharedQueue::default();
                            let feed: Feed = Arc::new(Mutex::new(vec![queue.clone()]));
                            match source {
                                Source::System | Source::Mic => {
                                    let loopback = source == Source::System;
                                    let device = if loopback { &system_device } else { &mic_device };
                                    match open(&host, device, loopback, queue, tail.clone()) {
                                        Ok(s) => streams.push(s),
                                        Err(e) => ctx.log(format!("audio: {e:#}")),
                                    }
                                }
                                Source::App(name) => threads.push(ctx.clone().app(name, queue)),
                                Source::SystemExcept(mut apps) => threads.push(if apps.len() == 1 {
                                    ctx.clone().all_but(apps.remove(0), system_device.clone(), queue)
                                } else {
                                    ctx.clone().others(apps, feed.clone())
                                }),
                            }
                            feed
                        })
                        .collect()
                })
                .collect();
            let start = Instant::now();
            let mut written: u64 = 0;
            let mut part = Vec::new();
            let mut mixed: Vec<Vec<[f32; 2]>> = vec![Vec::new(); feeds.len()];
            let mut bytes: Vec<u8> = Vec::new();
            while !stop2.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
                let target = (start.elapsed().as_secs_f64() * RATE) as u64;
                let n = (target - written) as usize;
                if n == 0 {
                    continue;
                }
                for (track, mix) in feeds.iter().zip(&mut mixed) {
                    mix.clear();
                    mix.resize(n, [0.0; 2]);
                    for queue in track.iter().flat_map(|f| f.lock().unwrap().clone()) {
                        queue.lock().unwrap().take(n, &mut part);
                        for (m, p) in mix.iter_mut().zip(&part) {
                            m[0] += p[0];
                            m[1] += p[1];
                        }
                    }
                }
                bytes.clear();
                for i in 0..n {
                    for mix in &mixed {
                        for v in mix[i] {
                            bytes.extend_from_slice(&v.to_le_bytes());
                        }
                    }
                }
                if stdin.write_all(&bytes).is_err() {
                    break; // ffmpeg exited
                }
                written += n as u64;
            }
            stop2.store(true, Ordering::Relaxed);
            drop(streams);
            for t in threads {
                let _ = t.join();
            }
        });
        AudioPipe { stop, thread: Some(thread) }
    }
}

impl Drop for AudioPipe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
