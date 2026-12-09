//! Tests for the `timeout`-wrapper conversion and the POSIX drive
//! path conversion (AlphaBench post-mortem P2).
//!
//! Measured failures: `timeout 200` / `timeout 280` wrappers hit exit
//! 124 and discarded the sweep's partial output; native Windows
//! Python given `/c/Users/...` paths failed with FileNotFoundError.
use super::{convert_posix_drive_paths, parse_timeout_duration, strip_timeout_wrapper};

#[test]
fn plain_timeout_wrapper_is_converted_to_tool_timeout() {
    assert_eq!(
        strip_timeout_wrapper("timeout 200 python3 sweep.py --run"),
        Some((200_000, "python3 sweep.py --run".to_string()))
    );
    assert_eq!(
        strip_timeout_wrapper("timeout 280 ./sweep_cpu --run"),
        Some((280_000, "./sweep_cpu --run".to_string()))
    );
}

#[test]
fn duration_suffixes_parse() {
    assert_eq!(parse_timeout_duration("200"), Some(200));
    assert_eq!(parse_timeout_duration("200s"), Some(200));
    assert_eq!(parse_timeout_duration("5m"), Some(300));
    assert_eq!(parse_timeout_duration("2h"), Some(7200));
    assert_eq!(parse_timeout_duration("1.5"), Some(1));
    assert_eq!(parse_timeout_duration("abc"), None);
    assert_eq!(parse_timeout_duration("-5"), None);
    assert_eq!(
        strip_timeout_wrapper("timeout 5m python3 sweep.py"),
        Some((300_000, "python3 sweep.py".to_string()))
    );
}

#[test]
fn timeout_options_are_skipped() {
    assert_eq!(
        strip_timeout_wrapper("timeout --signal=TERM 200 python3 sweep.py"),
        Some((200_000, "python3 sweep.py".to_string()))
    );
    assert_eq!(
        strip_timeout_wrapper("timeout -s KILL --kill-after 30 200 python3 sweep.py"),
        Some((200_000, "python3 sweep.py".to_string()))
    );
    assert_eq!(
        strip_timeout_wrapper("timeout --preserve-status 200 python3 sweep.py"),
        Some((200_000, "python3 sweep.py".to_string()))
    );
}

#[test]
fn non_wrappers_pass_through_unchanged() {
    assert_eq!(strip_timeout_wrapper("python3 sweep.py"), None);
    assert_eq!(strip_timeout_wrapper("timeout"), None);
    assert_eq!(strip_timeout_wrapper("timeout python3 sweep.py"), None);
    assert_eq!(strip_timeout_wrapper("timeoutx 200 python3 sweep.py"), None);
    assert_eq!(strip_timeout_wrapper("timeout --unknown-flag 200 x"), None);
    assert_eq!(
        strip_timeout_wrapper("  timeout 200 python3 sweep.py"),
        Some((200_000, "  python3 sweep.py".to_string()))
    );
}

#[test]
fn posix_drive_paths_convert_to_windows_paths() {
    assert_eq!(
        convert_posix_drive_paths("python script.py /c/Users/or0to/Desktop/x.py"),
        "python script.py C:/Users/or0to/Desktop/x.py"
    );
    assert_eq!(
        convert_posix_drive_paths("ls /d/data/file.txt"),
        "ls D:/data/file.txt"
    );
    // Quoted and =joined paths convert too.
    assert_eq!(
        convert_posix_drive_paths("python \"/c/Users/or0to/x.py\""),
        "python \"C:/Users/or0to/x.py\""
    );
}

#[test]
fn non_drive_paths_are_untouched() {
    // URLs, flags, relative paths and bare /c (no trailing slash).
    assert_eq!(
        convert_posix_drive_paths("curl https://example.com/c/x -o out.html"),
        "curl https://example.com/c/x -o out.html"
    );
    assert_eq!(convert_posix_drive_paths("ls ./src /tmp"), "ls ./src /tmp");
    assert_eq!(convert_posix_drive_paths("cd /c"), "cd /c");
    assert_eq!(convert_posix_drive_paths("echo /c"), "echo /c");
}
