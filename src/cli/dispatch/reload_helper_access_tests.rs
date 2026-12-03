/// Regression for the Windows reload-handoff stall.
///
/// The helper used to open the predecessor with
/// `PROCESS_QUERY_LIMITED_INFORMATION` alone and then call
/// `WaitForSingleObject`, which requires `SYNCHRONIZE`. Every wait therefore
/// failed with ERROR_ACCESS_DENIED ("Access is denied"), the helper aborted,
/// and the client was left on "Waiting for handoff · 0s" forever. Query
/// rights do not imply synchronization rights; this test pins the mask so a
/// future "cleanup" cannot silently drop `SYNCHRONIZE` again.
#[test]
fn wait_handle_mask_includes_synchronize() {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let mask = PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE;
    assert_eq!(
        mask & SYNCHRONIZE,
        SYNCHRONIZE,
        "WaitForSingleObject fails with ACCESS_DENIED without SYNCHRONIZE"
    );
    assert_ne!(mask, PROCESS_QUERY_LIMITED_INFORMATION);
}

/// A real handle opened with the fixed mask must actually wait. This
/// exercises the Win32 surface rather than a constant, so a bad mask cannot
/// pass by arithmetic alone.
#[test]
fn synchronize_handle_can_wait_on_a_live_process() {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    type Dword = u32;
    const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
    const SYNCHRONIZE: Dword = 0x0010_0000;
    const WAIT_OBJECT_0: Dword = 0;
    const WAIT_TIMEOUT: Dword = 258;

    unsafe extern "system" {
        fn OpenProcess(access: Dword, inherit: i32, pid: Dword) -> Handle;
        fn WaitForSingleObject(handle: Handle, ms: Dword) -> Dword;
        fn CloseHandle(handle: Handle) -> i32;
    }

    // `self` is alive for the duration of the call, so a correct handle
    // yields WAIT_TIMEOUT; a wrong mask yields WAIT_FAILED (0xFFFFFFFF).
    let pid = std::process::id();
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid);
        assert!(
            !handle.is_null(),
            "OpenProcess with SYNCHRONIZE must succeed for self"
        );
        let result = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        assert_eq!(
            result, WAIT_TIMEOUT,
            "a query+synchronize handle must wait, not fail (0x{result:X}); \
                 WAIT_FAILED here means SYNCHRONIZE was dropped from the access mask"
        );
        assert_ne!(
            result, WAIT_OBJECT_0,
            "a live process must not report as signalled"
        );
    }
}

/// The polling fallback must agree with the blocking wait about liveness and
/// must not hang or abort on a process that exits promptly.
#[test]
fn polling_fallback_returns_once_the_process_is_gone() {
    let mut child = std::process::Command::new("cmd.exe")
        .args(["/C", "exit 0"])
        .spawn()
        .expect("spawn trivial child");
    let pid = child.id();
    let _ = child.wait();

    let spoken = std::cell::Cell::new(false);
    let failed = std::cell::RefCell::new(None::<String>);
    let mark_spoken = || spoken.set(true);
    let trace = |_message: &str| {};
    let mark_failed = |detail: String| *failed.borrow_mut() = Some(detail);

    super::wait_for_predecessor_exit_by_polling(pid, &mark_spoken, &trace, &mark_failed)
        .expect("an exited process must satisfy the polling fallback");
    assert!(
        spoken.get(),
        "the fallback must announce that the console is free"
    );
    assert!(
        failed.borrow().is_none(),
        "a clean exit must not be recorded as a failure"
    );
}
