//! Fallback hotkeys: let the logged-in user read keyboards and mice.
//!
//! Installs a udev rule (through `pkexec`, which asks for the password) that gives
//! whoever is logged in at this computer access to input devices. It applies at once,
//! and can be removed again. Note that this lets any of your programs see key presses.

use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;

pub const RULE_PATH: &str = "/etc/udev/rules.d/70-nimbleclips-input.rules";

/// Must sort before 73-seat-late.rules, which applies the `uaccess` tag.
const RULE: &str = "\
# Installed by NimbleClips for global hotkeys.
ACTION!=\"remove\", SUBSYSTEM==\"input\", KERNEL==\"event*\", ENV{ID_INPUT_KEYBOARD}==\"1\", TAG+=\"uaccess\"
ACTION!=\"remove\", SUBSYSTEM==\"input\", KERNEL==\"event*\", ENV{ID_INPUT_MOUSE}==\"1\", TAG+=\"uaccess\"
";

const APPLY: &str =
    "udevadm control --reload && udevadm trigger --subsystem-match=input --action=change && udevadm settle";

pub fn is_granted_by_us() -> bool {
    Path::new(RULE_PATH).exists()
}

fn pkexec(script: &str) -> Result<()> {
    let status = Command::new("pkexec")
        .args(["sh", "-c", script])
        .status()
        .context("could not run pkexec (is polkit installed?)")?;
    if !status.success() {
        bail!("permission was not granted");
    }
    Ok(())
}

/// Blocks while the password dialog is open.
pub fn grant() -> Result<()> {
    // Everything in the script is a constant; no user input reaches the root shell.
    pkexec(&format!("set -e\ncat > {RULE_PATH} <<'RULES'\n{RULE}RULES\n{APPLY}"))
}

/// Access that was already granted to open devices ends after logging out.
pub fn revoke() -> Result<()> {
    pkexec(&format!("set -e\nrm -f {RULE_PATH}\n{APPLY}"))
}
