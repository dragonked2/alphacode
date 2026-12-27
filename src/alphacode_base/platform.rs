use std::path::Path;

#[cfg(windows)]
#[path = "platform/windows_console_handoff.rs"]
mod windows_console_handoff;

#[cfg(windows)]
pub(crate) use windows_console_handoff::console_supervisor_pid;

/// Keep a captured helper from opening a console when launched by the daemon.
/// Foreground terminal programs must retain their console attachment.
///
/// Windows `creation_flags` *replaces* the flag set; it does not OR into
/// it. Calling this and then `creation_flags(CREATE_NEW_PROCESS_GROUP)`
/// silently drops `CREATE_NO_WINDOW`, which is exactly how recon tools
/// (dnsx & friends) flashed a console window for seconds on Windows.
/// Any spawn that needs extra Windows flags must go through
/// [`hide_helper_console_with_flags`] so both survive.
pub fn hide_helper_console(command: &mut std::process::Command) -> &mut std::process::Command {
    hide_helper_console_with_flags(command, 0)
}

/// [`hide_helper_console`] plus additional Windows creation flags
/// (e.g. `CREATE_NEW_PROCESS_GROUP`), combined into the single
/// `creation_flags` call so neither overwrites the other. The extra
/// flags are ignored on non-Windows platforms.
pub fn hide_helper_console_with_flags(
    command: &mut std::process::Command,
    additional_windows_flags: u32,
) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(
            windows_sys::Win32::System::Threading::CREATE_NO_WINDOW | additional_windows_flags,
        );
    }
    #[cfg(not(windows))]
    {
        let _ = additional_windows_flags;
    }
    command
}

pub fn helper_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    hide_helper_console(&mut command);
    command
}

/// Outcome of [`command_output_capped`]: the child's exit status (`None`
/// when the deadline killed it), the capped prefix of each stream, and
/// whether the deadline fired.
pub struct CappedCommandOutput {
    pub status: Option<std::process::ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

/// Run `command` to completion with a hard deadline and a per-stream byte
/// cap, replacing unbounded `Command::output()` on helper paths.
///
/// `output()` has two failure modes that stall or balloon long-lived
/// callers: a hung helper (git behind a dead fsmonitor/NFS mount, `gh`
/// waiting on a keyring prompt, a clipboard owner that never answers)
/// blocks the calling thread forever, and a chatty one (`git status` in a
/// huge tree, `yes`) is buffered whole before the caller truncates it.
/// Here both pipes are drained concurrently (so a full pipe cannot
/// deadlock the child), only the first `cap` bytes of each stream are
/// kept while draining continues to EOF, and at `timeout` the child is
/// killed and reaped. Readers publish into shared buffers, so a
/// grandchild that inherited a pipe cannot keep this call (or its
/// caller) alive past the deadline and the partial capture is preserved;
/// such a reader thread is detached and exits when the pipe closes.
///
/// Stdin is forced to null: every current caller is a captured-output
/// helper, and inheriting the terminal would let a helper steal keystrokes
/// or block on a prompt nobody can see.
pub fn command_output_capped(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
    cap: usize,
) -> std::io::Result<CappedCommandOutput> {
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn()?;

    // Readers publish into a shared buffer as they go, so the partial
    // capture survives even when a grandchild keeps the pipe open past
    // the child's death (a channel sent only at EOF would lose it).
    type ReaderBuf = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;
    type ReaderDone = std::sync::Arc<std::sync::atomic::AtomicBool>;
    fn spawn_reader(
        mut pipe: impl std::io::Read + Send + 'static,
        cap: usize,
    ) -> (ReaderBuf, ReaderDone) {
        let kept = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sink = std::sync::Arc::clone(&kept);
        let done_flag = std::sync::Arc::clone(&done);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let mut kept = sink.lock().unwrap_or_else(|e| e.into_inner());
                        let keep = read.min(cap.saturating_sub(kept.len()));
                        kept.extend_from_slice(&chunk[..keep]);
                    }
                }
            }
            done_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        (kept, done)
    }

    let stdout_buf = child.stdout.take().map(|pipe| spawn_reader(pipe, cap));
    let stderr_buf = child.stderr.take().map(|pipe| spawn_reader(pipe, cap));

    let deadline = std::time::Instant::now() + timeout;
    let (status, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (Some(status), false),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break (None, true);
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    };

    // Wait briefly for the readers to reach EOF and publish the final
    // chunk, then snapshot whatever they have. Normally EOF is immediate
    // once the child is dead; a pipe-inheriting grandchild keeps its
    // reader thread alive past the grace period, but it cannot keep
    // this call alive, and the partial capture is kept.
    let collect_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < collect_deadline
        && [&stdout_buf, &stderr_buf].iter().any(|reader| {
            reader
                .as_ref()
                .is_some_and(|(_, done)| !done.load(std::sync::atomic::Ordering::Relaxed))
        })
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let collect = |reader: Option<(ReaderBuf, ReaderDone)>| {
        reader
            .map(|(buf, _)| buf.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .unwrap_or_default()
    };
    Ok(CappedCommandOutput {
        status,
        stdout: collect(stdout_buf),
        stderr: collect(stderr_buf),
        timed_out,
    })
}

/// Resolve Git for Windows' real Bash executable without ever selecting the
/// WindowsApps/System32 WSL compatibility shim. The latter prints an encoded
/// "no distributions installed" message (or opens setup) on machines without
/// WSL, which is never a valid shell for Alphacode's POSIX command contract.
#[cfg(windows)]
pub fn git_bash_path() -> Option<std::path::PathBuf> {
    let mut candidates = vec![
        std::path::PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"),
        std::path::PathBuf::from(r"C:\Program Files\Git\usr\bin\bash.exe"),
        std::path::PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"),
    ];
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        candidates.push(
            std::path::PathBuf::from(profile).join("AppData/Local/Programs/Git/bin/bash.exe"),
        );
    }
    if let Some(path) = candidates
        .into_iter()
        .find(|path| path.is_file() && !is_wsl_bash_shim(path))
    {
        return Some(path);
    }

    let output = helper_command("where.exe").arg("bash.exe").output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .find(|path| path.is_file() && !is_wsl_bash_shim(path))
}

#[cfg(windows)]
pub fn is_wsl_bash_shim(path: &Path) -> bool {
    let lower = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    lower.contains("\\windowsapps\\")
        || lower.ends_with("\\system32\\bash.exe")
        || lower.ends_with("\\sysnative\\bash.exe")
}

#[cfg(target_os = "macos")]
mod macos_power {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_void};

    type CFStringRef = *const c_void;
    type IOPMAssertionID = u32;
    type IOReturn = i32;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;
    const K_IO_RETURN_SUCCESS: IOReturn = 0;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: CFStringRef,
            assertion_level: u32,
            assertion_name: CFStringRef,
            assertion_id: *mut IOPMAssertionID,
        ) -> IOReturn;
        fn IOPMAssertionRelease(assertion_id: IOPMAssertionID) -> IOReturn;
    }

    fn cf_string(value: &str) -> Option<CFStringRef> {
        let c_string = CString::new(value).ok()?;
        let cf = unsafe {
            CFStringCreateWithCString(
                std::ptr::null(),
                c_string.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        (!cf.is_null()).then_some(cf)
    }

    pub struct PowerAssertion {
        id: Option<IOPMAssertionID>,
    }

    impl PowerAssertion {
        pub fn prevent_user_idle_system_sleep(reason: &str) -> Self {
            let Some(assertion_type) = cf_string("PreventUserIdleSystemSleep") else {
                return Self { id: None };
            };
            let Some(assertion_name) = cf_string(reason) else {
                unsafe { CFRelease(assertion_type) };
                return Self { id: None };
            };

            let mut id = 0;
            let result = unsafe {
                IOPMAssertionCreateWithName(
                    assertion_type,
                    K_IOPM_ASSERTION_LEVEL_ON,
                    assertion_name,
                    &mut id,
                )
            };
            unsafe {
                CFRelease(assertion_type);
                CFRelease(assertion_name);
            }

            if result == K_IO_RETURN_SUCCESS {
                crate::logging::info(&format!(
                    "Created macOS sleep-prevention assertion while streaming (id={id})"
                ));
                Self { id: Some(id) }
            } else {
                crate::logging::warn(&format!(
                    "Failed to create macOS sleep-prevention assertion while streaming: IOReturn={result}"
                ));
                Self { id: None }
            }
        }

        #[cfg(test)]
        pub fn is_active(&self) -> bool {
            self.id.is_some()
        }
    }

    impl Drop for PowerAssertion {
        fn drop(&mut self) {
            if let Some(id) = self.id.take() {
                let result = unsafe { IOPMAssertionRelease(id) };
                if result != K_IO_RETURN_SUCCESS {
                    crate::logging::warn(&format!(
                        "Failed to release macOS sleep-prevention assertion id={id}: IOReturn={result}"
                    ));
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod macos_power {
    pub struct PowerAssertion;

    impl PowerAssertion {
        pub fn prevent_user_idle_system_sleep(_reason: &str) -> Self {
            Self
        }

        #[cfg(test)]
        pub fn is_active(&self) -> bool {
            false
        }
    }
}

pub use macos_power::PowerAssertion;

/// Create a symlink (Unix) or copy the file (Windows).
///
/// On Windows, symlinks require elevated privileges or Developer Mode,
/// so we fall back to copying.
pub fn symlink_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst)
    }
    #[cfg(windows)]
    {
        if src.is_dir() {
            std::os::windows::fs::symlink_dir(src, dst).or_else(|_| copy_dir_recursive(src, dst))
        } else {
            std::os::windows::fs::symlink_file(src, dst)
                .or_else(|_| std::fs::copy(src, dst).map(|_| ()))
        }
    }
}

#[cfg(windows)]
fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

pub use crate::alphacode_core::fs::{
    set_directory_permissions_owner_only, set_permissions_owner_only,
};

/// Set file permissions to owner read/write/execute (0o755).
/// No-op on Windows (executability is determined by file extension).
pub fn set_permissions_executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(path, perms)
    }
    #[cfg(windows)]
    {
        let _ = path;
        Ok(())
    }
}

/// Best-effort increase of the current process soft `RLIMIT_NOFILE` on Unix.
///
/// This helps alphacode survive short-lived reload/connect spikes even when it was
/// launched from a shell with a conservative `ulimit -n` like 1024.
pub fn raise_nofile_limit_best_effort(minimum_soft_limit: u64) {
    #[cfg(unix)]
    fn desired_nofile_soft_limit(current: u64, hard: u64, minimum_soft_limit: u64) -> Option<u64> {
        // Pick the smallest raise that satisfies the caller's minimum, capped
        // at the hard limit. If we're already at or above the minimum, return
        // None so the caller can skip the syscall entirely.
        let target = minimum_soft_limit.max(current).min(hard);
        if target <= current || target == hard {
            None
        } else {
            Some(target)
        }
    }

    #[cfg(unix)]
    {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
            crate::logging::warn(&format!(
                "Failed to read RLIMIT_NOFILE: {}",
                std::io::Error::last_os_error()
            ));
            return;
        }

        // `rlim_cur`/`rlim_max` are `u64` on Linux/macOS but `i64` on some
        // platforms (e.g. FreeBSD), so cast explicitly to keep builds portable.
        // The cast is a no-op (and clippy-flagged) where the field is already
        // `u64`, hence the allow.
        #[allow(clippy::unnecessary_cast)]
        let current: u64 = limit.rlim_cur as u64;
        #[allow(clippy::unnecessary_cast)]
        let hard: u64 = limit.rlim_max as u64;
        let Some(desired) = desired_nofile_soft_limit(current, hard, minimum_soft_limit) else {
            return;
        };

        let updated = libc::rlimit {
            rlim_cur: desired as libc::rlim_t,
            rlim_max: limit.rlim_max,
        };
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &updated) } == 0 {
            crate::logging::info(&format!(
                "Raised RLIMIT_NOFILE soft limit from {} to {} (hard={})",
                current, desired, hard
            ));
        } else {
            crate::logging::warn(&format!(
                "Failed to raise RLIMIT_NOFILE from {} toward {} (hard={}): {}",
                current,
                desired,
                hard,
                std::io::Error::last_os_error()
            ));
        }
    }

    #[cfg(not(unix))]
    {
        let _ = minimum_soft_limit;
    }
}

/// Check if a process is running by PID.
///
/// On Unix, uses `kill(pid, 0)` to check without sending a signal.
/// On Windows, uses OpenProcess to query the process.
pub fn is_process_running(pid: u32) -> bool {
    // `kill(0, 0)` probes the caller's process group, and truncating an
    // out-of-range u32 to i32 can turn a bogus PID into a negative process
    // group selector. Neither is a valid process id for this API.
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return false;
        }
        let result = unsafe { libc::kill(pid as i32, 0) };
        if result == 0 {
            return true;
        }
        let err = std::io::Error::last_os_error();
        !matches!(err.raw_os_error(), Some(code) if code == libc::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE as u32
        }
    }
}

/// Check whether any process remains in a detached process group led by `pid`.
/// This is distinct from checking the leader: shells often exit on TERM while
/// a child in their session ignores it, and that child still needs KILL.
pub fn is_detached_process_group_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return false;
        }
        let result = unsafe { libc::kill(-(pid as i32), 0) };
        if result == 0 {
            return true;
        }
        let error = std::io::Error::last_os_error();
        !matches!(error.raw_os_error(), Some(code) if code == libc::ESRCH)
    }
    #[cfg(windows)]
    {
        is_process_running(pid)
    }
}

/// Parent process id, used by detached helpers to notice that whoever spawned
/// them has gone away.
///
/// On Unix this is `getppid()`. A dead parent re-parents the child, so
/// `getppid()` changing (or pointing at PID 1 / a reaper) is the signal.
///
/// On Windows there is no `getppid()`. The parent's PID is read once from a
/// process snapshot (`th32ParentProcessID` of our own entry) and the caller is
/// expected to remember it: Windows never re-parents, so the recorded value
/// stays authoritative and the parent is gone once that PID is not running.
#[cfg(unix)]
pub fn parent_process_id() -> Option<u32> {
    let ppid = unsafe { libc::getppid() };
    (ppid > 0).then_some(ppid as u32)
}

/// Parent process id (see the Unix variant for the contract).
#[cfg(windows)]
pub fn parent_process_id() -> Option<u32> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let self_pid = std::process::id();
        let mut parent = None;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32ProcessID == self_pid {
                    parent = (entry.th32ParentProcessID > 0).then_some(entry.th32ParentProcessID);
                    break;
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        windows_sys::Win32::Foundation::CloseHandle(snapshot);
        parent
    }
}

/// True when the process recorded by [`parent_process_id`] has exited.
///
/// `spawner_pid` is the value captured while that process was still alive, so
/// this never consults the *current* parent (Unix re-parents, Windows does
/// not). `None` means the pid was never known and nothing can be concluded.
pub fn spawner_is_gone(spawner_pid: Option<u32>) -> bool {
    match spawner_pid {
        // Never treat "unknown" as "gone": a detached helper with no recorded
        // owner must fall back to its own idle policy, not exit immediately.
        None => false,
        Some(pid) if pid == std::process::id() => false,
        Some(pid) => !is_process_running(pid),
    }
}

/// Parent pid of an arbitrary process, when the platform can prove it.
/// `None` means "cannot tell" (macOS without libproc bindings here, a
/// process that already exited) and must never be read as "orphaned".
pub fn process_parent_id(pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        // /proc/<pid>/stat: comm is parenthesised and may contain spaces or
        // parens, so fields are counted from the LAST ')'.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = stat.rsplit_once(')')?.1;
        // rest = " <state> <ppid> ..."
        let ppid: u32 = rest.split_whitespace().nth(1)?.parse().ok()?;
        (ppid > 0).then_some(ppid)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot.is_null()
                || snapshot == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE
            {
                return None;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut parent = None;
            if Process32FirstW(snapshot, &mut entry) != 0 {
                loop {
                    if entry.th32ProcessID == pid {
                        parent =
                            (entry.th32ParentProcessID > 0).then_some(entry.th32ParentProcessID);
                        break;
                    }
                    if Process32NextW(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            windows_sys::Win32::Foundation::CloseHandle(snapshot);
            parent
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = pid;
        None
    }
}

/// Full image path of `pid`, when the platform exposes it. `None` means
/// "cannot tell"; callers deciding whether to kill must fail safe on it.
pub fn process_image_path(pid: u32) -> Option<std::path::PathBuf> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buffer = [0u16; 1024];
            let mut size = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size);
            CloseHandle(handle);
            if ok == 0 || size == 0 {
                return None;
            }
            Some(std::path::PathBuf::from(String::from_utf16_lossy(
                &buffer[..size as usize],
            )))
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = pid;
        None
    }
}

/// How long a Windows graceful-termination request waits before forcing.
/// Signal numbers follow the Unix convention callers already pass:
/// 9 (SIGKILL) and the legacy 0 ("terminate now", used by shell-tree
/// cleanup that must not block) force immediately; 2 (SIGINT) and
/// 15 (SIGTERM) get a grace period so in-flight writes can finish.
pub fn windows_grace_period(signal: i32) -> Option<std::time::Duration> {
    match signal {
        0 | 9 => None,
        2 => Some(std::time::Duration::from_secs(2)),
        _ => Some(std::time::Duration::from_secs(5)),
    }
}

/// Send a signal to an isolated process group/session led by `pid`.
///
/// On Unix, callers spawn the leader with `setsid()` or `setpgid(0, 0)`, so
/// its PID is also the process-group ID. Signaling `-pid` reaches its group.
pub fn signal_detached_process_group(pid: u32, signal: i32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid process group id",
            ));
        }
        let rc = unsafe { libc::kill(-(pid as i32), signal) };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        // Both of these are foot-guns for a function that ends in
        // `taskkill /T /F`, which force-kills a whole process tree.
        //
        // * `pid == 0` is the System Idle Process, not a task we ever spawn.
        // * `pid == our own pid` is never a legitimate target: every caller
        //   aims at a *different* process (a detached task's pid, or the
        //   server pid from `server stop`, which runs in the client).
        //
        // Rejecting both turns a would-be self-destruct into an ordinary
        // `Err` the caller already knows how to report.
        if pid == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to signal process id 0 (system idle process)",
            ));
        }
        if pid == std::process::id() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to signal this process",
            ));
        }
        // Graceful signals (SIGTERM/SIGINT) first ask the process to exit:
        // WM_CLOSE to its windows, a console ctrl-break event for its
        // process group, and `taskkill /T` without /F. Only if it is still
        // alive after the grace period do we force-kill the tree, so
        // in-flight writes get a chance to finish instead of being
        // truncated by an unconditional `taskkill /T /F`.
        if let Some(grace) = windows_grace_period(signal) {
            if !is_process_running(pid) {
                return Ok(());
            }
            request_graceful_windows_exit(pid);
            let deadline = std::time::Instant::now() + grace;
            while std::time::Instant::now() < deadline {
                if !is_process_running(pid) {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if !is_process_running(pid) {
                return Ok(());
            }
        }
        force_terminate_windows_tree(pid)
    }
}

/// Ask a Windows process to exit gracefully (best effort, never blocks):
/// WM_CLOSE to every top-level window it owns, CTRL_BREAK_EVENT to its
/// console process group, and `taskkill /PID <pid> /T` without /F (which
/// itself posts WM_CLOSE through the tree). Any one of these may be the
/// channel a given target actually listens on; failures are ignored
/// because the caller polls for exit and force-kills after the grace
/// period.
#[cfg(windows)]
fn request_graceful_windows_exit(pid: u32) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Console::GenerateConsoleCtrlEvent;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, PostMessageW,
    };
    use windows_sys::core::BOOL;

    const WM_CLOSE: u32 = 0x0010;
    const CTRL_BREAK_EVENT: u32 = 1;

    unsafe extern "system" fn close_owned_window(handle: HWND, param: LPARAM) -> BOOL {
        // SAFETY: EnumWindows calls this synchronously; param points at the
        // live target pid for the whole enumeration.
        unsafe {
            let target = *(param as *const u32);
            let mut owner = 0u32;
            if GetWindowThreadProcessId(handle, &mut owner) != 0 && owner == target {
                let _ = PostMessageW(handle, WM_CLOSE, 0, 0);
            }
        }
        1
    }

    unsafe {
        let _ = EnumWindows(Some(close_owned_window), &pid as *const u32 as LPARAM);
        // Only reaches a group sharing our console; harmless failure for
        // detached daemons, which the taskkill/WM_CLOSE paths cover.
        let _ = GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid);
    }
    let _ = std::process::Command::new("taskkill.exe")
        .args(["/PID", &pid.to_string(), "/T"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// Force-kill a Windows process tree (`taskkill /T /F`, then a direct
/// TerminateProcess fallback). The escalation path after a graceful
/// request's grace period expires, and the immediate path for
/// SIGKILL/legacy-0 signals.
#[cfg(windows)]
fn force_terminate_windows_tree(pid: u32) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, OpenProcess, PROCESS_TERMINATE, TerminateProcess,
    };

    // Detached commands commonly run through cmd.exe or PowerShell. Killing
    // only that shell leaves compilers, test runners, and other descendants
    // alive. taskkill's /T flag walks the Windows process tree. Keep the
    // direct Win32 termination below as a fallback if taskkill is missing or
    // the tree operation fails.
    let tree_status = std::process::Command::new("taskkill.exe")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    if tree_status.is_ok_and(|status| status.success()) {
        return Ok(());
    }
    // taskkill can report failure when a descendant exits while it walks the
    // tree, even though it successfully terminated the leader and remaining
    // descendants. Avoid turning that benign race into a misleading access
    // denied error from the direct-handle fallback.
    for _ in 0..20 {
        if !is_process_running(pid) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let ok = TerminateProcess(handle, 1);
        CloseHandle(handle);
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

/// Best-effort non-blocking reap for a child process owned by the current process.
///
/// Returns:
/// - `Ok(Some(exit_code))` if the child exited and was reaped now
/// - `Ok(None)` if it is still running or is not our child
pub fn try_reap_child_process(pid: u32) -> std::io::Result<Option<i32>> {
    #[cfg(unix)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid child process id",
            ));
        }
        let mut status = 0;
        let rc = unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) };
        if rc == 0 {
            return Ok(None);
        }
        if rc == -1 {
            let err = std::io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(code) if code == libc::ECHILD) {
                return Ok(None);
            }
            return Err(err);
        }

        if libc::WIFEXITED(status) {
            Ok(Some(libc::WEXITSTATUS(status)))
        } else if libc::WIFSIGNALED(status) {
            Ok(Some(128 + libc::WTERMSIG(status)))
        } else {
            Ok(Some(-1))
        }
    }
    #[cfg(windows)]
    {
        let _ = pid;
        Ok(None)
    }
}

/// Atomically swap a symlink by creating a temp symlink and renaming.
///
/// On Unix: creates temp symlink, then renames over target (atomic).
/// On Windows: removes target, copies source (not atomic, but best effort).
pub fn atomic_symlink_swap(src: &Path, dst: &Path, temp: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(temp);
        std::os::unix::fs::symlink(src, temp)?;
        std::fs::rename(temp, dst)?;
    }
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(temp);
        let _ = std::fs::remove_file(dst);
        std::fs::copy(src, dst).map(|_| ())?;
    }
    Ok(())
}

/// Spawn a process detached from the current client session.
///
/// This is used for launching new terminal windows (for `/resume`, `/split`,
/// crash restore, etc.) so the new client survives if the invoking alphacode
/// process exits or its terminal closes.
pub fn spawn_detached(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};

        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }

    cmd.spawn()
}

#[cfg(windows)]
fn spawn_replacement_process(
    cmd: &mut std::process::Command,
) -> std::io::Result<std::process::Child> {
    cmd.spawn()
}

/// Replace the current process with a new command (exec on Unix).
///
/// On Unix, this calls exec() which never returns on success.
/// On Windows, this spawns the process and exits.
///
/// Returns an error only if the operation fails. On success (Unix exec),
/// this function never returns.
///
/// Prefer [`replace_process_wait`] for anything that owns a console (the TUI
/// and its reload paths). This immediate-exit variant is for detached
/// processes — the server replacing itself — where nothing should stay
/// resident waiting on the successor.
pub fn replace_process(cmd: &mut std::process::Command) -> std::io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        crate::logging::error(&format!(
            "replace_process failed: {} ({})",
            err,
            crate::util::process_fd_diagnostic_snapshot()
        ));
        err
    }
    #[cfg(windows)]
    {
        match spawn_replacement_process(cmd) {
            Ok(_child) => std::process::exit(0),
            Err(e) => e,
        }
    }
}

/// Replace a console-owning process with a new command, keeping the launcher
/// waiting for the full run.
///
/// On Unix this is [`replace_process`] (exec never returns).
///
/// On Windows the first process waits on behalf of the shell. Successive
/// AlphaCode replacements transfer the wait handle back to that process so
/// the shell stays blocked and intermediate clients can exit.
pub fn replace_process_wait(cmd: &mut std::process::Command) -> std::io::Error {
    #[cfg(unix)]
    {
        replace_process(cmd)
    }
    #[cfg(windows)]
    {
        windows_console_handoff::replace(cmd)
    }
}

/// What can be proven about the image behind `pid`.
///
/// Liveness alone is not enough for a pid that came out of the session
/// registry: every OS recycles process ids, and a recycled id belongs to
/// whatever the system started next — an innocent program (a package
/// manager was reported as a leftover alphacode session), or in the
/// original force-kill report a *protected* one, which turned the kill
/// into an "Access is denied" error and terminated unrelated work.
/// Callers that report or kill must distinguish a proven mismatch from
/// "this platform cannot tell": the first is stale state to prune, the
/// second must never be reported as a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphacodeIdentity {
    /// The process image is alphacode (or an `alphacode-*` build/test image).
    Verified,
    /// The process image is provably something else (or the pid is invalid
    /// or already gone on a platform where the image query is authoritative).
    NotAlphacode,
    /// The platform exposes no image name we can read (e.g. Unix without
    /// `/proc`), so identity can be neither proven nor refuted.
    Unverifiable,
}

/// Classify the process `pid` by its image name; see [`AlphacodeIdentity`].
pub fn alphacode_process_identity(pid: u32) -> AlphacodeIdentity {
    if pid == 0 {
        return AlphacodeIdentity::NotAlphacode;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return AlphacodeIdentity::NotAlphacode;
        }
        // Linux exposes the image name here; where it cannot be read
        // (macOS, exotic /proc) identity is unverifiable, not mismatched.
        match std::fs::read_to_string(format!("/proc/{pid}/comm")) {
            Ok(comm) => {
                if comm.trim().to_ascii_lowercase().starts_with("alphacode") {
                    AlphacodeIdentity::Verified
                } else {
                    AlphacodeIdentity::NotAlphacode
                }
            }
            Err(_) => AlphacodeIdentity::Unverifiable,
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        };
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return AlphacodeIdentity::NotAlphacode;
        }
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) };
        unsafe { CloseHandle(handle) };
        if ok == 0 || size == 0 {
            return AlphacodeIdentity::NotAlphacode;
        }
        let path = String::from_utf16_lossy(&buffer[..size as usize]);
        let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        if lower == "alphacode" || lower == "alphacode.exe" || lower.starts_with("alphacode-") {
            AlphacodeIdentity::Verified
        } else {
            AlphacodeIdentity::NotAlphacode
        }
    }
}

/// Whether the process `pid` is an AlphaCode image.
///
/// Boolean view of [`alphacode_process_identity`] for existing callers
/// (force-kill guard): only a proven mismatch returns `false`; where the
/// platform cannot tell, the caller is trusted as before.
pub fn process_looks_like_alphacode(pid: u32) -> bool {
    alphacode_process_identity(pid) != AlphacodeIdentity::NotAlphacode
}

/// Spawn a detached process that survives the parent's exit.
///
/// On Windows: uses `CREATE_NO_WINDOW | DETACHED_PROCESS` flags so the helper
/// runs in the background without a console window. The child inherits no
/// handles and is fully independent.
///
/// On Unix: uses `pre_exec` to setsid() + fork, achieving the same effect.
#[cfg(windows)]
pub fn spawn_detached_process(
    cmd: &mut std::process::Command,
) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    const DETACHED_PROCESS: u32 = 0x00000008;
    cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn()
}

#[cfg(not(windows))]
pub fn spawn_detached_process(
    cmd: &mut std::process::Command,
) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn()
}

/// Spawn a helper that must outlive this process yet still drive the *same*
/// console the user is typing into.
///
/// `DETACHED_PROCESS` is deliberately absent. It severs the child's console
/// attachment, and that child is what ultimately launches the interactive TUI:
/// a console-less parent means the replacement never inherits a console either.
/// It then renders through the inherited stdio handles but has no console input
/// buffer, so it comes up looking fine and swallows every keystroke — the
/// "auto-update finished, now I cannot type" report, which only ever appears on
/// the Windows auto-restart path because that is the only one routed through a
/// helper. `CREATE_NO_WINDOW` is not a substitute: it also leaves the console
/// handle unset. Inheriting the console therefore means passing no creation
/// flags at all.
///
/// `CREATE_NEW_PROCESS_GROUP` is kept so Ctrl+C still reaches the current
/// process while the helper waits, rather than being delivered twice.
///
/// Use this only for helpers that hand the console back to a foreground
/// program. A background daemon has no console to inherit and should keep using
/// [`spawn_detached_process`].
#[cfg(windows)]
pub fn spawn_console_handoff_process(
    cmd: &mut std::process::Command,
) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP).spawn()
}

#[cfg(test)]
mod process_id_tests {
    use super::is_process_running;
    #[cfg(unix)]
    use super::try_reap_child_process;

    /// The owner-exit contract: an unknown owner pid is never "gone" (so a
    /// daemon with no recorded owner falls back to its idle policy rather than
    /// exiting instantly), and the server's own pid is never "gone".
    #[test]
    fn spawner_gone_is_false_for_unknown_and_self() {
        assert!(!super::spawner_is_gone(None));
        assert!(!super::spawner_is_gone(Some(std::process::id())));
    }

    /// `parent_process_id` must identify a live process while that parent is
    /// still running; the test harness itself is the parent of the test binary
    /// on every platform except a bare init/reaper.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn parent_process_id_is_live_when_a_parent_exists() {
        if let Some(parent) = super::parent_process_id()
            && parent != std::process::id()
        {
            assert!(
                is_process_running(parent),
                "recorded parent {parent} should still be running"
            );
        }
    }

    /// PID-reuse guard: a live non-alphacode process must classify as a
    /// proven mismatch, never as a session; our own image must not.
    #[test]
    fn identity_distinguishes_mismatch_from_unverifiable() {
        use super::{AlphacodeIdentity, alphacode_process_identity};
        assert_eq!(
            alphacode_process_identity(0),
            AlphacodeIdentity::NotAlphacode
        );
        assert_ne!(
            alphacode_process_identity(std::process::id()),
            AlphacodeIdentity::NotAlphacode,
            "the test image is an alphacode-* binary or unverifiable"
        );
        #[cfg(unix)]
        {
            let mut child = std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .expect("spawn sleep");
            let identity = alphacode_process_identity(child.id());
            let _ = child.kill();
            let _ = child.wait();
            // Linux reads /proc/<pid>/comm ("sleep"); Unix without /proc
            // can only report Unverifiable. Neither may claim Verified.
            assert_ne!(identity, AlphacodeIdentity::Verified);
            #[cfg(target_os = "linux")]
            assert_eq!(identity, AlphacodeIdentity::NotAlphacode);
        }
    }

    #[test]
    fn windows_grace_only_for_graceful_signals() {
        use super::windows_grace_period;
        assert_eq!(windows_grace_period(0), None, "legacy terminate-now");
        assert_eq!(windows_grace_period(9), None, "SIGKILL forces");
        assert!(windows_grace_period(15).is_some(), "SIGTERM gets grace");
        assert!(windows_grace_period(2).is_some(), "SIGINT gets grace");
    }

    #[test]
    fn parent_and_image_helpers_fail_safe_on_invalid_pid() {
        assert_eq!(super::process_parent_id(0), None);
        assert_eq!(super::process_image_path(0), None);
        #[cfg(any(target_os = "linux", windows))]
        {
            // Our own image must be resolvable where the platform exposes it.
            assert!(super::process_image_path(std::process::id()).is_some());
        }
    }

    #[test]
    fn invalid_process_ids_are_not_treated_as_live_processes() {
        assert!(!is_process_running(0));
        #[cfg(unix)]
        {
            assert!(!is_process_running(u32::MAX));
            for pid in [0, u32::MAX] {
                assert_eq!(
                    try_reap_child_process(pid)
                        .expect_err("invalid PID must not reach waitpid")
                        .kind(),
                    std::io::ErrorKind::InvalidInput
                );
            }
        }
    }
}

#[cfg(all(test, unix))]
mod capped_command_tests {
    use super::command_output_capped;
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> std::process::Command {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn hung_helper_is_killed_at_the_deadline_with_partial_output() {
        let started = Instant::now();
        let out = command_output_capped(
            &mut sh("printf ready; sleep 30"),
            Duration::from_millis(300),
            1024,
        )
        .expect("spawn sh");
        assert!(out.timed_out);
        assert!(out.status.is_none());
        assert_eq!(out.stdout, b"ready");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "deadline path took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn chatty_helper_is_capped_but_drained_to_completion() {
        // Far more than the pipe buffer on both streams: keeping only the
        // cap must not deadlock the child on a full pipe.
        let out = command_output_capped(
            &mut sh("head -c 200000 /dev/zero | tr '\\0' x; \
                      head -c 200000 /dev/zero | tr '\\0' y >&2"),
            Duration::from_secs(30),
            4096,
        )
        .expect("spawn sh");
        assert!(!out.timed_out);
        assert!(out.status.is_some_and(|status| status.success()));
        assert_eq!(out.stdout.len(), 4096);
        assert_eq!(out.stderr.len(), 4096);
    }

    #[test]
    fn fast_helper_reports_status_and_streams() {
        let out = command_output_capped(
            &mut sh("printf out; printf err >&2; exit 3"),
            Duration::from_secs(30),
            1024,
        )
        .expect("spawn sh");
        assert!(!out.timed_out);
        assert_eq!(out.status.and_then(|status| status.code()), Some(3));
        assert_eq!(out.stdout, b"out");
        assert_eq!(out.stderr, b"err");
    }
}

#[cfg(all(test, windows))]
mod hidden_helper_tests {
    #[test]
    fn captured_helper_has_no_console_window() {
        const CHILD: &str = "ALPHACODE_HIDDEN_HELPER_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null());
            return;
        }
        let output = super::helper_command(std::env::current_exe().unwrap())
            .args(["--exact", "alphacode_base::platform::hidden_helper_tests::captured_helper_has_no_console_window", "--nocapture"])
            .env(CHILD, "1").output().unwrap();
        assert!(
            output.status.success(),
            "child console check failed: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[test]
    fn git_bash_resolution_rejects_wsl_and_store_aliases() {
        use std::path::Path;
        assert!(super::is_wsl_bash_shim(Path::new(
            r"C:\Users\runner\AppData\Local\Microsoft\WindowsApps\bash.exe"
        )));
        assert!(super::is_wsl_bash_shim(Path::new(
            r"C:\Windows\System32\bash.exe"
        )));
        assert!(!super::is_wsl_bash_shim(Path::new(
            r"C:\Program Files\Git\bin\bash.exe"
        )));
        if let Some(path) = super::git_bash_path() {
            assert!(
                path.is_file(),
                "resolved missing Git Bash: {}",
                path.display()
            );
            assert!(
                !super::is_wsl_bash_shim(&path),
                "resolved WSL shim: {}",
                path.display()
            );
        }
    }
}

#[cfg(test)]
mod hidden_console_guard_tests {
    /// Files allowed to spawn without the hidden-console helper, with
    /// the reason each is not a flashing-console bug. Anything not
    /// listed here must route captured spawns through
    /// `helper_command`/`hide_helper_console` (or a bounded runner
    /// that does), so a new `Command::new` on a captured path fails
    /// this test instead of flashing a console on Windows.
    const ALLOWLIST: &[(&str, &str)] = &[
        // Intentionally visible / interactive launches.
        (
            "alphacode_app_core/ambient/runner.rs",
            "spawns a visible kitty TUI by design",
        ),
        (
            "alphacode_app_core/tool/open.rs",
            "opens files/URLs in the user's apps",
        ),
        (
            "alphacode_terminal_launch/mod.rs",
            "opens a real terminal window",
        ),
        (
            "cli/gui/workspace_state.rs",
            "explorer/open/xdg-open reveal actions",
        ),
        (
            "alphacode_tui/tui/app/commands/configuration.rs",
            "opens the user's editor",
        ),
        (
            "alphacode_tui/tui/app/commands/subagents.rs",
            "opens the user's editor",
        ),
        (
            "alphacode_base/auth/login_flows.rs",
            "interactive login inherits the terminal",
        ),
        (
            "alphacode_app_core/server/reload.rs",
            "daemon exec / detached reload helper sets its own flags",
        ),
        // macOS/Linux-only helpers; no Windows console exists to flash.
        ("alphacode_app_core/health.rs", "ps on unix"),
        ("alphacode_app_core/network_retry.rs", "linux/macos only"),
        (
            "alphacode_app_core/notifications.rs",
            "osascript/notify-send",
        ),
        ("alphacode_app_core/tool/computer/osa.rs", "macOS osascript"),
        (
            "alphacode_app_core/tool/computer/screen.rs",
            "macOS screencapture/swift",
        ),
        (
            "alphacode_app_core/tool/computer/setup.rs",
            "macOS setup helpers",
        ),
        (
            "alphacode_app_core/tool/computer/sys.rs",
            "macOS pbcopy/pmset",
        ),
        (
            "alphacode_base/auth/claude.rs",
            "macOS keychain security CLI",
        ),
        (
            "alphacode_base/power_inhibit.rs",
            "systemd-inhibit/caffeinate",
        ),
        (
            "alphacode_setup_hints/mod.rs",
            "launchctl/dconf/xfconf desktop setup",
        ),
        (
            "alphacode_setup_hints/keymap/macos_hotkeys.rs",
            "macOS only",
        ),
        (
            "alphacode_setup_hints/keymap/terminal.rs",
            "macOS terminal setup",
        ),
        ("alphacode_setup_hints/macos_launcher.rs", "macOS only"),
        ("cli/commands/menubar.rs", "macOS only"),
        (
            "alphacode_tui/tui/app/productivity.rs",
            "wl-copy/xclip on linux",
        ),
        // Provider-runtime captured spawns, owned by the provider
        // pass; migrate to helper_command there.
        (
            "alphacode_provider_bedrock/mod.rs",
            "aws CLI credential export (provider owner)",
        ),
        (
            "alphacode_provider_claude_cli_runtime/mod.rs",
            "CLI runtime spawn (provider owner)",
        ),
        (
            "alphacode_provider_openai_runtime/chatgpt_web.rs",
            "helper binary spawn (provider owner)",
        ),
    ];

    fn is_test_path(rel: &str) -> bool {
        rel.contains("/tests")
            || rel.contains("tests/")
            || rel.ends_with("_tests.rs")
            || rel.contains("session_tests")
    }

    #[test]
    fn captured_spawns_hide_the_windows_console() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![src.clone()];
        let mut offenders = Vec::new();
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ext| ext != "rs") {
                    continue;
                }
                let rel = path
                    .strip_prefix(&src)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                if is_test_path(&rel) || ALLOWLIST.iter().any(|(allowed, _)| *allowed == rel) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                // Production portion only: cut at the first test module.
                let prod = ["\n#[cfg(test)]", "\n#[cfg(all(test"]
                    .iter()
                    .filter_map(|marker| text.find(marker))
                    .min()
                    .map_or(text.as_str(), |cut| &text[..cut]);
                let spawns = prod.match_indices("Command::new").any(|(index, _)| {
                    // Exclude TerminalCommand::new and similar.
                    index == 0
                        || !prod.as_bytes()[index - 1].is_ascii_alphanumeric()
                            && prod.as_bytes()[index - 1] != b'_'
                });
                if !spawns {
                    continue;
                }
                let hidden = [
                    "hide_helper_console",
                    "helper_command",
                    "CREATE_NO_WINDOW",
                    "0x0800",
                    "run_bounded",
                    "command_output_capped",
                ]
                .iter()
                .any(|marker| prod.contains(marker));
                if !hidden {
                    offenders.push(rel);
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "captured subprocess spawns without hidden-console handling \
             (route through helper_command/hide_helper_console, or add an \
             allowlist entry with a reason): {offenders:?}"
        );
    }
}
