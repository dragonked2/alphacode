//! Windows fallback for panics during accessibility discovery.
use super::{AppInfo, match_app_candidates};
use anyhow::{Result, ensure};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
            IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
        },
    },
    core::BOOL,
};

// xa11y can panic while writing a diagnostic to a closed stderr. Keep
// ordinary errors (including ambiguous matches) and never retry a launch.
pub(super) fn recover<T>(
    lookup: impl FnOnce() -> Result<T>,
    fallback: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let result = {
        let _guard = crate::alphacode_core::panic_util::suppress_panic_output();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(lookup))
    };
    result.unwrap_or_else(|_| fallback())
}

struct Window {
    handle: HWND,
    pid: u32,
    title: String,
}

fn windows() -> Result<Vec<Window>> {
    unsafe extern "system" fn collect(handle: HWND, param: LPARAM) -> BOOL {
        // SAFETY: EnumWindows calls this synchronously with our live vector.
        unsafe { (*(param as *mut Vec<HWND>)).push(handle) };
        1
    }
    let mut handles = Vec::<HWND>::new();
    let mut found = Vec::new();
    // SAFETY: handles stays live throughout enumeration. Each subsequent
    // call checks its result because a window may have closed meanwhile.
    unsafe {
        if EnumWindows(Some(collect), (&mut handles as *mut Vec<HWND>) as LPARAM) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut buffer = vec![0u16; 32768];
        for handle in handles {
            if IsWindowVisible(handle) == 0 {
                continue;
            }
            let len = GetWindowTextW(handle, buffer.as_mut_ptr(), buffer.len() as i32);
            if len <= 0 {
                continue;
            }
            let mut pid = 0;
            ensure!(
                GetWindowThreadProcessId(handle, &mut pid) != 0 && pid != 0,
                "Window changed during discovery. Retry the lookup."
            );
            found.push(Window {
                handle,
                pid,
                title: String::from_utf16_lossy(&buffer[..len as usize]),
            });
        }
    }
    Ok(found)
}

pub(super) fn list() -> Result<Vec<AppInfo>> {
    let foreground = unsafe { GetForegroundWindow() };
    Ok(windows()?
        .into_iter()
        .map(|w| AppInfo {
            name: w.title,
            pid: Some(w.pid),
            is_foreground: w.handle == foreground,
            windows: Vec::new(),
        })
        .collect())
}

fn select<'a>(entries: &'a [Window], query: &str) -> Result<Option<&'a Window>> {
    let names = entries.iter().map(|w| w.title.clone()).collect::<Vec<_>>();
    let matches = match_app_candidates(&names, query);
    let Some(&first) = matches.first() else {
        return Ok(None);
    };
    let target = &entries[first];
    ensure!(
        matches.iter().all(|&i| entries[i].pid == target.pid),
        "AmbiguousApplication: '{query}' matches multiple processes. Use a more specific window title."
    );
    Ok(Some(target))
}

pub(super) fn focus(query: &str) -> Result<Option<String>> {
    let entries = windows()?;
    let Some(target) = select(&entries, query)? else {
        return Ok(None);
    };
    let hwnd = target.handle;
    // SAFETY: recheck ownership before acting on a possibly stale HWND.
    unsafe {
        let mut pid = 0;
        ensure!(
            GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid == target.pid,
            "Window changed before focus."
        );
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        ensure!(
            GetForegroundWindow() == hwnd || SetForegroundWindow(hwnd) != 0,
            "Windows declined focus for '{query}'."
        );
    }
    Ok(Some(format!("Focused application '{}'.", target.title)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_panic_uses_fallback_but_errors_do_not() {
        assert_eq!(recover(|| panic!("closed stderr"), || Ok(42)).unwrap(), 42);
        assert!(recover(|| anyhow::bail!("denied"), || Ok(42)).is_err());
        assert_eq!(recover(|| Ok(1), || panic!("unexpected retry")).unwrap(), 1);
    }

    #[test]
    fn native_spotify_discovery_preserves_process_ambiguity() {
        let window = |pid, title: &str| Window {
            handle: std::ptr::null_mut(),
            pid,
            title: title.into(),
        };
        let mut entries = vec![window(1, "Spotify Premium"), window(2, "Spotify Free")];
        assert!(select(&entries, "Spotify").is_err());
        assert!(select(&entries, "Missing").unwrap().is_none());
        entries.push(window(3, "Spotify"));
        entries.push(window(3, "Spotify"));
        assert_eq!(select(&entries, "spotify").unwrap().unwrap().pid, 3);
    }
}
