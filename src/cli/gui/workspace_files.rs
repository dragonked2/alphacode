//! Workspace files.
use super::*;

#[cfg(windows)]
static FOLDER_PICKER_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
struct FolderPickerLease;

#[cfg(windows)]
impl Drop for FolderPickerLease {
    fn drop(&mut self) {
        FOLDER_PICKER_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
    }
}

pub(super) async fn git_current_branch(directory: &std::path::Path) -> String {
    let output = git_output_capped(
        directory,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        Duration::from_secs(5),
        4096,
    )
    .await;
    match output {
        Ok(out) if out.status.success() && !out.timed_out => {
            let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !branch.is_empty() {
                branch
            } else {
                "main".to_string()
            }
        }
        _ => "main".to_string(),
    }
}

pub(super) async fn pick_folder(initial_dir: Option<String>) -> Value {
    #[cfg(windows)]
    {
        if FOLDER_PICKER_ACTIVE
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_err()
        {
            return json!({
                "ok": false,
                "action": "pick_folder",
                "error": "A folder picker is already open"
            });
        }
        // The modal COM dialog needs its own STA thread. Using a dedicated
        // thread also lets the bridge shut down if the picker is still open.
        let (tx, rx) = oneshot::channel();
        let worker = std::thread::Builder::new()
            .name("alphacode-folder-picker".into())
            .spawn(move || {
                let lease = FolderPickerLease;
                let result = pick_folder_windows(initial_dir.as_deref());
                drop(lease);
                let _ = tx.send(result);
            });
        let result = match worker {
            Ok(_) => rx
                .await
                .context("Folder picker closed unexpectedly")
                .and_then(|result| result),
            Err(error) => {
                FOLDER_PICKER_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
                Err(error).context("Could not open the folder picker")
            }
        };
        match result {
            Ok(Some(path)) => {
                json!({"ok": true, "action": "pick_folder", "path": path, "cancelled": false})
            }
            Ok(None) => json!({"ok": true, "action": "pick_folder", "cancelled": true}),
            Err(error) => {
                json!({"ok": false, "action": "pick_folder", "error": format!("{error:#}")})
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = initial_dir;
        json!({"ok": false, "action": "pick_folder", "error": "Folder picker is only supported on Windows"})
    }
}

#[cfg(windows)]
pub(super) fn pick_folder_windows(initial_dir: Option<&str>) -> Result<Option<String>> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, w};

    struct ComApartment;
    impl Drop for ComApartment {
        fn drop(&mut self) {
            // This guard is created and dropped on the picker thread.
            unsafe { CoUninitialize() };
        }
    }

    // The dialog and its returned COM object are confined to this STA. The
    // shell allocates the displayed path, which we copy before freeing it.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = ComApartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(w!("Select AlphaCode Workspace Folder"))?;
        let start_dir = initial_dir
            .map(PathBuf::from)
            .filter(|path| {
                path.is_dir()
                    && !is_program_install_dir(path)
                    && !super::workspace_state::is_generic_os_launch_dir(path)
            })
            .or_else(|| {
                std::env::var_os("ALPHACODE_GUI_LAUNCH_DIR")
                    .map(PathBuf::from)
                    .filter(|path| {
                        path.is_dir()
                            && !is_program_install_dir(path)
                            && !super::workspace_state::is_generic_os_launch_dir(path)
                    })
            })
            .or_else(|| {
                std::env::current_dir().ok().filter(|path| {
                    path.is_dir()
                        && !is_program_install_dir(path)
                        && !super::workspace_state::is_generic_os_launch_dir(path)
                })
            })
            // A shortcut can launch from the installation directory, which
            // is deliberately not a workspace. In that first-run case, open
            // a useful browsing location without binding it as the project.
            .or_else(|| dirs::home_dir().filter(|path| path.is_dir()));
        if let Some(current_dir) = start_dir {
            let current_dir_wide: Vec<u16> = current_dir
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            if current_dir.is_dir()
                && let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                    windows::core::PCWSTR(current_dir_wide.as_ptr()),
                    None,
                )
            {
                let _ = dialog.SetFolder(&folder);
            }
        }
        let owner = crate::cli::gui::desktop::dialog_owner_hwnd()
            .filter(|hwnd| *hwnd != 0)
            .map(|hwnd| windows::Win32::Foundation::HWND(hwnd as *mut std::ffi::c_void));
        // Activate the owning app on the GUI thread before showing a modal
        // dialog from this STA worker. Windows can reject foreground requests
        // made directly from a background thread.
        if owner.is_some() {
            // Foreground activation is best-effort: Windows may refuse it
            // depending on focus policy, but an owned modal dialog should
            // still be allowed to open and remain attached to its owner.
            let _ = crate::cli::gui::desktop::activate_dialog_owner();
        }
        // The event-loop grants this bridge process foreground permission.
        // Re-assert the owner immediately before Show so Windows applies the
        // permission to the COM dialog's activation, not just the parent.
        if let Some(owner) = owner {
            use windows::Win32::UI::WindowsAndMessaging::{
                BringWindowToTop, SW_RESTORE, SetForegroundWindow, ShowWindow,
            };
            let _ = ShowWindow(owner, SW_RESTORE);
            let _ = BringWindowToTop(owner);
            // Windows may reject foreground activation due to focus policy.
            // The dialog remains owned by the app and should still be shown.
            let _ = SetForegroundWindow(owner);
        }
        match dialog.Show(owner) {
            Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => {
                return Ok(None);
            }
            result => result?,
        }
        let item = dialog.GetResult()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some(path?))
    }
}

pub(super) fn lexically_normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

pub(super) fn canonicalize_workspace_root(workspace: &Path) -> Result<PathBuf> {
    if !workspace.is_dir() {
        bail!("Workspace directory not found: {}", workspace.display());
    }
    workspace.canonicalize().with_context(|| {
        format!(
            "Cannot resolve workspace directory: {}",
            workspace.display()
        )
    })
}

pub(super) fn validate_requested_rel_or_abs(requested: &str) -> Result<&str> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        bail!("File path is required");
    }
    if trimmed.contains('\0') {
        bail!("Invalid path: NUL byte is not allowed");
    }
    Ok(trimmed)
}

pub(super) fn resolve_existing_in_workspace(workspace: &Path, requested: &str) -> Result<PathBuf> {
    let requested = validate_requested_rel_or_abs(requested)?;
    let canonical_dir = canonicalize_workspace_root(workspace)?;
    let target_path = if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        canonical_dir.join(requested)
    };
    let canonical_target = target_path
        .canonicalize()
        .map_err(|_| anyhow::anyhow!("Path not found: {}", target_path.display()))?;
    if !canonical_target.starts_with(&canonical_dir) {
        bail!("Access denied: path is outside the active workspace");
    }
    Ok(canonical_target)
}

pub(super) fn resolve_target_in_workspace(
    workspace: &Path,
    requested: &str,
) -> Result<(PathBuf, PathBuf)> {
    let requested = validate_requested_rel_or_abs(requested)?;
    let canonical_dir = canonicalize_workspace_root(workspace)?;
    let raw_target = if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        canonical_dir.join(requested)
    };
    let normalized = lexically_normalize_path(&raw_target);
    if !normalized.starts_with(&canonical_dir) {
        bail!("Access denied: path is outside the active workspace");
    }

    // Walk up to the deepest existing ancestor so symlinked directories cannot escape.
    let mut existing = normalized.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name.to_os_string());
                existing = parent;
            }
            _ => bail!("Access denied: path has no valid workspace ancestor"),
        }
    }
    let canonical_ancestor = existing
        .canonicalize()
        .with_context(|| format!("Cannot resolve ancestor directory: {}", existing.display()))?;
    if !canonical_ancestor.starts_with(&canonical_dir) {
        bail!("Access denied: path resolves outside the active workspace");
    }
    let mut resolved = canonical_ancestor;
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    if !resolved.starts_with(&canonical_dir) {
        bail!("Access denied: path is outside the active workspace");
    }
    Ok((canonical_dir, resolved))
}

pub(crate) fn write_file_in_workspace(
    workspace: &Path,
    requested: &str,
    content: &str,
    expected: Option<&str>,
) -> Result<Value> {
    let limit = if expected.is_some() {
        MAX_FILE_READ_BYTES
    } else {
        MAX_FILE_WRITE_BYTES
    };
    if content.len() > limit || expected.is_some_and(|text| text.len() > limit) {
        bail!("File content exceeds maximum allowed size of {limit} bytes");
    }
    let (canonical_dir, target) = resolve_target_in_workspace(workspace, requested)?;
    if target == canonical_dir || target.is_dir() {
        bail!("Target path is a directory, not a file");
    }
    if let Some(expected) = expected {
        save_workspace_edit(&target, expected.as_bytes(), content.as_bytes())?;
    } else {
        if let Some(parent) = target.parent()
            && !parent.exists()
        {
            if !parent.starts_with(&canonical_dir) {
                bail!("Access denied: parent directory is outside the active workspace");
            }
            std::fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create parent directory: {}", parent.display())
            })?;
        }
        std::fs::write(&target, content.as_bytes())
            .with_context(|| format!("Failed to write file: {}", target.display()))?;
    }
    Ok(json!({
        "ok": true,
        "action": "write_file",
        "path": requested.trim(),
        "bytes_written": content.len(),
    }))
}

/// Compare against the reviewed version on the bridge and publish a complete
/// replacement. A failed write leaves the existing file in place.
pub(super) fn save_workspace_edit(target: &Path, expected: &[u8], content: &[u8]) -> Result<()> {
    use std::io::{Read, Write};

    const CONFLICT: &str =
        "This file changed on disk. Copy your edits and reopen the file before saving.";
    let parent = target.parent().context("File has no parent directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("Could not prepare a save in {}", parent.display()))?;
    temporary.write_all(content)?;
    temporary.as_file().sync_all()?;

    let current = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(target)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(CONFLICT)
            } else {
                anyhow::Error::new(error).context("Could not open the file for saving")
            }
        })?;
    let metadata = current.metadata()?;
    let cap = expected.len().max(content.len());
    if !metadata.is_file() || metadata.len() > cap as u64 {
        bail!(CONFLICT);
    }
    let mut bytes = Vec::new();
    current.take((cap + 1) as u64).read_to_end(&mut bytes)?;
    // A response lost after a successful save can be retried safely.
    if bytes.as_slice() == content {
        return Ok(());
    }
    if bytes.as_slice() != expected {
        bail!(CONFLICT);
    }
    std::fs::set_permissions(temporary.path(), metadata.permissions())?;
    temporary
        .persist(target)
        .map_err(|error| error.error)
        .with_context(|| format!("Could not replace {}", target.display()))?;
    Ok(())
}

pub(crate) fn create_file_in_workspace(
    workspace: &Path,
    requested: &str,
    content: &str,
) -> Result<Value> {
    if content.len() > MAX_FILE_WRITE_BYTES {
        bail!(
            "File content exceeds maximum allowed size of {} bytes",
            MAX_FILE_WRITE_BYTES
        );
    }
    let (canonical_dir, target) = resolve_target_in_workspace(workspace, requested)?;
    if target == canonical_dir {
        bail!("Cannot overwrite workspace root");
    }
    if target.exists() {
        bail!("Path already exists: {}", requested.trim());
    }
    if let Some(parent) = target.parent()
        && !parent.exists()
    {
        if !parent.starts_with(&canonical_dir) {
            bail!("Access denied: parent directory is outside the active workspace");
        }
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create parent directory: {}", parent.display()))?;
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .with_context(|| format!("Failed to create file: {}", target.display()))?;
    file.write_all(content.as_bytes())
        .with_context(|| format!("Failed to write file: {}", target.display()))?;
    Ok(json!({
        "ok": true,
        "action": "create_file",
        "path": requested.trim(),
        "bytes_written": content.len(),
    }))
}

pub(crate) fn create_dir_in_workspace(workspace: &Path, requested: &str) -> Result<Value> {
    let (canonical_dir, target) = resolve_target_in_workspace(workspace, requested)?;
    if target == canonical_dir {
        bail!("Directory already exists");
    }
    if target.exists() {
        bail!("Path already exists: {}", requested.trim());
    }
    std::fs::create_dir_all(&target)
        .with_context(|| format!("Failed to create directory: {}", target.display()))?;
    Ok(json!({
        "ok": true,
        "action": "create_dir",
        "path": requested.trim(),
    }))
}

pub(crate) fn delete_path_in_workspace(workspace: &Path, requested: &str) -> Result<Value> {
    let canonical_dir = canonicalize_workspace_root(workspace)?;
    let target = resolve_existing_in_workspace(workspace, requested)?;
    if target == canonical_dir {
        bail!("Access denied: cannot delete the workspace root");
    }
    let kind = if target.is_dir() {
        std::fs::remove_dir_all(&target)
            .with_context(|| format!("Failed to delete directory: {}", target.display()))?;
        "dir"
    } else {
        std::fs::remove_file(&target)
            .with_context(|| format!("Failed to delete file: {}", target.display()))?;
        "file"
    };
    Ok(json!({
        "ok": true,
        "action": "delete_path",
        "path": requested.trim(),
        "kind": kind,
    }))
}

pub(crate) fn rename_path_in_workspace(
    workspace: &Path,
    old_requested: &str,
    new_requested: &str,
) -> Result<Value> {
    let canonical_dir = canonicalize_workspace_root(workspace)?;
    let old_target = resolve_existing_in_workspace(workspace, old_requested)?;
    if old_target == canonical_dir {
        bail!("Access denied: cannot rename the workspace root");
    }
    let (_, new_target) = resolve_target_in_workspace(workspace, new_requested)?;
    if new_target == canonical_dir {
        bail!("Access denied: destination cannot be the workspace root");
    }
    if new_target.exists() {
        bail!("Destination already exists: {}", new_requested.trim());
    }
    if let Some(parent) = new_target.parent()
        && !parent.exists()
    {
        if !parent.starts_with(&canonical_dir) {
            bail!("Access denied: destination parent is outside the active workspace");
        }
        std::fs::create_dir_all(parent).with_context(|| {
            format!("Failed to create destination parent: {}", parent.display())
        })?;
    }
    std::fs::rename(&old_target, &new_target).with_context(|| {
        format!(
            "Failed to rename {} -> {}",
            old_target.display(),
            new_target.display()
        )
    })?;
    Ok(json!({
        "ok": true,
        "action": "rename_path",
        "path": old_requested.trim(),
        "new_path": new_requested.trim(),
    }))
}

pub(super) fn cap_utf8_bytes(bytes: &[u8], cap: usize) -> (String, bool) {
    if bytes.len() <= cap {
        return (String::from_utf8_lossy(bytes).into_owned(), false);
    }
    let mut text = String::from_utf8_lossy(&bytes[..cap]).into_owned();
    text.push_str("\n…[output truncated]");
    (text, true)
}

/// Output of a bounded subprocess run: at most `cap + 1` bytes kept per
/// stream (the extra byte lets [`cap_utf8_bytes`] prove truncation),
/// the rest drained and discarded so a chatty child never blocks on a
/// full pipe.
struct CappedOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// A pipe reader was still blocked after the drain budget (a
    /// grandchild inherited the pipe) and was abandoned.
    drain_truncated: bool,
    timed_out: bool,
}

/// Run `cmd` with a total timeout and capped output.
///
/// On timeout the whole process tree is killed where the platform
/// allows (Unix process group, Windows tree kill via the platform
/// helper), not just the direct child: a grandchild holding the stdout
/// pipe otherwise keeps the reader tasks — and this call — alive long
/// past the timeout. Pipe draining after exit/kill is likewise bounded;
/// buffered output is snapshotted either way.
async fn run_capped(
    mut cmd: tokio::process::Command,
    timeout: Duration,
    cap: usize,
) -> std::io::Result<CappedOutput> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.as_std_mut().process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.as_std_mut()
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;

    fn spawn_reader(
        mut pipe: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        cap: usize,
    ) -> (tokio::task::JoinHandle<()>, Arc<Mutex<Vec<u8>>>) {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&buffer);
        let task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt as _;
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let mut buf = sink.lock().unwrap_or_else(|e| e.into_inner());
                if buf.len() <= cap {
                    let take = (cap + 1).saturating_sub(buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
        });
        (task, buffer)
    }

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("missing stdout pipe"))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| std::io::Error::other("missing stderr pipe"))?;
    let (mut stdout_task, stdout_buf) = spawn_reader(stdout_pipe, cap);
    let (mut stderr_task, stderr_buf) = spawn_reader(stderr_pipe, cap);

    let (status, timed_out) = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(result) => (result?, false),
        Err(_) => {
            // Kill the tree, not just the shell: grandchildren inherit
            // the pipes and would keep the readers (and any work they
            // are doing) alive past the timeout.
            let tree_killed = child
                .id()
                .is_some_and(|pid| crate::platform::signal_detached_process_group(pid, 9).is_ok());
            if !tree_killed {
                let _ = child.kill().await;
            }
            let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| std::io::Error::other("timed-out process did not exit"))?;
            (status, true)
        }
    };

    // Bounded drain: normally EOF is immediate once the tree is dead.
    let drained = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = (&mut stdout_task).await;
        let _ = (&mut stderr_task).await;
    })
    .await
    .is_ok();
    if !drained {
        stdout_task.abort();
        stderr_task.abort();
    }

    let stdout = stdout_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let stderr = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(CappedOutput {
        status,
        stdout,
        stderr,
        drain_truncated: !drained,
        timed_out,
    })
}

/// `git <args>` in `dir`, bounded in time and output bytes. Replaces
/// uncapped `.output().await` calls, where a huge diff (or a hung git)
/// could stall the bridge and balloon memory.
async fn git_output_capped(
    dir: &Path,
    args: &[&str],
    timeout: Duration,
    cap: usize,
) -> std::io::Result<CappedOutput> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args).current_dir(dir);
    run_capped(cmd, timeout, cap).await
}

const GIT_DIFF_TIMEOUT: Duration = Duration::from_secs(15);
const GIT_DIFF_CAP: usize = 1024 * 1024;
const GIT_STATUS_CAP: usize = 256 * 1024;
const GIT_ACTION_TIMEOUT: Duration = Duration::from_secs(60);
const GIT_SMALL_CAP: usize = 64 * 1024;

pub(crate) async fn shell_exec_in_workspace(
    workspace: &Path,
    command: &str,
    timeout_ms: Option<u64>,
    max_output_bytes: Option<usize>,
) -> Result<Value> {
    let command = command.trim();
    if command.is_empty() {
        bail!("Command is required");
    }
    if command.len() > 32 * 1024 {
        bail!("Command exceeds 32KB limit");
    }
    let canonical_dir = canonicalize_workspace_root(workspace)?;
    let timeout_ms = timeout_ms
        .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
        .clamp(500, MAX_SHELL_TIMEOUT_MS);
    let max_output = max_output_bytes
        .unwrap_or(DEFAULT_SHELL_OUTPUT_BYTES)
        .clamp(1024, MAX_SHELL_OUTPUT_BYTES);

    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", command]);
        c
    };

    cmd.current_dir(&canonical_dir);
    crate::alphacode_core::env::strip_internal_env(&mut cmd);

    let started = Instant::now();
    // Bounded runner: tree kill on timeout and a bounded pipe drain, so
    // a grandchild inheriting stdout cannot hang the bridge past the
    // timeout the caller asked for.
    let out = run_capped(cmd, Duration::from_millis(timeout_ms), max_output)
        .await
        .with_context(|| format!("Failed to run shell in {}", canonical_dir.display()))?;
    let duration_ms = started.elapsed().as_millis() as u64;
    let exit_code = if out.timed_out {
        -1
    } else {
        out.status.code().unwrap_or(-1)
    };
    let (stdout, out_trunc) = cap_utf8_bytes(&out.stdout, max_output);
    let (stderr, err_trunc) = cap_utf8_bytes(&out.stderr, max_output);

    Ok(json!({
        "ok": !out.timed_out && exit_code == 0,
        "action": "shell_exec",
        "command": command,
        "working_dir": canonical_dir.display().to_string(),
        "exit_code": exit_code,
        "stdout": stdout,
        "stderr": stderr,
        "duration_ms": duration_ms,
        "timed_out": out.timed_out,
        "truncated": out_trunc || err_trunc || out.drain_truncated,
    }))
}

pub(crate) fn validate_git_pathspec(workspace: &Path, raw: &str) -> Result<String> {
    let trimmed = validate_requested_rel_or_abs(raw)?;
    if trimmed.starts_with('-') {
        bail!("Invalid git pathspec");
    }
    let (canonical_dir, target) = resolve_target_in_workspace(workspace, trimmed)?;
    let rel = target
        .strip_prefix(&canonical_dir)
        .context("Path is outside workspace")?;
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    if rel_str.is_empty() || rel_str.starts_with('-') {
        bail!("Invalid git pathspec");
    }
    Ok(rel_str)
}

pub(super) async fn git_action_in_workspace(
    workspace: &Path,
    op: &str,
    path: Option<&str>,
    message: Option<&str>,
) -> Result<Value> {
    let canonical_dir = canonicalize_workspace_root(workspace)?;
    let op = op.trim().to_ascii_lowercase();
    let args: Vec<String>;

    // Bounded diff/status snapshot for the response payload.
    async fn diff_and_status(dir: &Path) -> (String, String, bool) {
        let (diff, status) = tokio::join!(
            git_output_capped(dir, &["diff", "HEAD"], GIT_DIFF_TIMEOUT, GIT_DIFF_CAP),
            git_output_capped(
                dir,
                &["status", "--porcelain"],
                GIT_DIFF_TIMEOUT,
                GIT_STATUS_CAP
            )
        );
        let (diff, diff_trunc) = diff
            .map(|o| cap_utf8_bytes(&o.stdout, GIT_DIFF_CAP))
            .unwrap_or_default();
        let (status, status_trunc) = status
            .map(|o| cap_utf8_bytes(&o.stdout, GIT_STATUS_CAP))
            .unwrap_or_default();
        (diff, status, diff_trunc || status_trunc)
    }

    match op.as_str() {
        "stage" => {
            if let Some(p) = path.map(str::trim).filter(|p| !p.is_empty()) {
                let rel = validate_git_pathspec(&canonical_dir, p)?;
                args = vec!["add".into(), "--".into(), rel];
            } else {
                args = vec!["add".into(), "-A".into()];
            }
        }
        "unstage" => {
            if let Some(p) = path.map(str::trim).filter(|p| !p.is_empty()) {
                let rel = validate_git_pathspec(&canonical_dir, p)?;
                args = vec!["reset".into(), "-q".into(), "HEAD".into(), "--".into(), rel];
            } else {
                args = vec!["reset".into(), "-q".into(), "HEAD".into()];
            }
        }
        "discard" => {
            let p = path
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .context("File path is required for git discard")?;
            let rel = validate_git_pathspec(&canonical_dir, p)?;
            // Check if the path is untracked; if so, remove it safely within workspace.
            let untracked = git_output_capped(
                &canonical_dir,
                &["ls-files", "--others", "--exclude-standard", "--", &rel],
                GIT_DIFF_TIMEOUT,
                GIT_SMALL_CAP,
            )
            .await
            .ok()
            .is_some_and(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty());
            if untracked {
                let _ = delete_path_in_workspace(&canonical_dir, &rel)?;
                let (diff_out, status_out, truncated) = diff_and_status(&canonical_dir).await;
                let git_branch = git_current_branch(&canonical_dir).await;
                return Ok(json!({
                    "ok": true,
                    "action": "git_action",
                    "git_op": op,
                    "working_dir": canonical_dir.display().to_string(),
                    "stdout": format!("Removed untracked {rel}"),
                    "stderr": "",
                    "diff": diff_out,
                    "status": status_out,
                    "truncated": truncated,
                    "git_branch": git_branch,
                }));
            }
            args = vec!["checkout".into(), "--".into(), rel];
        }
        "commit" => {
            let msg = message
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .context("Commit message is required")?;
            if msg.len() > 4096 {
                bail!("Commit message must be 4096 characters or fewer");
            }
            if let Err(denial) = crate::alphacode_app_core::secret_management::outbound_secret_gate(
                "the commit message",
                msg,
            ) {
                bail!("{denial}");
            }
            args = vec!["commit".into(), "-m".into(), msg.to_string()];
        }
        other => bail!("Unsupported git_op `{other}`; expected stage, unstage, discard, or commit"),
    }

    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = git_output_capped(&canonical_dir, &arg_refs, GIT_ACTION_TIMEOUT, GIT_SMALL_CAP)
        .await
        .context("Failed to execute git")?;
    if out.timed_out {
        bail!("git {op} timed out after {GIT_ACTION_TIMEOUT:?}");
    }
    let (stdout, stdout_trunc) = cap_utf8_bytes(&out.stdout, GIT_SMALL_CAP);
    let (stderr, stderr_trunc) = cap_utf8_bytes(&out.stderr, GIT_SMALL_CAP);
    if !out.status.success() {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else if !stdout.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            format!("git {op} failed with exit code {:?}", out.status.code())
        };
        bail!("{detail}");
    }

    let (diff_out, status_out, snapshot_trunc) = diff_and_status(&canonical_dir).await;
    let git_branch = git_current_branch(&canonical_dir).await;

    Ok(json!({
        "ok": true,
        "action": "git_action",
        "git_op": op,
        "working_dir": canonical_dir.display().to_string(),
        "stdout": stdout,
        "stderr": stderr,
        "diff": diff_out,
        "status": status_out,
        "truncated": stdout_trunc || stderr_trunc || snapshot_trunc,
        "git_branch": git_branch,
    }))
}

impl Bridge {
    pub(super) async fn diff(&self, custom_dir: Option<&str>, selected: Option<&str>) -> Value {
        let directory = self.resolve_workspace_dir(custom_dir, selected);
        // Bounded in time and bytes: a huge diff or a hung git must not
        // stall the bridge or balloon the payload. Truncation is marked
        // in-band by cap_utf8_bytes and flagged in the response.
        let git = |args: &'static [&'static str], cap: usize| {
            let mut full: Vec<&str> = vec!["-c", "core.quotepath=false"];
            full.extend_from_slice(args);
            let dir = directory.clone();
            async move {
                let refs: Vec<&str> = full;
                git_output_capped(&dir, &refs, GIT_DIFF_TIMEOUT, cap).await
            }
        };
        let (diff_out, status_out) = tokio::join!(
            git(&["diff", "--no-ext-diff", "HEAD"], GIT_DIFF_CAP),
            git(
                &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
                GIT_STATUS_CAP
            )
        );
        let status = match status_out {
            Ok(output) if output.timed_out => {
                return json!({"ok": false, "action": "diff", "error": "git status timed out"});
            }
            Ok(output) if output.status.success() => output.stdout,
            Ok(output) => {
                let error = String::from_utf8_lossy(&output.stderr);
                return json!({"ok": false, "action": "diff", "error": error.trim()});
            }
            Err(error) => return json!({"ok": false, "action": "diff", "error": error.to_string()}),
        };
        let diff_out = match diff_out {
            Ok(output) if output.status.success() || output.timed_out => Ok(output),
            Ok(output) => match git(&["rev-parse", "--verify", "HEAD"], GIT_SMALL_CAP).await {
                Ok(head) if !head.status.success() => {
                    git(&["diff", "--no-ext-diff", "--cached"], GIT_DIFF_CAP).await
                }
                _ => Ok(output),
            },
            Err(error) => Err(error),
        };
        let diff = match diff_out {
            Ok(output) if output.timed_out => {
                return json!({"ok": false, "action": "diff", "error": "git diff timed out"});
            }
            Ok(output) if output.status.success() => output.stdout,
            Ok(output) => {
                let error = String::from_utf8_lossy(&output.stderr);
                return json!({"ok": false, "action": "diff", "error": error.trim()});
            }
            Err(error) => return json!({"ok": false, "action": "diff", "error": error.to_string()}),
        };

        let (diff, diff_trunc) = cap_utf8_bytes(&diff, GIT_DIFF_CAP);
        let (status, status_trunc) = cap_utf8_bytes(&status, GIT_STATUS_CAP);
        let git_branch = git_current_branch(&directory).await;
        json!({
            "ok": true,
            "action": "diff",
            "working_dir": directory.display().to_string(),
            "diff": diff,
            "status": status,
            "truncated": diff_trunc || status_trunc,
            "git_branch": git_branch,
        })
    }
}

impl Bridge {
    pub(super) async fn list_files(
        &self,
        custom_dir: Option<&str>,
        selected: Option<&str>,
        search_query: Option<&str>,
    ) -> Value {
        let directory = self.resolve_workspace_dir(custom_dir, selected);

        if !directory.is_dir() {
            return json!({
                "ok": false,
                "action": "files",
                "error": format!("Directory not found: {}", directory.display()),
                "files": []
            });
        }

        let dir_clone = directory.clone();
        let search_query = search_query
            .map(|query| query.trim().to_lowercase().replace('\\', "/"))
            .filter(|query| !query.is_empty());
        let entries = tokio::task::spawn_blocking(move || {
            let mut files = Vec::new();
            let mut folders = Vec::new();
            let mut ranked_matches = Vec::new();
            let walker = walkdir::WalkDir::new(&dir_clone)
                .sort_by_file_name()
                .follow_links(false)
                .into_iter()
                .filter_entry(|entry| {
                    let file_name = entry.file_name().to_string_lossy();
                    !(entry.file_type().is_dir()
                        && (file_name == ".git"
                            || file_name == "target"
                            || file_name == "node_modules"
                            || file_name == ".next"
                            || file_name == "dist"
                            || file_name == ".turbo"
                            || file_name == ".cache"
                            || file_name == ".system_generated"))
                });

            for entry in walker.into_iter().skip(1) {
                let entry = entry?;
                let Ok(relative) = entry.path().strip_prefix(&dir_clone) else {
                    continue;
                };
                let relative = relative.to_string_lossy().replace('\\', "/");
                if entry.file_type().is_file() && search_query.is_some() {
                    let query = search_query.as_deref().unwrap_or_default();
                    let normalized = relative.to_lowercase();
                    if normalized.contains(query) {
                        let filename = normalized.rsplit('/').next().unwrap_or(&normalized);
                        let rank = if normalized == query {
                            0
                        } else if filename == query {
                            1
                        } else if filename.starts_with(query) {
                            2
                        } else if normalized.starts_with(query) {
                            3
                        } else if filename.contains(query) {
                            4
                        } else {
                            5
                        };
                        ranked_matches.push((rank, filename.len(), normalized, relative));
                    }
                } else if entry.file_type().is_file() {
                    files.push(relative);
                } else if entry.file_type().is_dir() {
                    folders.push(relative);
                }
                if search_query.is_none() && files.len() + folders.len() >= 1000 {
                    return Ok::<_, walkdir::Error>((files, folders, true));
                }
            }
            let mut limited = false;
            if search_query.is_some() {
                ranked_matches
                    .sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
                limited = ranked_matches.len() > 1000;
                files = ranked_matches
                    .into_iter()
                    .take(1000)
                    .map(|item| item.3)
                    .collect();
            }
            Ok((files, folders, limited))
        })
        .await;
        let (files, folders, limited) = match entries {
            Ok(Ok(entries)) => entries,
            Ok(Err(error)) => {
                return json!({"ok": false, "action": "files", "error": error.to_string()});
            }
            Err(error) => {
                return json!({"ok": false, "action": "files", "error": error.to_string()});
            }
        };

        json!({
            "ok": true,
            "action": "files",
            "working_dir": directory.display().to_string(),
            "files": files,
            "folders": folders,
            "limited": limited,
        })
    }
}

impl Bridge {
    pub(super) async fn read_file(
        &self,
        path: Option<&str>,
        custom_dir: Option<&str>,
        selected: Option<&str>,
    ) -> Value {
        let requested = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => p,
            None => {
                return json!({
                    "ok": false,
                    "action": "read_file",
                    "error": "File path is required"
                });
            }
        };

        let directory = self.resolve_workspace_dir(custom_dir, selected);
        let canonical_target = match resolve_existing_in_workspace(&directory, requested) {
            Ok(path) => path,
            Err(err) => {
                return json!({
                    "ok": false,
                    "action": "read_file",
                    "path": requested,
                    "error": format!("{err:#}")
                });
            }
        };

        if !canonical_target.is_file() {
            return json!({
                "ok": false,
                "action": "read_file",
                "path": requested,
                "error": format!("File not found: {}", canonical_target.display())
            });
        }

        let read = async {
            use tokio::io::AsyncReadExt;
            let file = tokio::fs::File::open(&canonical_target).await?;
            let mut bytes = Vec::new();
            file.take((MAX_FILE_READ_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .await?;
            anyhow::ensure!(
                bytes.len() <= MAX_FILE_READ_BYTES,
                "File exceeds the desktop editor's {} KiB limit",
                MAX_FILE_READ_BYTES / 1024
            );
            anyhow::ensure!(
                !bytes.contains(&0),
                "The desktop editor only opens UTF-8 text files"
            );
            String::from_utf8(bytes).context("The desktop editor only opens UTF-8 text files")
        }
        .await;
        match read {
            Ok(content) => {
                json!({"ok": true, "action": "read_file", "path": requested, "content": content})
            }
            Err(error) => {
                json!({"ok": false, "action": "read_file", "path": requested, "error": error.to_string()})
            }
        }
    }
}

impl Bridge {
    pub(super) async fn workspace_file_metadata(&self, request: &BridgeRequest) -> Value {
        const MAX_ATTACH_BYTES: u64 = 64 * 1024 * 1024;
        let result = async {
            let requested = request.path.as_deref().context("File path is required")?;
            // Metadata callers supply the artifact's recorded workspace. Do not
            // let a selected chat session override it after the user switches chats.
            let workspace = self.resolve_workspace_dir(request.working_dir.as_deref(), None);
            let path = resolve_existing_in_workspace(&workspace, requested)?;
            anyhow::ensure!(path.is_file(), "Choose a regular file to attach");
            let metadata = tokio::fs::metadata(path).await?;
            let file_size = metadata.len();
            anyhow::ensure!(file_size > 0, "Empty files cannot be attached");
            anyhow::ensure!(
                file_size <= MAX_ATTACH_BYTES,
                "This file exceeds the 64 MiB chat attachment limit"
            );
            Ok::<_, anyhow::Error>(
                json!({ "ok": true, "action": "workspace_file_metadata", "file_size": file_size }),
            )
        }
        .await;
        result.unwrap_or_else(|error| json!({"ok": false, "action": "workspace_file_metadata", "error": format!("{error:#}")}))
    }

    pub(super) async fn download_workspace_file(&self, request: &BridgeRequest) -> Value {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use tokio::io::{AsyncReadExt, AsyncSeekExt};

        const MAX_DOWNLOAD_BYTES: usize = 128 * 1024 * 1024;
        const MAX_CHUNK_BYTES: usize = 1024 * 1024;
        let result = async {
            let requested = request.path.as_deref().context("File path is required")?;
            let workspace = self.resolve_workspace_dir(
                request.working_dir.as_deref(),
                request.session_id.as_deref(),
            );
            let path = resolve_existing_in_workspace(&workspace, requested)?;
            anyhow::ensure!(path.is_file(), "Choose a regular file to download");
            let mut file = tokio::fs::File::open(path).await?;
            let file_size = file.metadata().await?.len();
            anyhow::ensure!(
                file_size <= MAX_DOWNLOAD_BYTES as u64,
                "This file exceeds the 128 MiB chat download limit"
            );
            let offset = request.offset.unwrap_or(0);
            let byte_count = request
                .byte_count
                .unwrap_or(MAX_CHUNK_BYTES)
                .min(MAX_CHUNK_BYTES);
            anyhow::ensure!(offset <= file_size, "Download offset is outside the file");
            let count = byte_count.min((file_size - offset) as usize);
            file.seek(std::io::SeekFrom::Start(offset)).await?;
            let mut bytes = vec![0; count];
            file.read_exact(&mut bytes).await?;
            Ok::<_, anyhow::Error>(json!({
                "ok": true,
                "action": "download_workspace_file",
                "file_size": file_size,
                "offset": offset,
                "data": STANDARD.encode(bytes),
            }))
        }
        .await;
        result.unwrap_or_else(|error| json!({"ok": false, "action": "download_workspace_file", "error": format!("{error:#}")}))
    }

    pub(super) async fn preview_media(&self, request: &BridgeRequest) -> Value {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use tokio::io::AsyncReadExt;

        const MAX_MEDIA_BYTES: usize = 16 * 1024 * 1024;
        let result = async {
            let requested = request.path.as_deref().context("File path is required")?;
            let workspace = self.resolve_workspace_dir(
                request.working_dir.as_deref(),
                request.session_id.as_deref(),
            );
            let path = resolve_existing_in_workspace(&workspace, requested)?;
            anyhow::ensure!(path.is_file(), "Choose a regular file to preview");
            let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
            let mime = match extension.to_ascii_lowercase().as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "gif" => "image/gif",
                "webp" => "image/webp",
                "avif" => "image/avif",
                "mp4" | "m4v" => "video/mp4",
                "webm" => "video/webm",
                "ogv" => "video/ogg",
                "pdf" => "application/pdf",
                _ => bail!("This file format does not have a media preview"),
            };
            let file = tokio::fs::File::open(path).await?;
            anyhow::ensure!(
                file.metadata().await?.len() <= MAX_MEDIA_BYTES as u64,
                "This file exceeds the 16 MiB preview limit"
            );
            let mut bytes = Vec::new();
            file.take((MAX_MEDIA_BYTES + 1) as u64).read_to_end(&mut bytes).await?;
            anyhow::ensure!(bytes.len() <= MAX_MEDIA_BYTES, "This file exceeds the 16 MiB preview limit");
            anyhow::ensure!(!bytes.is_empty(), "This file is empty");
            anyhow::ensure!(mime != "application/pdf" || bytes.starts_with(b"%PDF-"), "This file does not contain a PDF");
            Ok::<_, anyhow::Error>(json!({"ok": true, "action": "preview_media", "mime": mime, "data": STANDARD.encode(bytes)}))
        }.await;
        result.unwrap_or_else(
            |error| json!({"ok": false, "action": "preview_media", "error": format!("{error:#}")}),
        )
    }
}

impl Bridge {
    pub(super) async fn write_file(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let path = request.path.clone().unwrap_or_default();
        let content = request.content.clone().unwrap_or_default();
        let expected = request.expected_content.clone();
        match tokio::task::spawn_blocking(move || {
            write_file_in_workspace(&workspace, &path, &content, expected.as_deref())
        })
        .await
        {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                json!({"ok": false, "action": "write_file", "error": format!("{err:#}")})
            }
            Err(err) => json!({"ok": false, "action": "write_file", "error": format!("{err}")}),
        }
    }
}

impl Bridge {
    pub(super) async fn create_file(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let path = request.path.clone().unwrap_or_default();
        let content = request.content.clone().unwrap_or_default();
        match tokio::task::spawn_blocking(move || {
            create_file_in_workspace(&workspace, &path, &content)
        })
        .await
        {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                json!({"ok": false, "action": "create_file", "error": format!("{err:#}")})
            }
            Err(err) => json!({"ok": false, "action": "create_file", "error": format!("{err}")}),
        }
    }
}

impl Bridge {
    pub(super) async fn create_dir(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let path = request.path.clone().unwrap_or_default();
        match tokio::task::spawn_blocking(move || create_dir_in_workspace(&workspace, &path)).await
        {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                json!({"ok": false, "action": "create_dir", "error": format!("{err:#}")})
            }
            Err(err) => json!({"ok": false, "action": "create_dir", "error": format!("{err}")}),
        }
    }
}

impl Bridge {
    pub(super) async fn delete_path(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let path = request.path.clone().unwrap_or_default();
        match tokio::task::spawn_blocking(move || delete_path_in_workspace(&workspace, &path)).await
        {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                json!({"ok": false, "action": "delete_path", "error": format!("{err:#}")})
            }
            Err(err) => json!({"ok": false, "action": "delete_path", "error": format!("{err}")}),
        }
    }
}

impl Bridge {
    pub(super) async fn rename_path(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let old_path = request.path.clone().unwrap_or_default();
        let new_path = request.new_path.clone().unwrap_or_default();
        match tokio::task::spawn_blocking(move || {
            rename_path_in_workspace(&workspace, &old_path, &new_path)
        })
        .await
        {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                json!({"ok": false, "action": "rename_path", "error": format!("{err:#}")})
            }
            Err(err) => json!({"ok": false, "action": "rename_path", "error": format!("{err}")}),
        }
    }
}

impl Bridge {
    pub(super) async fn git_action(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let op = request
            .git_op
            .as_deref()
            .or(request.op.as_deref())
            .unwrap_or("");
        let msg = request
            .message
            .as_deref()
            .or(request.title.as_deref())
            .or(request.prompt.as_deref());
        match git_action_in_workspace(&workspace, op, request.path.as_deref(), msg).await {
            Ok(val) => val,
            Err(err) => json!({
                "ok": false,
                "action": "git_action",
                "git_op": op,
                "error": format!("{err:#}"),
            }),
        }
    }
}

impl Bridge {
    pub(super) async fn shell_exec(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let command = request
            .command
            .as_deref()
            .or(request.prompt.as_deref())
            .unwrap_or("");
        match shell_exec_in_workspace(
            &workspace,
            command,
            request.timeout_ms,
            request.max_output_bytes,
        )
        .await
        {
            Ok(val) => val,
            Err(err) => json!({
                "ok": false,
                "action": "shell_exec",
                "error": format!("{err:#}"),
            }),
        }
    }
}
