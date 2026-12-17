//! Short confirmation sounds, made up on the spot so nothing needs to be shipped.
//! Notifications are easy to miss over a fullscreen game; a sound isn't.

use std::f32::consts::TAU;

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

/// Play if the user wants sounds.
pub fn play_if(cfg: &crate::config::Config, sound: Sound) {
    if cfg.save_sound {
        play(sound, cfg.sound_volume);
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
}
