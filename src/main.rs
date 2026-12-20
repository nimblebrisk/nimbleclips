// No console window for the GUI on Windows (release builds).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod access;
mod app;
#[cfg(windows)]
mod appid;
mod appinfo;
mod catbox;
mod config;
mod diag;
mod engine;
mod hotkey;
mod ipc;
#[cfg(target_os = "linux")]
mod keybinds;
mod library;
mod player;
#[cfg(target_os = "linux")]
mod portal;
mod recorder;
mod sound;
mod theme;
mod timeline;
mod tray;
mod update;
mod util;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const USAGE: &str = "\
NimbleClips: replay-buffer game and desktop clipping

USAGE:
    nimbleclips                 open the app (starts the replay buffer)
    nimbleclips --minimized     open the app minimized
    nimbleclips save [SECONDS]  save a clip from the running app (default length if omitted)
    nimbleclips screenshot      take a screenshot
    nimbleclips record          start or stop a full recording
    nimbleclips mute-mic        mute or unmute the microphone
    nimbleclips show            bring the window to the front
    nimbleclips doctor          check that everything needed is installed

The commands talk to the running app, so they can be bound to keys in any
desktop environment or Wayland compositor.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("save" | "clip" | "screenshot" | "record" | "show") => {
            attach_console();
            match ipc::send(&args.join(" ")) {
                Ok(reply) if reply == "ok" => {}
                Ok(reply) => {
                    eprintln!("{reply}");
                    std::process::exit(1);
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some("doctor") => {
            attach_console();
            std::process::exit(if diag::print_report() { 0 } else { 1 });
        }
        Some("-h" | "--help" | "help") => {
            attach_console();
            println!("{USAGE}");
            return;
        }
        Some("-V" | "--version") => {
            attach_console();
            println!("nimbleclips {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        _ => {}
    }
    let minimized = args.iter().any(|a| a == "--minimized");
    #[cfg(windows)]
    appid::register();

    let (tx, rx) = std::sync::mpsc::channel();
    if let Err(e) = ipc::start_server(tx.clone()) {
        if e.to_string().contains("already running") {
            // One instance only: bring the existing window forward instead.
            let _ = ipc::send("show");
            return;
        }
        eprintln!("control socket unavailable ({e:#}); `nimbleclips save` won't work this session");
    }

    let config = config::Config::load();
    let shared = Arc::new(engine::Shared::new(config.clone()));
    let engine = engine::spawn(shared.clone(), rx);

    // These belong to the program, not the window, so they keep working when it is closed.
    let hotkeys = Rc::new(RefCell::new(hotkey::Hotkeys::start(tx.clone(), &config.hotkeys)));
    shared.log(hotkeys.borrow().status());
    let tray = tray::Tray::start(&shared, &tx).map(Rc::new);
    update::start(shared.clone());
    #[cfg(target_os = "linux")]
    portal_icon();

    // With a tray, "minimized" means no window at all; without one the window opens minimized.
    let quiet_start = minimized || config.start_minimized;
    let mut open = tray.is_none() || !quiet_start;
    let mut first = true;
    let (icon_rgba, icon_w, icon_h) = tray::icon_rgba();
    let icon = Arc::new(eframe::egui::IconData { rgba: icon_rgba, width: icon_w, height: icon_h });
    loop {
        if open {
            shared.open_requested.store(false, Ordering::Relaxed);
            let options = eframe::NativeOptions {
                viewport: eframe::egui::ViewportBuilder::default()
                    .with_title("NimbleClips")
                    .with_app_id("io.github.nimblebrisk.nimbleclips")
                    .with_icon(icon.clone())
                    .with_inner_size([1180.0, 760.0])
                    .with_min_inner_size([640.0, 480.0]),
                ..Default::default()
            };
            let (win_shared, win_tx, win_hotkeys, win_tray) =
                (shared.clone(), tx.clone(), hotkeys.clone(), tray.clone());
            let start_minimized = first && quiet_start && win_tray.is_none();
            let result = eframe::run_native(
                "NimbleClips",
                options,
                Box::new(move |cc| {
                    Ok(Box::new(app::NimbleClipsApp::new(
                        cc,
                        win_shared,
                        win_tx,
                        win_hotkeys,
                        win_tray,
                        start_minimized,
                    )))
                }),
            );
            first = false;
            if let Err(e) = result {
                eprintln!("could not open the window: {e}");
                break;
            }
            // Closed for good unless it went to the tray.
            if shared.quit.load(Ordering::Relaxed) || !shared.to_tray.swap(false, Ordering::Relaxed) {
                break;
            }
        }
        // No window: wait for someone to ask for one.
        let mut next_refresh = Instant::now();
        loop {
            if shared.quit.load(Ordering::Relaxed) || engine.is_finished() {
                open = false;
                break;
            }
            if shared.open_requested.swap(false, Ordering::Relaxed) {
                open = true;
                break;
            }
            if let Some(t) = &tray
                && next_refresh <= Instant::now()
            {
                t.refresh(&shared);
                next_refresh = Instant::now() + Duration::from_secs(1);
            }
            wait_for_messages(Duration::from_millis(100));
        }
        if !open {
            break;
        }
    }
    let _ = tx.send(engine::Cmd::Quit);
    let _ = engine.join();
    drop(tray);
    drop(hotkeys);
}

/// Windows delivers hotkeys and tray clicks as window messages, which only get handled
/// while something pumps them.
#[cfg(windows)]
fn wait_for_messages(timeout: Duration) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage,
    };
    unsafe {
        MsgWaitForMultipleObjects(0, std::ptr::null(), 0, timeout.as_millis() as u32, QS_ALLINPUT);
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
fn wait_for_messages(timeout: Duration) {
    std::thread::sleep(timeout);
}

/// Put the icon where menus, panels and notifications look for it.
#[cfg(target_os = "linux")]
fn portal_icon() {
    if let Some(dir) = dirs::data_dir() {
        let file = dir.join("icons/hicolor/256x256/apps/io.github.nimblebrisk.nimbleclips.png");
        if !file.exists() {
            let _ = std::fs::create_dir_all(file.parent().unwrap());
            let _ = std::fs::write(&file, include_bytes!("../assets/icon.png"));
        }
    }
}

/// Let `nimbleclips save` print errors when run from a terminal on Windows
/// (the release build is a GUI program without its own console).
fn attach_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
