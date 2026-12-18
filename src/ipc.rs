//! Local control channel: `nimbleclips save 30`, `nimbleclips screenshot`, `nimbleclips record`,
//! and bringing an already-running window to the front.
//!
//! Unix: a socket in $XDG_RUNTIME_DIR (only our user can reach it).
//! Windows: a loopback TCP port plus a random token stored in our local app data.

use crate::engine::Cmd;
use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::Sender;
use std::time::Duration;

pub fn parse(line: &str) -> Option<Cmd> {
    let mut words = line.split_whitespace();
    match words.next()? {
        "save" | "clip" => Some(Cmd::SaveClip(words.next().and_then(|s| s.parse().ok()).unwrap_or(0))),
        "screenshot" => Some(Cmd::Screenshot),
        "record" => Some(Cmd::ToggleRecording),
        "mute-mic" | "mic" => Some(Cmd::ToggleMic),
        "show" => Some(Cmd::Show),
        "ping" => Some(Cmd::Ping),
        _ => None,
    }
}

fn serve<S: std::io::Read + Write>(stream: S, tx: &Sender<Cmd>, token: Option<&str>) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut body = line.trim();
    if let Some(t) = token {
        match body.split_once(' ') {
            Some((given, rest)) if given == t => body = rest,
            _ => return,
        }
    }
    let reply = match parse(body) {
        Some(Cmd::Ping) => "ok\n",
        Some(cmd) => {
            let _ = tx.send(cmd);
            "ok\n"
        }
        None => "unknown command\n",
    };
    let _ = reader.get_mut().write_all(reply.as_bytes());
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    fn path() -> PathBuf {
        match dirs::runtime_dir() {
            Some(d) => d.join("nimbleclips.sock"),
            None => std::env::temp_dir().join(format!("nimbleclips-{}.sock", unsafe { libc::getuid() })),
        }
    }

    pub fn start_server(tx: Sender<Cmd>) -> Result<()> {
        let p = path();
        if UnixStream::connect(&p).is_ok() {
            bail!("already running");
        }
        let _ = std::fs::remove_file(&p);
        let listener = UnixListener::bind(&p).with_context(|| format!("binding {}", p.display()))?;
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                serve(stream, &tx, None);
            }
        });
        Ok(())
    }

    pub fn send(line: &str) -> Result<String> {
        let mut s = UnixStream::connect(path()).context("NimbleClips is not running")?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.write_all(format!("{line}\n").as_bytes())?;
        let mut reply = String::new();
        BufReader::new(s).read_line(&mut reply)?;
        Ok(reply.trim().to_string())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn file() -> std::path::PathBuf {
        crate::util::data_dir().join("ipc.txt")
    }

    pub fn start_server(tx: Sender<Cmd>) -> Result<()> {
        if send("ping").is_ok() {
            bail!("already running");
        }
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let token = {
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos());
            h.write_u32(std::process::id());
            format!("{:016x}", h.finish())
        };
        std::fs::write(file(), format!("{port} {token}"))?;
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                serve(stream, &tx, Some(&token));
            }
        });
        Ok(())
    }

    pub fn send(line: &str) -> Result<String> {
        let info = std::fs::read_to_string(file()).context("NimbleClips is not running")?;
        let (port, token) = info.trim().split_once(' ').context("bad ipc file")?;
        let addr = format!("127.0.0.1:{port}").parse()?;
        let mut s =
            TcpStream::connect_timeout(&addr, Duration::from_millis(500)).context("NimbleClips is not running")?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.write_all(format!("{token} {line}\n").as_bytes())?;
        let mut reply = String::new();
        BufReader::new(s).read_line(&mut reply)?;
        Ok(reply.trim().to_string())
    }
}

pub use imp::{send, start_server};
