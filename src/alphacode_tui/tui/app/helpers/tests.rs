use super::{ctrl_bracket_fallback_to_esc, download_image_url, parse_git_info};
use crossterm::event::{KeyCode, KeyModifiers};

#[test]
fn image_download_refuses_ssrf_targets_before_any_fetch() {
    // Every case is rejected by the shared webfetch guard, so the test
    // never touches the network or curl.
    for url in [
        "http://127.0.0.1:8080/secret.png",
        "http://localhost/admin.png",
        "http://169.254.169.254/latest/meta-data.png",
        "http://10.0.0.5/internal.png",
        "file:///etc/passwd",
    ] {
        assert!(download_image_url(url).is_none(), "should refuse {url}");
    }
}

#[test]
fn git_status_refresh_reads_branch_tracking_and_changes_together() {
    let info = parse_git_info(
        "## feature...origin/feature [ahead 2, behind 3]\r\nMM src/main.rs\r\n?? new file\r\n",
    )
    .unwrap();
    assert_eq!(info.branch, "feature");
    assert_eq!((info.ahead, info.behind), (2, 3));
    assert_eq!((info.modified, info.staged, info.untracked), (1, 1, 1));
    assert_eq!(info.dirty_files, ["src/main.rs", "new file"]);
    assert_eq!(
        parse_git_info("## HEAD (no branch)\n").unwrap().branch,
        "HEAD"
    );
    assert_eq!(
        parse_git_info("## No commits yet on main\n")
            .unwrap()
            .branch,
        "main"
    );
}

/// Ctrl+5 is the "jump to the 5th most recent prompt" chord, so the legacy
/// macOS key-encoding fallback must not rewrite it.
///
/// crossterm decodes the legacy Ctrl+] byte (`0x1d`) as `Char('5')` +
/// CONTROL, exactly like a CSI-u terminal reports a genuine Ctrl+5.
/// Rewriting it to `Char(']')` sends Ctrl+5 to the prompt-*down* binding
/// instead, which made the documented Ctrl+5..9 chord unreachable on
/// macOS.
#[test]
fn ctrl_digit_five_is_never_rewritten_to_a_bracket() {
    let mut code = KeyCode::Char('5');
    let mut modifiers = KeyModifiers::CONTROL;

    ctrl_bracket_fallback_to_esc(&mut code, &mut modifiers);

    assert_eq!(code, KeyCode::Char('5'));
    assert_eq!(modifiers, KeyModifiers::CONTROL);
}

/// The other rank-jump digits must survive the fallback untouched too.
#[test]
fn ctrl_rank_digits_are_never_rewritten() {
    for digit in ['5', '6', '7', '8', '9'] {
        let mut code = KeyCode::Char(digit);
        let mut modifiers = KeyModifiers::CONTROL;

        ctrl_bracket_fallback_to_esc(&mut code, &mut modifiers);

        assert_eq!(code, KeyCode::Char(digit));
        assert_eq!(modifiers, KeyModifiers::CONTROL);
    }
}
