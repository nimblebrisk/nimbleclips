//! Small helpers: locating tools, running ffmpeg, paths, formatting.

use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

fn clipboard() -> anyhow::Result<std::sync::MutexGuard<'static, Option<arboard::Clipboard>>> {
    use anyhow::Context;
    let mut guard = CLIPBOARD.lock().unwrap();
    if guard.is_none() {
        *guard = Some(arboard::Clipboard::new().context("this desktop has no clipboard NimbleClips can use")?);
    }
    Ok(guard)
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("nimbleclips")
}

pub fn data_dir() -> PathBuf {
    let d = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("nimbleclips");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn cache_dir() -> PathBuf {
    let d = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("nimbleclips");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Scratch space for the replay buffer. Prefers RAM-backed storage when asked.
pub fn buffer_dir(in_ram: bool) -> PathBuf {
    let base = if in_ram { dirs::runtime_dir().unwrap_or_else(std::env::temp_dir) } else { cache_dir() };
    base.join("nimbleclips-buffer")
}

/// Path of an external tool. A copy next to our own executable wins, so the
/// Windows build can ship with ffmpeg.exe in the same folder.
pub fn tool(name: &str) -> PathBuf {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        let p = dir.join(&file);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(file)
}

/// A `Command` for an external tool that never flashes a console window on Windows.
pub fn command(name: &str) -> Command {
    let mut c = Command::new(tool(name));
    no_window(&mut c);
    c
}

pub fn no_window(_c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        _c.creation_flags(CREATE_NO_WINDOW);
    }
}

pub fn has_tool(name: &str, version_flag: &str) -> bool {
    command(name)
        .arg(version_flag)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Run a command to completion, returning stdout. On failure the error carries
/// the last lines of stderr, which is where ffmpeg explains itself.
pub fn run(mut cmd: Command) -> Result<String> {
    let out = cmd.stdin(Stdio::null()).output().with_context(|| format!("could not start {:?}", cmd.get_program()))?;
    if !out.status.success() {
        bail!("{} failed: {}", cmd.get_program().to_string_lossy(), tail_text(&out.stderr, 6));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn ffmpeg(args: &[&str]) -> Result<()> {
    let mut c = command("ffmpeg");
    c.args(["-hide_banner", "-loglevel", "error", "-y"]).args(args);
    run(c).map(|_| ())
}

fn tail_text(bytes: &[u8], lines: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let v: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    v[v.len().saturating_sub(lines)..].join("\n")
}

/// Kill the child if we die (Linux), or tie it to a job object that is closed
/// with our process (Windows), so an encoder never keeps running orphaned.
pub fn die_with_parent(_cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        _cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

#[cfg(windows)]
pub fn attach_to_job(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::*;
    static JOB: OnceLock<usize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        job as usize
    });
    unsafe {
        AssignProcessToJobObject(job as _, child.as_raw_handle() as _);
    }
}

#[cfg(not(windows))]
pub fn attach_to_job(_child: &Child) {}

pub type Tail = Arc<Mutex<VecDeque<String>>>;

/// Drain a child's output on a thread (a full pipe would stall it) and keep the last lines.
pub fn keep_tail<R: Read + Send + 'static>(reader: R, tail: Tail) {
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            let mut t = tail.lock().unwrap();
            if t.len() >= 200 {
                t.pop_front();
            }
            t.push_back(line);
        }
    });
}

pub fn tail_string(tail: &Tail, n: usize) -> String {
    let t = tail.lock().unwrap();
    let skip = t.len().saturating_sub(n);
    t.iter().skip(skip).cloned().collect::<Vec<_>>().join("\n")
}

#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    pub duration: f64,
    pub audio_streams: usize,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// Read duration, size and audio track count from `ffmpeg -i` (no ffprobe needed).
pub fn probe(path: &Path) -> Result<MediaInfo> {
    let out = command("ffmpeg")
        .args(["-hide_banner", "-i"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .context("could not run ffmpeg")?;
    let text = String::from_utf8_lossy(&out.stderr);
    let mut info = MediaInfo::default();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Duration: ") {
            let ts = rest.split(',').next().unwrap_or("");
            info.duration = parse_hms(ts).unwrap_or(0.0);
        } else if line.starts_with("Stream #") {
            if line.contains("Audio:") {
                info.audio_streams += 1;
            } else if line.contains("Video:") && info.width == 0 {
                for part in line.split([',', ' ']) {
                    if let Some((w, h)) = part.split_once('x')
                        && let (Ok(w), Ok(h)) = (w.parse(), h.parse())
                    {
                        info.width = w;
                        info.height = h;
                        break;
                    }
                }
                if let Some(rate) = line.split(',').find_map(|p| p.trim().strip_suffix(" fps")) {
                    info.fps = rate.trim().parse().unwrap_or(0.0);
                }
            }
        }
    }
    if info.width == 0 && info.duration == 0.0 {
        bail!("not a readable media file");
    }
    Ok(info)
}

fn parse_hms(s: &str) -> Option<f64> {
    let mut parts = s.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// Write the last frame of a video to an image file.
pub fn last_frame(video: &Path, out: &Path) -> Result<()> {
    let v = video.to_string_lossy();
    let o = out.to_string_lossy();
    // -update 1 keeps overwriting the image, so the final frame is what remains.
    ffmpeg(&["-sseof", "-3", "-i", &v, "-update", "1", "-q:v", "2", &o])
        .or_else(|_| ffmpeg(&["-i", &v, "-update", "1", "-q:v", "2", &o]))
}

/// Write one frame at `t` seconds, scaled to `width`, to a JPEG.
pub fn frame_at(video: &Path, t: f64, width: u32, out: &Path) -> Result<()> {
    let t = format!("{:.3}", t.max(0.0));
    let scale = format!("scale={width}:-2");
    ffmpeg(&[
        "-ss",
        &t,
        "-i",
        &video.to_string_lossy(),
        "-frames:v",
        "1",
        "-vf",
        &scale,
        "-q:v",
        "4",
        &out.to_string_lossy(),
    ])
}

pub fn decode_image(path: &Path) -> Result<eframe::egui::ColorImage> {
    let img = image::open(path)?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Ok(eframe::egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

/// Make a string safe as a file or folder name on every OS.
pub fn sanitize(name: &str) -> String {
    let cleaned: String =
        name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    let mut s: String = trimmed.chars().take(60).collect();
    if s.is_empty() {
        s = "Clip".into();
    }
    s
}

pub fn timestamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H-%M-%S").to_string()
}

/// `dir/stem.ext`, or `dir/stem (2).ext` and so on if that already exists.
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    p
}

/// Rename, falling back to copy + delete across filesystems.
pub fn move_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::rename(from, to).is_err() {
        std::fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
        std::fs::remove_file(from)?;
    }
    Ok(())
}

pub fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

pub fn fmt_duration(secs: f64) -> String {
    let s = secs.max(0.0);
    let m = (s / 60.0).floor();
    format!("{}:{:04.1}", m as u64, s - m * 60.0)
}

/// Open a file or folder with the system's default application.
pub fn open_path(p: &Path) {
    #[cfg(target_os = "windows")]
    let r = Command::new("explorer").arg(p).spawn();
    #[cfg(target_os = "macos")]
    let r = Command::new("open").arg(p).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = Command::new("xdg-open").arg(p).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Err(e) = r {
        eprintln!("could not open {}: {e}", p.display());
    }
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) {
    #[cfg(target_os = "windows")]
    let r = Command::new("explorer").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = Command::new("xdg-open").arg(url).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    #[cfg(target_os = "macos")]
    let r = Command::new("open").arg(url).spawn();
    if let Err(e) = r {
        eprintln!("could not open {url}: {e}");
    }
}

/// Show a file in the file manager (selected, where the platform supports that).
pub fn reveal(p: &Path) {
    #[cfg(target_os = "windows")]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(p);
        let _ = Command::new("explorer").arg(arg).spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(dir) = p.parent() {
            open_path(dir);
        }
    }
}

/// The file that starts this program again. Inside an AppImage that is the image
/// itself: the running binary sits on a temporary mount that disappears on exit.
pub fn own_exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(appimage_of(&exe, std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR")).unwrap_or(exe))
}

/// The variables are inherited by anything an AppImage starts, so they only count
/// when the running binary really is inside that image.
fn appimage_of(exe: &Path, image: Option<std::ffi::OsString>, mount: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let (image, mount) = (image?, mount.filter(|m| !m.is_empty())?);
    exe.starts_with(mount).then(|| image.into())
}

/// Register or remove the app from login startup.
pub fn set_autostart(enabled: bool) -> Result<()> {
    let exe = own_exe()?;
    #[cfg(target_os = "windows")]
    {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let mut c = Command::new("reg");
        no_window(&mut c);
        if enabled {
            let value = format!("\"{}\" --minimized", exe.display());
            c.args(["add", key, "/v", "NimbleClips", "/t", "REG_SZ", "/d", &value, "/f"]);
        } else {
            c.args(["delete", key, "/v", "NimbleClips", "/f"]);
        }
        let _ = c.output()?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let file = dirs::config_dir().context("no config directory")?.join("autostart").join("nimbleclips.desktop");
        if enabled {
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(
                &file,
                format!(
                    "[Desktop Entry]\nType=Application\nName=NimbleClips\nComment=Game and desktop clipping\nExec=\"{}\" --minimized\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
                    exe.display()
                ),
            )?;
        } else if file.exists() {
            std::fs::remove_file(file)?;
        }
    }
    Ok(())
}

pub fn notify(summary: &str, body: &str) {
    let (summary, body) = (summary.to_string(), body.to_string());
    std::thread::spawn(move || {
        let mut n = notify_rust::Notification::new();
        n.appname("NimbleClips").summary(&summary).body(&body).timeout(notify_rust::Timeout::Milliseconds(4000));
        #[cfg(not(windows))]
        n.icon("io.github.nimblebrisk.nimbleclips");
        #[cfg(windows)]
        n.app_id(crate::appid::ID);
        let _ = n.show();
    });
}

/// Bytes free for this user on the drive holding `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let mut dir = Some(path);
    while let Some(d) = dir {
        if d.exists() {
            return free_space_of(d);
        }
        dir = d.parent();
    }
    None
}

#[cfg(unix)]
fn free_space_of(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(windows)]
fn free_space_of(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    (unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0)
        .then_some(free)
}

/// Put a file on the clipboard, so pasting it into a chat attaches it.
pub fn copy_file_to_clipboard(path: &Path) -> anyhow::Result<()> {
    use anyhow::Context;
    // Kept for the life of the program: on Linux the clipboard owner has to stay around
    // to hand the file over when somebody pastes.
    let mut guard = clipboard()?;
    guard.as_mut().unwrap().set().file_list(&[path]).context("this desktop doesn't allow copying files")
}

/// Put plain text on the clipboard, keeping the clipboard owner alive on Linux.
pub fn copy_text_to_clipboard(text: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    let mut guard = clipboard()?;
    guard.as_mut().unwrap().set_text(text).context("could not put the link on the clipboard")
}

pub fn is_wayland() -> bool {
    cfg!(target_os = "linux")
        && (std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s == "wayland"))
}

pub fn kill_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod appimage_tests {
    use super::*;

    #[test]
    fn appimage_is_named_only_from_inside_it() {
        let image = || Some("/home/x/NimbleClips.AppImage".into());
        let mount = || Some("/tmp/.mount_abc".into());
        let inside = Path::new("/tmp/.mount_abc/usr/bin/nimbleclips");
        assert_eq!(appimage_of(inside, image(), mount()), Some("/home/x/NimbleClips.AppImage".into()));
        // Installed normally, but started from a terminal that is itself an AppImage.
        assert_eq!(appimage_of(Path::new("/usr/bin/nimbleclips"), image(), mount()), None);
        assert_eq!(appimage_of(inside, None, None), None);
    }
}
