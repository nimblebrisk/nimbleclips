# NimbleClips: notes for AI agents

A lightweight replay-buffer game and desktop clipper in Rust (eframe/egui), for Linux and
Windows. It is distributed publicly, so it has to work on desktops and hardware other than
the developer's. User-facing behaviour is described in [README.md](README.md).

If `AGENTS.local.md` exists, read it too: it holds the maintainer's working preferences.

## Layout

| Path | What is there |
| --- | --- |
| `src/main.rs` | Entry point, CLI commands, window lifecycle |
| `src/app.rs` | The whole window: library grid, clip editor, settings pages, log (large) |
| `src/theme.rs` | Shared colours, responsive menu buttons, masthead, and accent picker |
| `src/timeline.rs` | Waveform timeline with trim handles |
| `src/player.rs` | In-app playback through ffmpeg pipes |
| `src/engine.rs` | Background thread that owns capture and runs commands |
| `src/recorder/` | Capture: `gsr.rs` (gpu-screen-recorder), `ffmpeg.rs` (Windows, X11), `game.rs` (game-only), `tracks.rs` (audio track plan), `wasapi*.rs` (Windows audio) |
| `src/sound.rs` | Clip playback, notification sound import and trim |
| `src/library.rs` | Files, metadata, storage limit, trim and compress jobs |
| `src/config.rs` | Settings (TOML), including per-game profiles |
| `src/hotkey.rs`, `portal.rs`, `access.rs`, `keybinds.rs` | Global hotkeys and their fallbacks |
| `packaging/` | Linux install script, AppImage, Arch package, Windows installer |
| `.github/workflows/release.yml` | Builds both platforms; a `v*` tag makes a draft release |
| `tests/mock_portal.py` | Stand-in shortcuts portal for manual testing |

## Build and test

```sh
# Scratch folders: some tests load and save the library file in the data directory.
T=$(mktemp -d); XDG_DATA_HOME=$T XDG_CONFIG_HOME=$T XDG_CACHE_HOME=$T cargo test
cargo build --release
```

Formatting is `rustfmt` with `rustfmt.toml`. Tests that need ffmpeg skip without it.

**Windows code is not compiled on Linux.** Anything under `cfg(windows)` is only checked by
CI. Push the branch, then run the workflow on it (this builds and tests without releasing):

```sh
gh workflow run release.yml --ref <branch>
```

A Linux CI job can fail on a package mirror or container registry outage; rerun it.

## Menus and theme

The UI uses a neon dark theme in `src/theme.rs`. Colours are mostly constants
(`BG`, `BAR`, `CARD`, `ACCENT`, …) and `theme::accent(ui)` returns the user's
personalised accent colour, stored in egui context memory under the key
`nimbleclips_theme`. Install it from config at startup with `theme::apply()` /
`theme::set_theme()`.

The saved RGB is `Config::accent_color` (`[u8; 3]`). The picker previews edits
right away. Apply saves them, and Discard restores the saved colour. Keep
`accent_color` excluded from capture-only comparisons by normalising it in
`capture_settings_changed` in `app.rs`. Opening the picker preserves the saved
colour, including dark and partially saturated colours.

`theme::MenuButton` drives the main tabs, navigation rows and primary actions.
Its hover highlight uses a small mesh clipped to the button's bevel. Only the
hovered button builds that mesh. Keep the focus outline and the egui click
response so keyboard activation still works. Other shared widgets include
`theme::section()`, `theme::switch_row()`, `theme::segmented()`,
`theme::primary(text)`, and `theme::color_wheel(ui, colour)`.

The main tabs stay visible while library filters and settings pages adapt to
the available space. Short windows use a Capture menu for the replay switch
and capture actions. The General page stacks size, hue and brightness in the
Appearance card, and places Behaviour and Window beside it when there is room.
The clip editor uses the full content width when a split view would be cramped.
Library counts and game lists are rebuilt on rescan, and filtered entries are
cached across redraws.

When changing the menus, try a wide window, a portrait window, and the
640 × 480 minimum at 250% zoom. Check Tab and Enter navigation, the compact
menus, search, the full-width editor, and accent Apply and Discard.

## Running a test copy

The maintainer or user may have NimbleClips running. A second launch only shows that copy's
window, and `nimbleclips save` and friends act on it. A test copy also shares its settings and
library unless isolated:

- set `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` and `XDG_RUNTIME_DIR` to scratch
  folders (on Wayland, then give `WAYLAND_DISPLAY` as an absolute path);
- in its `config.toml`: `start_buffer_on_launch = false`, `hotkeys = []`,
  `notifications = false`, `check_updates = false`, `close_to_tray = false`;
- stop only the process you started, by its process id. `pgrep -x nimbleclips` misses
  copies with longer file names, so use `pgrep -af nimbleclips`.

To replace a binary that is running, copy to a temporary name and `mv` it into place.

## Things that have gone wrong before

- **Nothing slow per frame.** Spawning a process while drawing (`nvidia-smi` checks) once
  made the settings pages lag badly. Gather such facts on a background thread.
- **egui panels grow to fit their contents.** The editor is drawn in a child `Ui` to stop
  the side panel widening itself forever. Keep that.
- **Fonts:** arrows and symbols such as a star render as boxes. Use words.
- **Closing to the tray destroys the window** and `main` opens a new one later; Wayland
  cannot hide windows. State that must survive lives outside the app struct.
- **AppImage:** use `util::own_exe()`, not `current_exe()`, for any path that gets saved
  (autostart, desktop entry, keybind commands).
- **Windows holds open files.** Stop the player before renaming, moving or deleting a clip.
- **Binary size matters.** `ureq` uses `ring`; its default TLS backend added about 4 MB.
- **Neon glows must be painted inside the widget's own clip rect** (shrink the rect
  first) or they get cut off at panel edges; `theme::neon_glow` handles this, so
  call it with a shrunken rect rather than painting outside the widget bounds.
- **New settings** must be considered in `capture_settings_changed` (`app.rs`), or changing
  them restarts the replay buffer.

## Releasing

1. Set the version in `Cargo.toml` and build once so `Cargo.lock` follows.
2. Merge into `master`, then push an annotated tag `vX.Y.Z`. A suffix (`v0.8.0-beta.1`)
   marks a pre-release.
3. CI creates a **draft**. Title it with the tag only, without the app name, and write notes.
4. Verify that the draft points at the intended commit and has the Linux tarball
   and AppImage plus the Windows installer and ZIP. The maintainer reviews and
   publishes the draft. Leave it unpublished during agent work.
5. After it is public, run `sh packaging/aur/update.sh X.Y.Z` and commit the result.

For a rebuild of an unpublished draft, test the revised commit with a workflow
run on its branch first. Check the remote tag and draft status before moving the
tag. Verify the draft again after the tag-triggered workflow refreshes its files.

## Included in v1.0.0

- Custom notification sound: import mp3/wav/ogg/m4a/flac, trim to ≤5 s with fade-out (Settings → Sounds).
- Zoomable, pannable clip timelines and waveform trimmers (whole clip, 5/10/30/60 s presets).
- Redesigned Library, Settings and Log with pointer-reactive buttons, responsive tabs and filters,
  and a compact Appearance card with a personalisable accent colour wheel (Settings → General).
- Mic mute/push-to-talk, noise suppression, GIF export, clip merging.

## Not done, or worth knowing

- The Arch package is in the repository but not submitted to the AUR.
- No Flatpak: its sandbox complicates screen capture and hotkeys.
- The Windows installer is not code-signed.
- Per-game frame rate, quality and resolution work only with Windows game-only capture;
  elsewhere a game profile changes the clip length.
- Ideas discussed but not built: vertical crop, posting to a Discord webhook (must be opt-in).
