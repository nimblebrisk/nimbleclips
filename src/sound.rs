//! Short confirmation sounds, made up on the spot so nothing needs to be shipped.
//! Notifications are easy to miss over a fullscreen game; a sound isn't.

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Clip,
    Screenshot,
    RecordStart,
    RecordStop,
}

impl Sound {
    /// (frequency in Hz, length in ms) of each note.
    fn notes(self) -> &'static [(f32, u32)] {
        match self {
            Sound::Clip => &[(784.0, 70), (1175.0, 170)],
            Sound::Screenshot => &[(1568.0, 90)],
            Sound::RecordStart => &[(659.0, 70), (880.0, 70), (1109.0, 150)],
            Sound::RecordStop => &[(1109.0, 70), (880.0, 70), (659.0, 150)],
        }
    }
}

const RATE: u32 = 44_100;

/// A mono 16-bit WAV file. `volume` is a percentage.
pub fn wav(sound: Sound, volume: u8) -> Vec<u8> {
    let gain = 0.45 * (volume.min(100) as f32 / 100.0);
    let mut samples: Vec<i16> = Vec::new();
    for &(hz, ms) in sound.notes() {
        let n = (RATE * ms / 1000) as usize;
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let attack = (i as f32 / (RATE as f32 * 0.004)).min(1.0);
            let decay = (-t * 600.0 / ms as f32 * 3.0).exp();
            // A little of the octave above makes it sound like a bell instead of a beep.
            let tone = (TAU * hz * t).sin() + 0.25 * (TAU * hz * 2.0 * t).sin();
            samples.push((tone * attack * decay * gain * i16::MAX as f32 * 0.8) as i16);
        }
    }
    // Silence at the end, so players don't cut the last note short.
    samples.extend(std::iter::repeat_n(0, (RATE / 10) as usize));
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend(b"RIFF");
    out.extend((36 + data_len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // PCM
    out.extend(1u16.to_le_bytes()); // mono
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data_len.to_le_bytes());
    for s in samples {
        out.extend(s.to_le_bytes());
    }
    out
}

/// Play if the user wants sounds. The clip notification uses the imported sound
/// (if there is one) instead of the built-in chime.
pub fn play_if(cfg: &crate::config::Config, sound: Sound) {
    if !cfg.save_sound {
        return;
    }
    if sound == Sound::Clip
        && let Some(path) = &cfg.notification_sound
        && Path::new(path).is_file()
    {
        play_file(Path::new(path), cfg.sound_volume);
        return;
    }
    play(sound, cfg.sound_volume);
}

/// Play a sound file (e.g. the imported notification) at the given volume, decoding
/// it to a mono WAV first so any format works.
pub fn play_file(path: &Path, volume: u8) {
    if volume == 0 {
        return;
    }
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let gain = volume.min(100) as f32 / 100.0;
        let Ok(out) = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(path)
            .args(["-af", &format!("volume={gain:.3}"), "-ac", "1", "-ar", "44100", "-f", "wav", "pipe:1"])
            .output()
        else {
            return;
        };
        if out.status.success() && !out.stdout.is_empty() {
            play_wav(&out.stdout);
        }
    });
}

/// Trim `[start, start + dur]` of `src` and write it as the notification sound.
pub fn import_range(src: &Path, start: f64, dur: f64) -> Result<PathBuf> {
    let dir = dirs::data_dir().context("could not find the data directory")?.join("nimbleclips");
    import_range_in(src, start, dur, &dir)
}

fn import_range_in(src: &Path, start: f64, dur: f64, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).context("could not create the sound folder")?;
    let dest = dir.join("notification.wav");
    trim_to_wav(src, start, dur, &dest)?;
    Ok(dest)
}

/// Decode `[t_start, t_end]` of `src` to mono PCM at 8 kHz and return `buckets` peak values in 0..=1.
pub fn decode_peaks(src: &Path, t_start: f64, t_end: f64, buckets: usize) -> Result<Vec<f32>> {
    let buckets = buckets.max(1);
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            &format!("{t_start:.3}"),
            "-t",
            &format!("{:.3}", t_end - t_start),
            "-i",
        ])
        .arg(src)
        .args(["-ac", "1", "-ar", "8000", "-f", "f32le", "pipe:1"])
        .output()
        .context("could not run ffmpeg")?;
    if !out.status.success() {
        bail!("ffmpeg could not decode the sound");
    }
    let samples: Vec<f32> = out.stdout.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    if samples.is_empty() {
        bail!("the sound has no audio");
    }
    let buckets = buckets.min(samples.len());
    let per = samples.len() / buckets;
    let mut peaks = Vec::with_capacity(buckets);
    let mut max = 0.0f32;
    for b in 0..buckets {
        let start = b * per;
        let end = if b == buckets - 1 { samples.len() } else { (b + 1) * per };
        let mut peak = 0.0f32;
        for s in &samples[start..end] {
            peak = peak.max(s.abs());
        }
        peak = peak.min(1.0);
        max = max.max(peak);
        peaks.push(peak);
    }
    if max > 0.0 {
        for p in &mut peaks {
            *p /= max;
        }
    }
    Ok(peaks)
}

/// Play `dur` seconds of `src` starting at `start`, at `volume` percent, fading in
/// and out so previews never click.
pub fn play_range(src: &Path, start: f64, dur: f64, volume: u8) {
    if volume == 0 || dur <= 0.0 {
        return;
    }
    let src = src.to_path_buf();
    std::thread::spawn(move || {
        let gain = volume.min(100) as f32 / 100.0;
        let fade_out = 0.15f64.min(dur / 2.0);
        let fade_in = 0.01f64.min(dur / 3.0);
        let af = format!(
            "afade=t=in:st=0:d={fade_in:.3},volume={gain:.3},afade=t=out:st={:.3}:d={fade_out:.3}",
            (dur - fade_out).max(0.0)
        );
        let Ok(out) = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-ss",
                &format!("{start:.3}"),
                "-t",
                &format!("{dur:.3}"),
                "-i",
            ])
            .arg(&src)
            .args(["-af", &af, "-ac", "1", "-ar", "44100", "-f", "wav", "pipe:1"])
            .output()
        else {
            return;
        };
        if out.status.success() && !out.stdout.is_empty() {
            play_wav(&out.stdout);
        }
    });
}

fn trim_to_wav(src: &Path, start: f64, dur: f64, dest: &Path) -> Result<()> {
    let dur = dur.clamp(0.25, 600.0);
    let fade_out = 0.15f64.min(dur / 2.0);
    let fade_in = 0.01f64.min(dur / 3.0);
    let af = format!("afade=t=in:st=0:d={fade_in:.3},afade=t=out:st={:.3}:d={fade_out:.3}", (dur - fade_out).max(0.0));
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            &format!("{start:.3}"),
            "-t",
            &format!("{dur:.3}"),
            "-i",
        ])
        .arg(src)
        .args(["-af", &af, "-ac", "1", "-ar", "44100"])
        .arg(dest)
        .status()
        .context("could not run ffmpeg")?;
    if status.success() {
        Ok(())
    } else {
        bail!("ffmpeg could not trim the sound");
    }
}

/// Play without waiting. Failing to play is never worth an error.
pub fn play(sound: Sound, volume: u8) {
    if volume == 0 {
        return;
    }
    std::thread::spawn(move || {
        let data = wav(sound, volume);
        play_wav(&data);
    });
}

#[cfg(windows)]
fn play_wav(data: &[u8]) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    // Synchronous, but on its own thread, so `data` outlives the playback.
    unsafe { PlaySoundW(data.as_ptr() as *const u16, std::ptr::null_mut(), SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
}

#[cfg(not(windows))]
fn play_wav(data: &[u8]) {
    use std::process::{Command, Stdio};
    let dir = dirs::runtime_dir().unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!(
        "nimbleclips-sound-{}.wav",
        data.len() ^ data.iter().step_by(97).map(|b| *b as usize).sum::<usize>()
    ));
    if !path.exists() && std::fs::write(&path, data).is_err() {
        return;
    }
    // Whatever this desktop has: PipeWire, PulseAudio, then plain ALSA.
    for (player, args) in [("pw-play", &[][..]), ("paplay", &[][..]), ("aplay", &["-q"][..])] {
        let status = Command::new(player)
            .args(args)
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if status.is_ok_and(|s| s.success()) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util;

    #[test]
    fn wav_is_well_formed() {
        for s in [Sound::Clip, Sound::Screenshot, Sound::RecordStart, Sound::RecordStop] {
            let w = wav(s, 60);
            assert_eq!(&w[..4], b"RIFF");
            let data_len = u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize;
            assert_eq!(w.len(), 44 + data_len);
            assert!(w[44..].chunks(2).any(|c| i16::from_le_bytes([c[0], c[1]]).abs() > 1000), "{s:?} is silent");
        }
        // Volume scales the loudness; zero is silent.
        let peak =
            |v| wav(Sound::Clip, v)[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]).abs()).max().unwrap();
        assert!(peak(100) > peak(30) && peak(0) == 0);
    }

    #[test]
    fn import_sound_trims_and_fades() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-sound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("tone.mp3");
        util::ffmpeg(&["-f", "lavfi", "-i", "sine=f=440:d=7", "-y", &src.to_string_lossy()]).unwrap();
        let out = import_range_in(&src, 0.0, 3.0, &dir).unwrap();
        let info = util::probe(&out).unwrap();
        assert!((info.duration - 3.0).abs() < 0.3, "trimmed to {}", info.duration);
        assert_eq!(info.audio_streams, 1);
        // Range trims work: 1 s..3 s.
        let out2 = import_range_in(&src, 1.0, 2.0, &dir).unwrap();
        assert!((util::probe(&out2).unwrap().duration - 2.0).abs() < 0.3);
        // Asking for more than remains gives the rest of the file.
        let out3 = import_range_in(&src, 0.0, 10.0, &dir).unwrap();
        assert!((util::probe(&out3).unwrap().duration - 7.0).abs() < 0.3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_peaks_are_normalized() {
        if !util::has_tool("ffmpeg", "-version") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nimbleclips-peaks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("tone.mp3");
        util::ffmpeg(&["-f", "lavfi", "-i", "sine=f=440:d=1", "-y", &src.to_string_lossy()]).unwrap();
        let peaks = decode_peaks(&src, 0.0, 1.0, 1024).unwrap();
        assert_eq!(peaks.len(), 1024);
        assert!(peaks.iter().all(|p| (0.0..=1.0).contains(p)));
        assert!(peaks.iter().any(|p| *p > 0.9), "a full-scale sine decodes near full scale");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
