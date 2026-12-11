//! OS-specific helpers this crate needs, behind one API so the SSH code stays free of
//! scattered `cfg`. Unix: process groups + `killpg`, `$HOME`, `/dev/urandom`. Windows: a new
//! process group with no console window, `taskkill /T` for the tree, the profile folder, and
//! the system CSPRNG (`BCryptGenRandom`).

use std::io;
use std::path::PathBuf;
use std::process::Command;

/// `Command::new(program)` that never opens a console window on Windows (Fragua is a GUI app
/// there). Unix: plain `Command::new`.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Run the child in its own process group so [`kill_tree`] can stop it together with anything
/// it spawned. On Windows it also gets no console window.
pub fn new_process_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }
}

/// Forcefully stop the process tree started with [`new_process_group`] (SIGKILL / `taskkill /T /F`).
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    // SAFETY: signalling the process group we created for this child.
    unsafe {
        libc::killpg(pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// The user's home folder (`$HOME` on Unix, the profile folder on Windows, where `HOME` is
/// usually unset when the app is opened from Explorer).
pub fn home_dir() -> PathBuf {
    #[allow(deprecated)] // Correct on every platform since Rust 1.86.
    std::env::home_dir().unwrap_or_default()
}

/// Fill `buf` from the OS CSPRNG. Fails instead of leaving zeros (tokens must never be guessable).
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(buf)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
        // SAFETY: buf is valid for buf.len() bytes; no algorithm handle with the system RNG flag.
        let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if status == 0 { Ok(()) } else { Err(io::Error::other(format!("BCryptGenRandom failed: {status:#x}"))) }
    }
}
