// No console window for the GUI on Windows (release builds).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod access;
mod app;
#[cfg(windows)]
mod appid;
mod appinfo;
mod config;
mod diag;
mod engine;
mod hotkey;
mod ipc;
#[cfg(target_os = "linux")]
mod keybinds;
mod library;
#[cfg(target_os = "linux")]
mod portal;
mod recorder;
mod theme;
mod util;

use std::sync::Arc;

const USAGE: &str = "\
NimbleClips: replay-buffer game and desktop clipping

USAGE:
    nimbleclips                 open the app (starts the replay buffer)
    nimbleclips --minimized     open the app minimized
    nimbleclips save [SECONDS]  save a clip from the running app (default length if omitted)
    nimbleclips screenshot      take a screenshot
    nimbleclips record          start or stop a full recording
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
    let shared = Arc::new(engine::Shared::new(config));
    let engine = engine::spawn(shared.clone(), rx);

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("NimbleClips")
            .with_app_id("io.github.nimblebrisk.nimbleclips")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([820.0, 520.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "NimbleClips",
        options,
        Box::new(move |cc| Ok(Box::new(app::NimbleClipsApp::new(cc, shared, tx, engine, minimized)))),
    );
    if let Err(e) = result {
        eprintln!("could not open the window: {e}");
        std::process::exit(1);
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
