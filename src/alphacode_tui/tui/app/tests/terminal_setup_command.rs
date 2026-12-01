// Shift+Enter must insert a newline, on every terminal.
//
// Terminals send a bare 0x0d for Enter, Shift+Enter, and Ctrl+Enter alike, so
// the only way an app can tell them apart is the kitty keyboard protocol, where
// Shift+Enter becomes `ESC[13;2u`. alphacode requests that protocol at startup and
// crossterm decodes it.
//
// These tests pin the two ends of that contract:
//
//  1. The byte sequence `terminal_setup` writes into terminal configs is exactly
//     the sequence crossterm decodes into Enter+SHIFT. Verified against a real
//     PTY so it is crossterm's own parser doing the work, not a reimplementation.
//  2. Once decoded, alphacode inserts a newline instead of submitting.
//
// Together they mean: if terminal setup makes the terminal emit this sequence,
// Shift+Enter genuinely works.

/// Decode terminal bytes with crossterm in a fresh process with its own PTY.
#[cfg(unix)]
fn decode_key_event_via_pty(bytes: &[u8]) -> Option<(crossterm::event::KeyCode, u8)> {
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut controller = -1;
    let mut device = -1;
    // SAFETY: openpty initializes both descriptors on success.
    let result = unsafe {
        libc::openpty(
            &mut controller,
            &mut device,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if result != 0 {
        return None;
    }

    // SAFETY: openpty returned two owned, valid descriptors.
    let (mut controller, device) = unsafe {
        (
            std::fs::File::from_raw_fd(controller),
            std::fs::File::from_raw_fd(device),
        )
    };
    let mut settings = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: device is an open PTY and settings points at writable memory.
    let result = unsafe { libc::tcgetattr(device.as_raw_fd(), settings.as_mut_ptr()) };
    assert_eq!(result, 0, "read PTY settings");
    // SAFETY: successful tcgetattr initialized settings.
    let mut settings = unsafe { settings.assume_init() };
    // SAFETY: settings is initialized and the PTY is open.
    unsafe {
        libc::cfmakeraw(&mut settings);
        assert_eq!(
            libc::tcsetattr(device.as_raw_fd(), libc::TCSANOW, &settings),
            0,
            "set PTY raw mode before sending input"
        );
    }

    let module = module_path!().split_once("::").unwrap().1;
    let probe = format!("{module}::decode_pty_key_in_subprocess");
    let mut command = Command::new(std::env::current_exe().expect("locate test executable"));
    command
        .args(["--ignored", "--exact", &probe, "--nocapture"])
        .stdin(device)
        .stdout(Stdio::piped());
    // SAFETY: the pre-exec hook only makes the async-signal-safe Unix calls
    // needed to give the child a controlling terminal.
    unsafe {
        command.pre_exec(|| {
            #[cfg(target_vendor = "apple")]
            let request = libc::c_ulong::from(libc::TIOCSCTTY);
            #[cfg(not(target_vendor = "apple"))]
            let request = libc::TIOCSCTTY;
            if libc::setsid() == -1 || libc::ioctl(libc::STDIN_FILENO, request, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().expect("start PTY decoder subprocess");
    drop(command);
    if let Err(error) = controller.write_all(bytes) {
        let _ = child.kill();
        let _ = child.wait();
        panic!("write test bytes to PTY: {error}");
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().expect("poll PTY decoder subprocess").is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("PTY decoder subprocess timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().expect("collect PTY decoder result");
    assert!(output.status.success(), "PTY decoder subprocess failed");
    let stdout = String::from_utf8(output.stdout).expect("read PTY decoder result");
    let bits = stdout
        .lines()
        .find_map(|line| line.split_once("PTY_ENTER_MODIFIERS=").map(|(_, bits)| bits))
        .expect("PTY decoder did not report an Enter event")
        .parse()
        .expect("parse PTY decoder modifiers");
    Some((crossterm::event::KeyCode::Enter, bits))
}

#[test]
#[cfg(unix)]
#[ignore = "invoked by the PTY tests with an isolated controlling terminal"]
fn decode_pty_key_in_subprocess() {
    use crossterm::event::{Event, KeyCode, read};

    let Event::Key(key) = read().expect("read PTY key event") else {
        panic!("expected a key event");
    };
    assert_eq!(key.code, KeyCode::Enter);
    println!("PTY_ENTER_MODIFIERS={}", key.modifiers.bits());
}

#[test]
#[cfg(unix)]
fn shift_enter_csi_u_sequence_decodes_to_enter_plus_shift() {
    use crossterm::event::{KeyCode, KeyModifiers};

    // Exactly the bytes `terminal_setup` writes into terminal configurations.
    let sequence = crate::alphacode_tui::tui::terminal_setup::SHIFT_ENTER_CSI_U;
    let Some((code, bits)) = decode_key_event_via_pty(sequence.as_bytes()) else {
        // A sandbox without pty support should skip rather than fail loudly.
        eprintln!("skipping: pty decode unavailable in this environment");
        return;
    };

    assert_eq!(code, KeyCode::Enter);
    let modifiers = KeyModifiers::from_bits_truncate(bits);
    assert!(
        modifiers.contains(KeyModifiers::SHIFT),
        "the sequence we write into terminal configs must decode with SHIFT, \
         otherwise terminal setup cannot fix Shift+Enter; got {modifiers:?}"
    );
}

#[test]
#[cfg(unix)]
fn bare_carriage_return_decodes_without_shift() {
    use crossterm::event::{KeyCode, KeyModifiers};

    // The flip side, and the reason setup is needed at all: without the
    // protocol, Shift+Enter arrives as a bare CR carrying no modifier bits.
    let Some((code, bits)) = decode_key_event_via_pty(b"\r") else {
        eprintln!("skipping: pty decode unavailable in this environment");
        return;
    };

    assert_eq!(code, KeyCode::Enter);
    assert!(
        !KeyModifiers::from_bits_truncate(bits).contains(KeyModifiers::SHIFT),
        "a bare CR cannot carry Shift, which is exactly the problem"
    );
}

#[test]
fn decoded_shift_enter_inserts_a_newline_instead_of_submitting() {
    use crossterm::event::{KeyCode, KeyModifiers};

    // The app-side half of the contract, independent of pty availability.
    let mut app = create_test_app();
    app.handle_key(KeyCode::Char('a'), KeyModifiers::empty())
        .expect("type a");
    app.handle_key(KeyCode::Enter, KeyModifiers::SHIFT)
        .expect("shift+enter");
    app.handle_key(KeyCode::Char('b'), KeyModifiers::empty())
        .expect("type b");

    assert_eq!(app.input, "a\nb");
    assert!(
        app.display_messages().is_empty(),
        "Shift+Enter must not submit: {:?}",
        app.display_messages()
    );
}

// `/terminal-setup` must make Shift+Enter work, and must tell the truth about
// what it did.
//
// The command is the user's escape hatch when Shift+Enter submits instead of
// inserting a newline. These tests drive it through the real command dispatch so
// registration, aliasing, and messaging are all covered.

#[test]
fn terminal_setup_command_is_dispatched_and_reports_something_actionable() {
    let mut app = create_test_app();
    app.set_input_for_test("/terminal-setup");
    app.submit_input();

    let last = app
        .display_messages()
        .last()
        .expect("/terminal-setup must produce a message")
        .clone();
    assert!(
        !last.content.contains("Unknown"),
        "the command must be registered, got: {}",
        last.content
    );
    // Whatever the outcome, the user must learn how Shift+Enter behaves here.
    assert!(
        last.content.contains("Shift+Enter") || last.content.contains("Terminal.app"),
        "message should explain the Shift+Enter situation: {}",
        last.content
    );
}


#[test]
fn terminal_setup_is_offered_in_the_command_palette() {
    // Discoverability matters: a user whose Shift+Enter submits needs to find
    // this without reading the source.
    let (_, help) = crate::alphacode_tui::tui::app::registered_command_entries()
        .find(|(name, _)| *name == "/terminal-setup")
        .expect("/terminal-setup should be a public command");
    assert!(
        help.contains("Shift+Enter"),
        "help text should name the problem it solves, got: {help}"
    );
}

#[test]
fn unrelated_commands_are_not_swallowed_by_the_terminal_setup_handler() {
    // A too-eager prefix match here would shadow other commands.
    let mut app = create_test_app();
    for command in ["/terminal", "/setup"] {
        app.set_input_for_test(command);
        app.submit_input();
        let last = app
            .display_messages()
            .last()
            .expect("should produce a message")
            .clone();
        assert!(
            !last.content.contains("Configured"),
            "{command} must not be treated as /terminal-setup: {}",
            last.content
        );
    }
}

#[test]
fn falling_back_to_a_backslash_newline_points_at_terminal_setup_once() {
    // Using the fallback means Shift+Enter did not work for this user, which is
    // fixable. Surface that once, then stay quiet.
    let mut app = create_test_app();
    app.set_input_for_test("first\\");
    app.cursor_pos = app.input.len();
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .expect("enter");

    assert_eq!(app.input, "first\n");
    let notice = app
        .status_notice()
        .expect("first fallback should surface the tip");
    assert!(
        notice.contains("/terminal-setup"),
        "tip should name the command that fixes it, got: {notice}"
    );

    // Second use must not renag.
    app.set_status_notice("something else".to_string());
    app.set_input_for_test("second\\");
    app.cursor_pos = app.input.len();
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .expect("enter");
    assert_eq!(
        app.status_notice().as_deref(),
        Some("something else"),
        "the tip must only appear once per session"
    );
}

#[test]
fn working_shift_enter_never_triggers_the_terminal_setup_tip() {
    // Users whose terminal already reports the chord should never see the tip.
    let mut app = create_test_app();
    app.handle_key(KeyCode::Char('a'), KeyModifiers::empty())
        .expect("type");
    app.handle_key(KeyCode::Enter, KeyModifiers::SHIFT)
        .expect("shift+enter");

    assert_eq!(app.input, "a\n");
    assert!(
        !app.terminal_setup_hint_shown_this_session,
        "Shift+Enter worked, so there is nothing to fix"
    );
}

