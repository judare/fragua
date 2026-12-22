//! Small process helpers that differ per OS (signals on Unix, Win32 process handles on Windows).

/// Whether process `pid` still exists.
pub fn pid_alive(pid: i32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks for existence.
        unsafe { libc::kill(pid, 0) == 0 }
    }
    #[cfg(windows)]
    {
        win::alive(pid as u32)
    }
}

/// Ask `pid` to stop (SIGTERM). On Windows there is no polite signal: it is terminated.
pub fn terminate(pid: i32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        // SAFETY: plain kill(2).
        if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        win::terminate(pid as u32)
    }
}

/// Stop `pid` right away (SIGKILL / TerminateProcess).
pub fn force_kill(pid: i32) {
    #[cfg(unix)]
    {
        // SAFETY: plain kill(2).
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        let _ = win::terminate(pid as u32);
    }
}

/// `Command` that doesn't flash a console window on Windows (no-op elsewhere).
pub fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn TerminateProcess(h: Handle, code: u32) -> i32;
        fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
        fn CloseHandle(h: Handle) -> i32;
    }

    pub fn alive(pid: u32) -> bool {
        // SAFETY: handle checked and closed.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE
        }
    }

    pub fn terminate(pid: u32) -> std::io::Result<()> {
        // SAFETY: handle checked and closed.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if h.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let ok = TerminateProcess(h, 1) != 0;
            CloseHandle(h);
            if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
        }
    }
}

/// Run `cmd` without waiting for it. A child nobody waits for stays as a zombie until the app
/// quits and counts against the per-user process limit, so a thread reaps it.
pub fn detach(cmd: &mut std::process::Command) {
    if let Ok(mut child) = cmd.spawn() {
        let _ = std::thread::Builder::new().name("reap".into()).stack_size(64 * 1024).spawn(move || child.wait());
    }
}

/// Open a file, folder or URL with its default app (`open` / `start`).
pub fn open(target: impl AsRef<std::ffi::OsStr>) {
    #[cfg(target_os = "macos")]
    detach(command("/usr/bin/open").arg(target));
    #[cfg(windows)]
    {
        detach(command("explorer.exe").arg(target));
    }
}

/// Show a file selected in Finder / Explorer.
pub fn reveal(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    detach(command("/usr/bin/open").arg("-R").arg(path));
    #[cfg(windows)]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path.as_os_str());
        detach(command("explorer.exe").arg(arg));
    }
}

/// `Command::new` that never flashes a console window on Windows.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    hide_console(&mut c);
    c
}

// --- Disk helpers ("Espacio en disco") and OS secret store (SSH passwords). ---

#[cfg(windows)]
fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Mounted volumes worth showing: drive roots `C:\`, `D:\`… on Windows, `/` elsewhere.
pub fn volumes() -> Vec<std::path::PathBuf> {
    #[cfg(windows)]
    {
        (b'A'..=b'Z').map(|l| std::path::PathBuf::from(format!("{}:\\", l as char))).filter(|p| volume_space(p).is_some_and(|(_, t)| t > 0)).collect()
    }
    #[cfg(unix)]
    {
        vec![std::path::PathBuf::from("/")]
    }
}

/// Free and total bytes of the volume holding `path` (`None` if it can't be read).
pub fn volume_space(path: &std::path::Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let p = wide(path.as_os_str());
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: NUL-terminated path; out pointers valid for the call.
        let ok = unsafe { GetDiskFreeSpaceExW(p.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
        (ok != 0).then_some((free, total))
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: zeroed struct, valid C string.
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            return None;
        }
        Some((s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64))
    }
}

/// Send `path` to the Recycle Bin / Trash (recoverable), rather than deleting it outright.
pub fn trash(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
        if !path.exists() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("{} not found", path.display())));
        }
        // SHFileOperation wants an absolute path, double-NUL terminated.
        let abs = std::path::absolute(path)?;
        let mut from = wide(abs.as_os_str());
        from.push(0);
        // SAFETY: struct zero-initialised, pFrom valid for the call.
        let r = unsafe {
            let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
            op.wFunc = FO_DELETE as u32;
            op.pFrom = from.as_ptr();
            // FOF_WANTNUKEWARNING: when the item can't go to the Recycle Bin (too big, a drive
            // without one, a network share), Windows asks instead of deleting it for good.
            op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT | FOF_NOERRORUI) as u16;
            let r = SHFileOperationW(&mut op);
            if r == 0 && op.fAnyOperationsAborted != 0 { -1 } else { r }
        };
        if r == 0 { Ok(()) } else { Err(std::io::Error::other(format!("Recycle Bin operation failed ({r:#x})"))) }
    }
    #[cfg(target_os = "macos")]
    {
        let out = if std::path::Path::new("/usr/bin/trash").exists() {
            std::process::Command::new("/usr/bin/trash").arg(path).output()?
        } else {
            let p = path.display().to_string().replace('\\', "\\\\").replace('"', "\\\"");
            std::process::Command::new("/usr/bin/osascript").args(["-e", &format!("tell application \"Finder\" to delete POSIX file \"{p}\"")]).output()?
        };
        if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string())) }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = std::process::Command::new("gio").arg("trash").arg(path).output()?;
        if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string())) }
    }
}

/// Empty the Trash / Recycle Bin. On Windows only the bin of the drive holding `drive` (every
/// drive's when `None`); macOS and Linux have one Trash per user and empty it whole.
pub fn empty_trash(drive: Option<&std::path::Path>) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
        let root = drive.map(|d| wide(d.as_os_str()));
        // SAFETY: NUL-terminated path or null (all drives); no owner window.
        let hr = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), root.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) };
        // S_OK, or E_UNEXPECTED when the bin was already empty.
        if hr == 0 || hr == 0x8000FFFFu32 as i32 { Ok(()) } else { Err(std::io::Error::other(format!("Emptying the Recycle Bin failed ({hr:#x})"))) }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = drive;
        let out = std::process::Command::new("/usr/bin/osascript").args(["-e", "tell application \"Finder\" to empty trash"]).output()?;
        if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string())) }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = drive;
        let out = std::process::Command::new("gio").args(["trash", "--empty"]).output()?;
        if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string())) }
    }
}

/// Store a secret under `service` + `account`. `label` is what the user sees in Keychain Access.
pub fn secret_set(service: &str, account: &str, label: &str, value: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        // The value goes on stdin, never in argv (visible to `ps`): with `-w` last and no
        // value, `security` reads it twice (entry + confirmation). Its prompt reader keeps
        // at most 128 bytes and stops at a newline, so refuse what it would cut short.
        if value.len() > 128 || value.contains(['\n', '\r']) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "secret too long or multi-line for the Keychain prompt"));
        }
        use std::os::unix::process::CommandExt;
        let mut cmd = command("/usr/bin/security");
        // A new session has no controlling terminal: else (app started from a terminal)
        // `security` would prompt on /dev/tty instead of reading stdin, and hang.
        // SAFETY: setsid is async-signal-safe; nothing else runs between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = cmd
            .args(["add-generic-password", "-U", "-s", service, "-a", account, "-l", label, "-w"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(format!("{value}\n{value}\n").as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string())) }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Credentials::{CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW};
        let target = wide(std::ffi::OsStr::new(&format!("{service}:{account}")));
        let user = wide(std::ffi::OsStr::new(account));
        let comment = wide(std::ffi::OsStr::new(label));
        let blob = value.as_bytes();
        // SAFETY: every pointer refers to a local buffer alive for the call.
        let ok = unsafe {
            let mut c: CREDENTIALW = std::mem::zeroed();
            c.Type = CRED_TYPE_GENERIC;
            c.TargetName = target.as_ptr() as *mut u16;
            c.UserName = user.as_ptr() as *mut u16;
            c.Comment = comment.as_ptr() as *mut u16;
            c.CredentialBlobSize = blob.len() as u32;
            c.CredentialBlob = blob.as_ptr() as *mut u8;
            c.Persist = CRED_PERSIST_LOCAL_MACHINE;
            CredWriteW(&c, 0) != 0
        };
        if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (service, account, label, value);
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no credential store on this OS yet"))
    }
}

/// Read a secret stored with [`secret_set`].
pub fn secret_get(service: &str, account: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = command("/usr/bin/security").args(["find-generic-password", "-s", service, "-a", account, "-w"]).stdin(std::process::Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW};
        let target = wide(std::ffi::OsStr::new(&format!("{service}:{account}")));
        // SAFETY: CredReadW allocates the struct; read its blob, then free it.
        unsafe {
            let mut c: *mut CREDENTIALW = std::ptr::null_mut();
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut c) == 0 || c.is_null() {
                return None;
            }
            let blob = std::slice::from_raw_parts((*c).CredentialBlob, (*c).CredentialBlobSize as usize);
            let v = String::from_utf8(blob.to_vec()).ok();
            CredFree(c as *const std::ffi::c_void);
            v.filter(|s| !s.is_empty())
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (service, account);
        None
    }
}

/// Delete a secret stored with [`secret_set`] (no error if it isn't there).
pub fn secret_delete(service: &str, account: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = command("/usr/bin/security").args(["delete-generic-password", "-s", service, "-a", account]).stdin(std::process::Stdio::null()).output();
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
        let target = wide(std::ffi::OsStr::new(&format!("{service}:{account}")));
        // SAFETY: NUL-terminated wide string.
        unsafe {
            CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = (service, account);
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_key_mapping() {
        assert_eq!(crate::win_keys("cmd-c", false), "ctrl-c");
        assert_eq!(crate::win_keys("cmd-c", true), "ctrl-shift-c");
        assert_eq!(crate::win_keys("cmd-shift-p", false), "shift-ctrl-p");
        assert_eq!(crate::win_keys("alt-cmd-w", false), "alt-ctrl-w");
        assert_eq!(crate::win_keys("cmd--", false), "ctrl--");
        assert_eq!(crate::win_keys("ctrl-tab", true), "ctrl-tab");
        assert_eq!(crate::win_keys("cmd-k cmd-s", false), "ctrl-k ctrl-s");
    }

    #[cfg(unix)]
    #[test]
    fn detached_children_are_reaped() {
        let dir = std::env::temp_dir().join(format!("jt-detach-{}", std::process::id()));
        super::detach(super::command("/bin/sh").arg("-c").arg(format!("echo $$ > '{}'", dir.display())));
        let mut pid = None;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            pid = pid.or_else(|| std::fs::read_to_string(&dir).ok().and_then(|s| s.trim().parse::<i32>().ok()));
            // A zombie still answers signal 0; a reaped child doesn't.
            if pid.is_some_and(|p| !super::pid_alive(p)) {
                let _ = std::fs::remove_file(&dir);
                return;
            }
        }
        panic!("child {pid:?} was never reaped");
    }
}
