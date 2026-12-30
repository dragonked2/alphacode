use std::path::Path;

/// Set file permissions to owner-only read/write (0o600).
/// On Windows, replaces the DACL with a protected full-control ACE for the
/// current process user so inherited or explicit access for other principals
/// cannot expose secret-bearing files.
pub fn set_permissions_owner_only(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path, perms)
    }
    #[cfg(windows)]
    {
        set_windows_acl_owner_only(path, 0)
    }
}

/// Set directory permissions to owner-only read/write/execute (0o700).
/// Windows child objects inherit the same current-user-only access rule.
///
/// On Windows the DACL replacement is memoized once per process per
/// directory: every private atomic write used to pay a parent-directory
/// `SetNamedSecurityInfoW` (plus token/ACL construction) on top of the
/// per-temp-file one, and the parent is almost always the same handful
/// of state directories. Only the *directory* hardening is memoized —
/// callers still harden each temp/secret file individually, so a file
/// created before its parent was hardened, or moved in from elsewhere,
/// is never left relying on inheritance alone. Trade-off, accepted:
/// if something outside this process loosens (or deletes and recreates)
/// a memoized directory, this process will not re-tighten it; the next
/// process start will. Unix `chmod` is a single cheap syscall and keeps
/// its re-tighten-on-every-call semantics, so it is not memoized.
pub fn set_directory_permissions_owner_only(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(path, perms)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::SUB_CONTAINERS_AND_OBJECTS_INHERIT;
        // Hold the memo lock across the hardening itself: a concurrent
        // caller for the same directory must not observe "already
        // hardened" and create secret bytes in a directory whose DACL
        // replacement is still in flight. The lock is only ever held
        // for the first hardening of each directory; memoized hits
        // take it briefly and return.
        let mut memo = HARDENED_DIRS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if memo.contains(path) {
            return Ok(());
        }
        set_windows_acl_owner_only(path, SUB_CONTAINERS_AND_OBJECTS_INHERIT)?;
        // Only success is memoized: a failed hardening is retried (and
        // its error re-reported) on the next call, exactly as before.
        memo.record(path);
        Ok(())
    }
}

/// Bound on memoized hardened directories. Past the bound, directories
/// are hardened on every call (the pre-memo behaviour) rather than
/// growing the set without limit in a process that touches many dirs.
#[cfg(any(windows, test))]
const MAX_MEMOIZED_HARDENED_DIRS: usize = 256;

/// Directories whose owner-only DACL this process has already applied.
/// Keyed by the path as spelled by the caller: a differently-spelled
/// alias of the same directory simply hardens again once, which is
/// safe (canonicalizing would cost a syscall per call to save one).
#[cfg(any(windows, test))]
#[derive(Default)]
struct HardenedDirMemo {
    dirs: std::collections::HashSet<std::path::PathBuf>,
}

#[cfg(any(windows, test))]
impl HardenedDirMemo {
    fn contains(&self, path: &Path) -> bool {
        self.dirs.contains(path)
    }

    /// Record a successful hardening. Returns false when the memo is
    /// full and the directory was not recorded (it will be hardened
    /// again next time).
    fn record(&mut self, path: &Path) -> bool {
        if self.dirs.len() >= MAX_MEMOIZED_HARDENED_DIRS && !self.dirs.contains(path) {
            return false;
        }
        self.dirs.insert(path.to_path_buf());
        true
    }
}

#[cfg(windows)]
static HARDENED_DIRS: std::sync::LazyLock<std::sync::Mutex<HardenedDirMemo>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HardenedDirMemo::default()));

#[cfg(windows)]
fn set_windows_acl_owner_only(
    path: &Path,
    inheritance: windows_sys::Win32::Security::ACE_FLAGS,
) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_ALL, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW, SetNamedSecurityInfoW,
        TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetTokenInformation, PROTECTED_DACL_SECURITY_INFORMATION,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }

    let result = (|| {
        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(std::io::Error::last_os_error());
        }

        // TOKEN_USER contains pointer-aligned data followed by its SID. A usize
        // buffer gives the cast the alignment required by the Windows ABI.
        let word = std::mem::size_of::<usize>();
        let mut token_user = vec![0usize; (needed as usize).div_ceil(word)];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                token_user.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let user = unsafe { &*(token_user.as_ptr().cast::<TOKEN_USER>()) };

        let trustee = TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: user.User.Sid.cast::<u16>(),
        };
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: GENERIC_ALL,
            grfAccessMode: SET_ACCESS,
            grfInheritance: inheritance,
            Trustee: trustee,
        };
        let mut acl = null_mut();
        let acl_status = unsafe { SetEntriesInAclW(1, &access, null(), &mut acl) };
        if acl_status != 0 {
            return Err(std::io::Error::from_raw_os_error(acl_status as i32));
        }

        let mut wide_path = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let security_status = unsafe {
            SetNamedSecurityInfoW(
                wide_path.as_mut_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null(),
            )
        };
        unsafe {
            LocalFree(acl.cast::<c_void>());
        }
        if security_status != 0 {
            return Err(std::io::Error::from_raw_os_error(security_status as i32));
        }
        Ok(())
    })();

    unsafe {
        CloseHandle(token);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn hardened_dir_memo_records_once_and_is_bounded() {
        let mut memo = HardenedDirMemo::default();
        let dir = PathBuf::from("/state/engagements");
        assert!(!memo.contains(&dir));
        assert!(memo.record(&dir));
        assert!(memo.contains(&dir));
        // Re-recording a known directory is a no-op success.
        assert!(memo.record(&dir));
        // A differently-spelled alias is a distinct key: it hardens
        // again once rather than trusting an unproven equivalence.
        assert!(!memo.contains(Path::new("state/engagements")));

        for index in 0..MAX_MEMOIZED_HARDENED_DIRS {
            memo.record(&PathBuf::from(format!("/state/dir-{index}")));
        }
        // Full: new directories are not recorded (hardened every call,
        // the pre-memo behaviour) instead of growing without bound.
        let overflow = PathBuf::from("/state/one-too-many");
        assert!(!memo.record(&overflow));
        assert!(!memo.contains(&overflow));
        // Already-recorded directories stay recorded at the bound.
        assert!(memo.record(&dir));
        assert!(memo.contains(&dir));
    }
}
