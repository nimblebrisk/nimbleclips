//! Per-app audio on Windows: WASAPI "process loopback" (Windows 10 version 2004 or newer).
//!
//! A process loopback stream captures one process and its children, or everything
//! except them. Apps are matched by program name, such as "Discord".

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::{CreateEventW, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Interface, PCWSTR, Ref, Result, implement};

const RATE: u32 = 48_000;

fn init_com() {
    // Fails harmlessly if this thread already set up COM another way.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}

// ---------------------------------------------------------------- processes

struct Proc {
    parent: u32,
    /// Program name without ".exe".
    name: String,
}

fn processes() -> HashMap<u32, Proc> {
    let mut out = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let mut name = String::from_utf16_lossy(&e.szExeFile[..len]);
            if name.to_ascii_lowercase().ends_with(".exe") {
                name.truncate(name.len() - 4);
            }
            out.insert(e.th32ProcessID, Proc { parent: e.th32ParentProcessID, name });
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Processes that currently hold an audio session on any output device.
fn session_pids() -> Result<Vec<u32>> {
    init_com();
    let mut out = Vec::new();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let list = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..list.GetCount()? {
            let manager: IAudioSessionManager2 = list.Item(d)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for i in 0..sessions.GetCount()? {
                let Ok(control) = sessions.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else {
                    continue;
                };
                match control.GetProcessId() {
                    Ok(pid) if pid != 0 && !out.contains(&pid) => out.push(pid),
                    _ => {}
                }
            }
        }
    }
    Ok(out)
}

/// The topmost ancestor with the same program name: browsers and chat apps play
/// sound from helper processes.
fn root_of(mut pid: u32, procs: &HashMap<u32, Proc>) -> u32 {
    for _ in 0..32 {
        let Some(p) = procs.get(&pid) else { break };
        match procs.get(&p.parent) {
            Some(parent) if parent.name.eq_ignore_ascii_case(&p.name) => pid = p.parent,
            _ => break,
        }
    }
    pid
}

/// Program names of the apps that are using audio right now.
pub fn audio_apps() -> Vec<String> {
    let procs = processes();
    let mut names: Vec<String> = Vec::new();
    for pid in session_pids().unwrap_or_default() {
        if let Some(p) = procs.get(&pid) {
            if pid != std::process::id() && !names.iter().any(|n| n.eq_ignore_ascii_case(&p.name)) {
                names.push(p.name.clone());
            }
        }
    }
    names.sort_by_key(|n| n.to_ascii_lowercase());
    names
}

/// The process to capture for an app, if it is running.
pub fn find_app(name: &str) -> Option<u32> {
    let procs = processes();
    let matches = |pid: &u32| procs.get(pid).is_some_and(|p| p.name.eq_ignore_ascii_case(name));
    let playing = session_pids().unwrap_or_default().into_iter().find(matches);
    let any = || procs.keys().copied().filter(matches).map(|p| root_of(p, &procs)).min();
    playing.map(|p| root_of(p, &procs)).or_else(any)
}

/// Apps using audio that are not in `selected`. Parents of a selected app are left out,
/// because capturing them would capture that app as well.
pub fn other_apps(selected: &[String]) -> Vec<String> {
    let procs = processes();
    let is_selected = |name: &str| selected.iter().any(|s| s.eq_ignore_ascii_case(name));
    let mut parents = Vec::new();
    for p in procs.values().filter(|p| is_selected(&p.name)) {
        let mut up = p.parent;
        for _ in 0..32 {
            let Some(q) = procs.get(&up) else { break };
            parents.push(q.name.to_ascii_lowercase());
            up = q.parent;
        }
    }
    audio_apps().into_iter().filter(|n| !is_selected(n) && !parents.contains(&n.to_ascii_lowercase())).collect()
}

// ---------------------------------------------------------------- capture

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

fn activate(pid: u32, include: bool) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: if include {
                    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                } else {
                    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                },
            },
        },
    };
    // Not dropped: the blob points at `params` on the stack, which must not be freed.
    let mut prop = ManuallyDrop::new(PROPVARIANT::default());
    let (done_tx, done_rx) = channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Done(done_tx).into();
    unsafe {
        let inner = &mut *prop.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast(),
        };
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop),
            &handler,
        )?;
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
        let mut status = windows::core::HRESULT(0);
        let mut unknown = None;
        operation.GetActivateResult(&mut status, &mut unknown)?;
        status.ok()?;
        unknown.ok_or_else(windows::core::Error::empty)?.cast()
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Feed 48 kHz stereo frames of `pid` (or of everything but it) to `sink` until
/// `stop` is set or the process exits.
pub fn capture(pid: u32, include: bool, stop: &AtomicBool, mut sink: impl FnMut(&[[f32; 2]])) -> Result<()> {
    init_com();
    let client = activate(pid, include)?;
    let format = WAVEFORMATEX {
        wFormatTag: 1, // PCM
        nChannels: 2,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        let flags =
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let ready = Handle(CreateEventW(None, false, false, PCWSTR::null())?);
        client.SetEventHandle(ready.0)?;
        let reader: IAudioCaptureClient = client.GetService()?;
        let process = OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok().map(Handle);
        client.Start()?;
        let mut frames: Vec<[f32; 2]> = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            WaitForSingleObject(ready.0, 100);
            while reader.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let mut count = 0;
                let mut status = 0;
                reader.GetBuffer(&mut data, &mut count, &mut status, None, None)?;
                frames.clear();
                if status & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    frames.resize(count as usize, [0.0; 2]);
                } else {
                    let samples = std::slice::from_raw_parts(data.cast::<i16>(), count as usize * 2);
                    frames.extend(samples.chunks_exact(2).map(|s| [s[0] as f32 / 32768.0, s[1] as f32 / 32768.0]));
                }
                reader.ReleaseBuffer(count)?;
                sink(&frames);
            }
            if process.as_ref().is_some_and(|p| WaitForSingleObject(p.0, 0) == WAIT_OBJECT_0) {
                break;
            }
        }
        let _ = client.Stop();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exercises the activation call on real Windows. Machines without an audio service
    /// (such as build servers) may refuse it, so the result is only printed.
    #[test]
    fn process_loopback_smoke() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            stop2.store(true, Ordering::Relaxed);
        });
        let mut frames = 0;
        let result = capture(std::process::id(), true, &stop, |f| frames += f.len());
        println!("process loopback: {result:?}, {frames} frames");
        println!("audio apps: {:?}", audio_apps());
        assert!(processes().contains_key(&std::process::id()));
    }
}
