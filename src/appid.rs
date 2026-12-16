//! How Windows knows who we are. Without a registered app ID, notifications are
//! shown under the name "Windows PowerShell".

use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

/// Also set on the Start menu shortcut by the installer.
pub const ID: &str = "io.github.nimblebrisk.nimbleclips";
const KEY: &str = r"Software\Classes\AppUserModelId\io.github.nimblebrisk.nimbleclips";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Register the name shown on notifications. Per user, so no administrator rights;
/// done by the app itself so the portable zip works as well.
pub fn register() {
    let name = wide("NimbleClips");
    let (key, value) = (wide(KEY), wide("DisplayName"));
    // SAFETY: all strings are NUL-terminated and live across the calls.
    unsafe {
        let bytes = (name.len() * 2) as u32;
        let error =
            RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), REG_SZ, name.as_ptr().cast(), bytes);
        if error != 0 {
            eprintln!("could not register the notification name (error {error})");
        }
        SetCurrentProcessExplicitAppUserModelID(wide(ID).as_ptr());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn registers_a_display_name() {
        super::register();
        let out = std::process::Command::new("reg")
            .args(["query", &format!(r"HKCU\{}", super::KEY), "/v", "DisplayName"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("NimbleClips"));
    }
}
