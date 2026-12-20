# NimbleClips

A lightweight replay-buffer nimbleclips for games and the desktop, written in Rust.
It keeps the last few seconds or minutes of your screen in memory, and saves
them as a clip when you press a hotkey. Runs on **Linux** (X11 and Wayland) and **Windows**.

## Features

- **Instant replay:** save the last N seconds with a hotkey. The default length
  can be anything from 5 seconds to an hour, and you can add extra hotkeys with
  their own lengths (e.g. F8 = 30 s, Shift+F8 = 5 min).
- **Adjustable hotkeys:** click a binding in Settings and press a key combination.
  Mouse side buttons (Mouse4/Mouse5) work on Linux.
- **Codec selector:** H.264, HEVC and AV1 on NVIDIA / AMD / Intel GPUs, or CPU
  encoding. Only encoders that actually work on your machine are listed.
- **Quality controls:** frame rate, resolution limit (native/1440p/1080p/720p/480p),
  constant quality or constant bitrate, MP4 or MKV.
- **Runs in the tray:** closing the window keeps the replay buffer and hotkeys running; click
  the tray icon to open it again, or use its menu to save a clip, take a screenshot or quit.
  On Linux this needs a desktop with a system tray (KDE, most panels such as waybar, GNOME
  with the AppIndicator extension). Without one, closing the window quits. Settings → General
  has the switch.
- **Sound on save:** a short chime when a clip, screenshot or recording is saved, so you know
  the hotkey worked without leaving a fullscreen game.
- **Update notice:** a banner tells you when a new version is out (Settings → General → Updates).
  It only links to the download. Pre-releases are optional, and the check can be switched off.
- **Copy to clipboard:** the Copy button in the clip editor puts the file on the clipboard, so
  you can paste it straight into Discord or another chat.
- **Share a clip:** upload from its editor to Catbox for a permanent link or Litterbox for a
  temporary link (1 hour, 12 hours, 1 day or 3 days). Links are public to anyone who has them.
- **Low-disk warning:** a banner and a notification appear when free space on the clips drive
  drops below a size you choose (Settings → Storage).
- **Adaptive menus:** Library, Settings and Log stay at the top. Library filters and settings
  sections move out of the sidebar in narrow windows, and the accent highlight follows the
  pointer across menu buttons. Change its colour in Settings → General → Appearance.
- **Interface size:** scale the whole window for high-resolution screens (Settings → General,
  or Ctrl +/−).
- **Record just the game (Windows):** capture only a fullscreen game (detected by itself) or a
  program you pick, instead of the whole screen.
- **Audio:** system audio and microphone, choice of device, mixed into one track
  or kept on separate tracks. Chosen apps (game, Discord, music…) can each have their
  own track, and compressing can keep the tracks or mix them. Turn **System audio**
  off to record only the ticked apps (plus the microphone, if on). Toggle the mic on
  and off with a hotkey (or `nimbleclips mute-mic`) and the microphone is silenced on
  everything saved from then on; **Noise suppression** reduces steady background noise
  on the microphone track when saving.
- **Full recordings:** start/stop a normal recording with a hotkey.
- **Screenshots:** a hotkey saves a PNG.
- **Library:** thumbnails, filters (clips / recordings / screenshots / favorites),
  search, grouping by game. Clips are tagged with the focused app and can be
  sorted into a folder per game.
- **Built-in player:** watch clips in the window, scrub, and expand the view. Space plays and
  pauses.
- **Volume per track:** set each audio track from 0 to 200%. It applies to playback and to the
  copies you trim or compress.
- **Per-game settings:** give a game its own clip length (Settings → Games). On Windows, with
  game-only capture, also its own frame rate, quality and resolution.
- **Timeline:** a waveform for each audio track. Drag the handles to choose what to keep, or
  press I and O at the playhead.
- **Select several:** tick clips (or Ctrl-click, Shift-click, Ctrl+A) to favorite, move to
  another game, or delete them together.
- **Editor:** trim (instantly at keyframes or frame-accurately), rename,
  favorite, delete, **export as GIF**, and **compress to a size limit** (8/10/25/50 MB…) for
  chat apps with upload limits. Tick several clips and click **Merge** to join them into one.
- **Storage limit:** optionally delete the oldest clips past N GB (favorites
  are kept).
- Desktop notifications, launch at login, start minimized.
- **CLI control:** `nimbleclips save`, `nimbleclips save 300`, `nimbleclips screenshot`,
  `nimbleclips record`, `nimbleclips mute-mic`. Bind these in any desktop environment.

Everything is local: nothing is uploaded anywhere.

## Requirements

### Linux

| Needed | Why | Install |
| --- | --- | --- |
| [gpu-screen-recorder](https://git.dec05eba.com/gpu-screen-recorder/about/) | Screen capture on X11 **and Wayland** with any GPU | Arch: `pacman -S gpu-screen-recorder`. Other distros: see its page (the *native* package, not the Flatpak) |
| ffmpeg | Thumbnails, playback, trimming, compressing | `ffmpeg` from your distro |

Sound in the built-in player uses `pacat`, `pw-cat` or `aplay`, whichever is installed.

Without gpu-screen-recorder, NimbleClips falls back to ffmpeg, which only works on X11.

### Windows

- Windows 10 or 11

Download **`nimbleclips-windows-x86_64-setup.exe`** from the releases page and run it. It
includes ffmpeg, so there is nothing else to install. The installer isn't code-signed, so
Windows may show "Windows protected your PC": click **More info**, then **Run anyway**.

Prefer not to install? The `.zip` has the same files; extract it and run `nimbleclips.exe`.

The bundled ffmpeg is the [gyan.dev essentials build](https://www.gyan.dev/ffmpeg/builds/),
licensed under the GPL v3 (see `ffmpeg-LICENSE.txt` in the install folder).

On Windows, NimbleClips captures the screen with ffmpeg's Desktop Duplication grabber,
and captures system audio and the microphone itself via WASAPI.

## Installing on Linux

**Any distro:** download `nimbleclips-x86_64.AppImage` from the releases page, make it
executable (`chmod +x nimbleclips-x86_64.AppImage`) and run it. Keep it somewhere permanent:
start-at-login and keybinds point at the file. You still need ffmpeg and gpu-screen-recorder
from your distro.

**Arch, CachyOS, EndeavourOS:** `packaging/aur` builds a proper package from a published release:

```sh
git clone https://github.com/nimblebrisk/nimbleclips && cd nimbleclips/packaging/aur && makepkg -si
```

**By hand:** download `nimbleclips-linux-x86_64.tar.gz`, extract it, and either run
`./nimbleclips` directly or install it system-wide:

```sh
sudo sh install.sh              # remove again with: sudo sh install.sh --uninstall
```

To see what's missing on your system, run `nimbleclips doctor` or open Settings → Setup check.
gpu-screen-recorder from Flathub works too:
`flatpak install flathub com.dec05eba.gpu_screen_recorder`.

The release binary needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 or later).

## Hotkeys on Linux Wayland

NimbleClips tries these in order:

1. **Your desktop's shortcut portal** (KDE Plasma, GNOME 48 or later, and other desktops that
   implement `GlobalShortcuts`). Your desktop may ask you to approve the keys. It only tells
   NimbleClips when those shortcuts are pressed. NimbleClips adds a desktop entry for itself
   in `~/.local/share/applications`, which the portal requires. No administrator rights needed.
2. **Reading the keyboard directly**, if your user already has access to input devices.
3. **Manual setup**, on desktops without a working portal (often niri, Sway, Hyprland).
   Open Settings → Hotkeys → *Other ways to set up hotkeys*:
   - **Copy keybinds** gives you ready-made lines for your desktop, running `nimbleclips save`
     and friends.
   - **Allow keyboard access** asks for your password once and adds a udev rule
     (`/etc/udev/rules.d/70-nimbleclips-input.rules`). It works on any systemd desktop, but it
     means any program you run could read your key presses. The same page removes it.

Mouse side buttons can't be portal shortcuts, so they need option 2 or keyboard access.
With the portal, changing a key in NimbleClips asks your desktop again. Keys you change in the
desktop's own shortcut settings are remembered.

On X11 and Windows, hotkeys work out of the box.

## Building

```sh
cargo build --release
# binary: target/release/nimbleclips (Linux) or target\release\nimbleclips.exe (Windows)
```

Rust 1.85 or newer. On Linux, you can install it for your user with:

```sh
install -Dm755 target/release/nimbleclips ~/.local/bin/nimbleclips
```

Pushing a tag like `v0.1.0` to GitHub makes the included workflow build Linux and
Windows binaries and attach them to a release.

## Where things are

| | Linux | Windows |
| --- | --- | --- |
| Settings | `~/.config/nimbleclips/config.toml` | `%APPDATA%\nimbleclips\config.toml` |
| Clips (default) | `~/Videos/NimbleClips` | `Videos\NimbleClips` |
| Library data | `~/.local/share/nimbleclips` | `%LOCALAPPDATA%\nimbleclips` |
| Thumbnails | `~/.cache/nimbleclips` | `%LOCALAPPDATA%\nimbleclips` |

## Troubleshooting

- **The Log tab** shows NimbleClips's messages and the capture process's output. Start there.
- **"Wayland needs gpu-screen-recorder"**: install it (see above).
- **A screen-share dialog appears on start (Wayland):** that's the portal capture mode.
  Pick a monitor in Settings → Capture to avoid it. Monitor capture needs
  gpu-screen-recorder's `gsr-kms-server` helper, which its package sets up.
- **Windows: black video in fullscreen games:** try Settings → Capture method → GDI,
  or run the game in borderless windowed mode.
- **Choppy clips:** lower the frame rate or resolution, or pick a GPU encoder
  instead of a CPU one.

## License

NimbleClips is free software under the [GNU General Public License, version 3](LICENSE)
(GPL-3.0-only). It comes with no warranty. The Windows downloads also include
[ffmpeg](https://ffmpeg.org), under its own GPL license (see `ffmpeg-LICENSE.txt`).
