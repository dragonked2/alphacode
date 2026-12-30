use anyhow::{Context, Result, anyhow};
use std::io::{self, IsTerminal, Write};
use std::panic;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{id, session, telemetry, tui};

pub use crate::alphacode_core::panic_util::panic_payload_to_string;

pub struct TuiRuntimeState {
    mouse_capture: bool,
    keyboard_enhanced: bool,
    focus_change: bool,
}

const INHERITED_MODES_ENV: &str = "ALPHACODE_TUI_INHERITED_MODES";
const INHERITED_THEME_ENV: &str = "ALPHACODE_TUI_INHERITED_THEME";

#[cfg(any(windows, test))]
// Use SGR (1006) mouse reporting on Windows. ConPTY cannot decode urxvt
// (1015) reports, so enabling 1015 makes the console echo mouse escape
// sequences as literal input. The disable sequence still clears 1015 so a
// session left in that mode by an older build is restored.
const WINDOWS_VT_MOUSE_ENABLE: &[u8] = b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h";
#[cfg(any(windows, test))]
const WINDOWS_VT_MOUSE_DISABLE: &[u8] = b"\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l";

static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();
static TUI_KEYBOARD_ENABLED: AtomicBool = AtomicBool::new(false);

/// Number of live TUI runtime guards. The panic hook consults this (via
/// [`tui_runtime_active`]) because stdout being a terminal is not the
/// only signal that the process owns a console it must restore — see the
/// console-allocation audit note on [`install_panic_hook`].
static TUI_RUNTIME_GUARDS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether any TUI runtime guard is currently live.
fn tui_runtime_active() -> bool {
    TUI_RUNTIME_GUARDS.load(Ordering::Relaxed) > 0
}

/// Whether the panic hook must restore the terminal: when stdout is a
/// terminal (the classic case), or whenever the TUI runtime is active —
/// on Windows the process can own a console whose stdout handle does
/// not report as a terminal (detached or redirected launches), and
/// skipping the restore there strands the console in raw mode on the
/// alternate screen after a crash.
fn panic_should_restore_terminal(stdout_is_terminal: bool, runtime_active: bool) -> bool {
    stdout_is_terminal || runtime_active
}

#[cfg(windows)]
fn sync_windows_vt_mouse_capture(enabled: bool) -> io::Result<()> {
    let sequence = if enabled {
        WINDOWS_VT_MOUSE_ENABLE
    } else {
        WINDOWS_VT_MOUSE_DISABLE
    };

    let mut stdout = io::stdout().lock();
    stdout.write_all(sequence)?;
    stdout.flush()
}

#[cfg(not(windows))]
fn sync_windows_vt_mouse_capture(_enabled: bool) -> io::Result<()> {
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InheritedTerminalModes {
    mouse_capture: bool,
    keyboard_enhanced: bool,
    focus_change: bool,
}

impl InheritedTerminalModes {
    fn decode(value: &str) -> Option<Self> {
        let mut modes = Self {
            mouse_capture: false,
            keyboard_enhanced: false,
            focus_change: false,
        };
        let mut seen = 0u8;

        for field in value.split(',') {
            let (name, raw) = field.split_once('=')?;
            let (bit, target) = match name {
                "mouse" => (1, &mut modes.mouse_capture),
                "keyboard" => (2, &mut modes.keyboard_enhanced),
                "focus" => (4, &mut modes.focus_change),
                _ => return None,
            };

            if seen & bit != 0 {
                return None;
            }

            *target = match raw {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            seen |= bit;
        }

        (seen == 7).then_some(modes)
    }
}

fn has_terminal_exec_handoff(
    is_resuming: bool,
    inherited_modes: Option<InheritedTerminalModes>,
) -> bool {
    is_resuming && inherited_modes.is_some()
}

pub struct TuiRuntimeGuard {
    state: TuiRuntimeState,
    armed: bool,
}

#[cfg(test)]
thread_local! {
    static GUARD_DROP_RESTORES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl TuiRuntimeGuard {
    fn new(state: TuiRuntimeState) -> Self {
        TUI_RUNTIME_GUARDS.fetch_add(1, Ordering::Relaxed);
        Self { state, armed: true }
    }

    pub fn finish(mut self, restore_terminal: bool) {
        cleanup_tui_runtime(&self.state, restore_terminal);
        self.armed = false;
    }

    pub fn finish_for_run_result(
        self,
        run_result: &crate::alphacode_tui::tui::RunResult,
        extra_exec: bool,
    ) {
        self.finish(true);
        if extra_exec || super::hot_exec::has_requested_action(run_result) {
            let theme = crate::alphacode_tui::tui::theme_detect::current_theme_label();
            crate::alphacode_core::env::set_var(INHERITED_THEME_ENV, theme);
        }
    }
}

impl Drop for TuiRuntimeGuard {
    fn drop(&mut self) {
        if self.armed {
            cleanup_tui_runtime(&self.state, true);
            self.armed = false;
            #[cfg(test)]
            GUARD_DROP_RESTORES.with(|counter| counter.set(counter.get() + 1));
        }
    }
}

pub fn set_current_session(session_id: &str) {
    crate::set_current_session(session_id);
}

pub fn get_current_session() -> Option<String> {
    crate::get_current_session()
}

fn should_record_panic_as_crash(status: &session::SessionStatus) -> bool {
    matches!(status, session::SessionStatus::Active)
}

fn restore_terminal_after_failed_init() {
    restore_keyboard_reporting();
    let _ = crossterm::execute!(
        io::stdout(),
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableFocusChange,
        crossterm::event::DisableMouseCapture
    );
    let _ = sync_windows_vt_mouse_capture(false);
    restore_base_terminal();
}

fn restore_keyboard_reporting() {
    // Signal and panic cleanup may run before the guard drops. Pop the
    // keyboard stack once while the TUI still owns the alternate screen.
    if TUI_KEYBOARD_ENABLED.swap(false, Ordering::Relaxed) {
        tui::disable_keyboard_enhancement();
    }
}

fn restore_base_terminal() {
    if let Err(error) = crossterm::terminal::disable_raw_mode() {
        crate::logging::warn(&format!("failed to restore cooked terminal input: {error}"));
    }
    if let Err(error) = crossterm::execute!(io::stdout(), crossterm::terminal::LeaveAlternateScreen)
    {
        crate::logging::warn(&format!(
            "failed to restore primary terminal screen: {error}"
        ));
    }
    if let Err(error) = crossterm::execute!(io::stdout(), crossterm::cursor::Show) {
        crate::logging::warn(&format!("failed to restore the terminal cursor: {error}"));
    }
}

thread_local! {
    /// True while this thread is inside the panic hook; see
    /// [`install_panic_hook`] for why re-entry must be refused.
    static IN_PANIC_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Render one panic record for the log file: payload, location, and a
/// forced backtrace (the default hook's backtrace goes to stderr, which
/// is gone by the time anyone reads the log).
fn format_panic_record(payload: &str, location: Option<String>, backtrace: &str) -> String {
    format!(
        "[panic] payload={payload} location={}\nbacktrace:\n{backtrace}\n",
        location.as_deref().unwrap_or("unknown")
    )
}

/// Append [`format_panic_record`] to today's log file, best-effort.
///
/// Writes directly with an append handle instead of going through the
/// logger: the panic may have been raised while the log lock was held,
/// and the hook must not deadlock on it. The record still passes
/// through the same secret redaction as ordinary log lines, since a
/// panic payload can embed credentials from the failing operation.
fn append_panic_record(info: &panic::PanicHookInfo<'_>) {
    let Some(path) = crate::alphacode_logging::log_path() else {
        return;
    };
    let payload = crate::alphacode_core::panic_util::panic_payload_to_string(info.payload());
    let location = info
        .location()
        .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()));
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    let record = format_panic_record(&payload, location, &backtrace);
    let record = crate::alphacode_app_core::secret_management::redact_for_logs(&record).redacted;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(record.as_bytes());
    }
}

/// Install the panic hook that restores the terminal before reporting.
///
/// Windows console-allocation audit (v1.1.36 R-3):
///
/// - Allocation: the TUI only starts after `ensure_interactive_terminal`
///   confirms both stdin and stdout are terminals, so in the normal
///   Windows launch (console or Windows Terminal) the process inherits
///   the host console and never allocates one itself. The GUI and
///   headless subcommands do not take this path and own no console.
/// - The gap this closes: a process can own the console while its
///   stdout handle does not report `is_terminal()` — detached or
///   redirected launches, and the hot-exec handoff, where the successor
///   process inherits modes (`INHERITED_MODES_ENV`) rather than a fresh
///   terminal check. The old hook keyed restoration solely on
///   `stdout().is_terminal()`, so a panic in that state skipped the
///   restore and stranded the console in raw mode on the alternate
///   screen.
/// - Guarantee now: restoration runs whenever a TUI runtime guard is
///   live ([`tui_runtime_active`]) or stdout is a terminal
///   ([`panic_should_restore_terminal`]). The guard's own Drop remains
///   the restore path for non-panic exits, including unwinding, since
///   the hook runs first and the guard disarms only through `finish`.
pub fn install_panic_hook() {
    if PANIC_HOOK_INSTALLED.set(()).is_err() {
        return;
    }

    let default_hook = panic::take_hook();

    panic::set_hook(Box::new(move |info| {
        if crate::alphacode_core::panic_util::panic_output_suppressed() {
            return;
        }
        // The hook's own bookkeeping (terminal restore, log append,
        // session load/save) must never re-enter this hook: a panic in
        // any of it would recurse until the process aborts without
        // reporting the original panic. The thread-local flag makes a
        // nested invocation return immediately, and `catch_unwind`
        // keeps the failure from replacing the panic being reported.
        if IN_PANIC_HOOK.with(|flag| flag.replace(true)) {
            return;
        }
        let _ = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            if panic_should_restore_terminal(io::stdout().is_terminal(), tui_runtime_active()) {
                restore_terminal_after_failed_init();
            }
            // Flush the buffered log before the default hook prints the
            // panic, so the crash context is on disk even if the process
            // aborts right after. Non-blocking: the panic may have been
            // raised while the log lock was held.
            crate::alphacode_logging::try_flush();
            append_panic_record(info);
            default_hook(info);

            if let Some(session_id) = get_current_session() {
                print_session_resume_hint(&session_id);

                if let Some((provider, model)) = telemetry::current_provider_model() {
                    telemetry::record_crash(&provider, &model, telemetry::SessionEndReason::Panic);
                }

                if let Ok(mut session) = session::Session::load(&session_id)
                    && should_record_panic_as_crash(&session.status)
                {
                    session.mark_crashed(Some(format!("Panic: {}", info)));
                    let _ = session.save();
                }
            }
        }));
        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }));
}

pub fn mark_current_session_crashed(message: String) {
    if let Some(session_id) = get_current_session() {
        if let Some((provider, model)) = telemetry::current_provider_model() {
            telemetry::record_crash(&provider, &model, telemetry::SessionEndReason::Signal);
        }

        if let Ok(mut session) = session::Session::load(&session_id)
            && matches!(session.status, session::SessionStatus::Active)
        {
            session.mark_crashed(Some(message));
            let _ = session.save();
        }
    }
}

pub fn show_crash_resume_hint() {
    let crashed = session::find_recent_crashed_sessions();
    if crashed.is_empty() {
        return;
    }

    let ansi = crate::console::stderr_supports_ansi();
    let (yellow, bold, reset) = if ansi {
        ("\x1b[33m", "\x1b[1m", "\x1b[0m")
    } else {
        ("", "", "")
    };

    for line in crash_resume_hint_lines(&crashed, yellow, bold, reset) {
        eprintln!("{}", crate::output_style::terminal_text(&line));
    }
    eprintln!();
}

fn crash_resume_hint_lines(
    crashed: &[(String, String)],
    yellow: &str,
    bold: &str,
    reset: &str,
) -> Vec<String> {
    let Some((id, name)) = crashed.first() else {
        return Vec::new();
    };

    let session_label = id::extract_session_name(id).unwrap_or(name.as_str());

    if crashed.len() == 1 {
        vec![
            format!(
                "{yellow}💥 Session {bold}{session_label}{reset}{yellow} crashed. Resume with:{reset}  alphacode --resume {id}"
            ),
            format!("{yellow}   Or browse all:{reset} alphacode --resume"),
        ]
    } else {
        vec![
            format!(
                "{yellow}💥 {} sessions crashed recently. Most recent: {bold}{session_label}{reset}",
                crashed.len()
            ),
            format!("{yellow}   Resume with:{reset}  alphacode --resume {id}"),
            format!("{yellow}   List all:{reset}     alphacode --resume"),
        ]
    }
}

/// Fail fast when the process cannot host the TUI.
///
/// The TUI needs a real terminal on both ends: stdin for keystrokes and
/// stdout for the frame. A launch that has either one redirected (a pipe, a
/// file, `NUL`, a CI runner) cannot work, and the failure is much easier to
/// diagnose when the message says *which* end is broken.
///
/// This runs before the background server is spawned: the server is a
/// detached daemon, so a client that fails afterwards would leave it running
/// with nobody to talk to it.
pub fn ensure_interactive_terminal() -> Result<()> {
    let stdin_is_tty = io::stdin().is_terminal();
    let stdout_is_tty = io::stdout().is_terminal();
    if stdin_is_tty && stdout_is_tty {
        return Ok(());
    }

    let broken = match (stdin_is_tty, stdout_is_tty) {
        (false, true) => "stdin is not a terminal (keyboard input would be lost)",
        (true, false) => "stdout is not a terminal (the UI would not be visible)",
        (false, false) => {
            "stdin and stdout are not terminals (keyboard input would be lost and the UI would not be visible)"
        }
        (true, true) => unreachable!("both streams are terminals, the check passed"),
    };
    Err(anyhow!(
        "alphacode TUI requires an interactive terminal: {broken}.\n\
         Run alphacode directly in a terminal window. Piping or redirecting its output (for example `alphacode | tee log`, `alphacode > out.txt`, or running it from a CI job or an IDE task) leaves no terminal to draw on.\n\
         For scripts and pipes use headless mode instead: `alphacode run '<task>'`, or pipe the prompt with `echo '<task>' | alphacode run --stdin`."
    ))
}

fn init_tui_terminal(inherited_terminal: bool) -> Result<ratatui::DefaultTerminal> {
    if inherited_terminal {
        return init_tui_terminal_resume();
    }

    // Alphacode already owns panic cleanup. Construct the terminal directly so
    // Ratatui cannot install another hook that prints during a console failure.
    crossterm::terminal::enable_raw_mode().context("Failed to enable raw terminal input")?;
    crossterm::execute!(io::stdout(), crossterm::terminal::EnterAlternateScreen)
        .context("Failed to open the alternate terminal screen")?;
    ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(io::stdout()))
        .context("Failed to initialize the terminal")
}

/// Complete every fallible base-mode operation before pushing keyboard state.
/// This ordering prevents an I/O failure from leaking a keyboard-stack entry.
fn terminal_modes_after_setup(
    requested: InheritedTerminalModes,
    inherited_terminal: bool,
    setup: impl FnOnce() -> Result<()>,
    enable_keyboard: impl FnOnce() -> bool,
) -> Result<InheritedTerminalModes> {
    setup()?;
    let keyboard_enhanced =
        requested.keyboard_enhanced && (inherited_terminal || enable_keyboard());
    Ok(InheritedTerminalModes {
        keyboard_enhanced,
        ..requested
    })
}

fn enable_terminal_modes(
    keyboard_enhancement_requested: bool,
    mouse_capture: bool,
    focus_change: bool,
    inherited_terminal: bool,
) -> Result<InheritedTerminalModes> {
    terminal_modes_after_setup(
        InheritedTerminalModes {
            mouse_capture,
            keyboard_enhanced: keyboard_enhancement_requested,
            focus_change,
        },
        inherited_terminal,
        || {
            crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste)?;
            if focus_change {
                crossterm::execute!(io::stdout(), crossterm::event::EnableFocusChange)?;
            }
            if mouse_capture {
                crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture)?;
                if let Err(error) = sync_windows_vt_mouse_capture(true) {
                    crate::logging::warn(&format!(
                        "failed to enable Windows VT mouse tracking: {error}"
                    ));
                }
            }
            Ok(())
        },
        tui::enable_keyboard_enhancement,
    )
}

fn restore_failed_runtime_setup() {
    restore_terminal_after_failed_init();
    // A failed resume has restored ordinary terminal modes. A retry in this
    // process must initialize normally rather than trusting the old handoff.
    crate::alphacode_core::env::remove_var(INHERITED_MODES_ENV);
    crate::alphacode_core::env::remove_var(INHERITED_THEME_ENV);
}

pub fn init_tui_runtime() -> Result<(ratatui::DefaultTerminal, TuiRuntimeGuard)> {
    // Reject redirected streams before theme queries or cleanup sequences can
    // write terminal controls into a pipe or file.
    ensure_interactive_terminal()?;
    let is_resuming = std::env::var_os("ALPHACODE_RESUMING").is_some();
    let inherited_theme = std::env::var(INHERITED_THEME_ENV).ok();
    let inherited_modes_raw = std::env::var(INHERITED_MODES_ENV).ok();
    let inherited_modes = inherited_modes_raw
        .as_deref()
        .and_then(InheritedTerminalModes::decode);
    let inherited_terminal = has_terminal_exec_handoff(is_resuming, inherited_modes);
    let owned_inherited_modes = inherited_terminal.then_some(inherited_modes).flatten();
    TUI_KEYBOARD_ENABLED.store(
        owned_inherited_modes.is_some_and(|modes| modes.keyboard_enhanced),
        Ordering::Relaxed,
    );

    if is_resuming && (inherited_terminal || inherited_theme.is_some()) {
        crate::alphacode_tui::tui::theme_detect::init_theme_mode_for_resume(
            inherited_theme.as_deref(),
        );
    } else {
        crate::alphacode_tui::tui::theme_detect::init_theme_mode();
    }

    let terminal = match init_tui_terminal(inherited_terminal) {
        Ok(terminal) => terminal,
        Err(error) => {
            restore_failed_runtime_setup();
            return Err(error);
        }
    };

    let runtime_setup = (|| -> Result<InheritedTerminalModes> {
        crate::alphacode_tui::tui::mermaid::install_alphacode_mermaid_hooks();
        crate::alphacode_tui::tui::markdown::install_alphacode_markdown_hooks();
        crate::alphacode_tui::tui::mermaid::init_picker();

        let perf_policy = crate::perf::tui_policy();
        let fallback_modes = InheritedTerminalModes {
            mouse_capture: perf_policy.enable_mouse_capture,
            keyboard_enhanced: perf_policy.enable_keyboard_enhancement,
            focus_change: perf_policy.enable_focus_change,
        };

        let modes = owned_inherited_modes.unwrap_or(fallback_modes);
        let modes = enable_terminal_modes(
            modes.keyboard_enhanced,
            modes.mouse_capture,
            modes.focus_change,
            inherited_terminal,
        )
        .context("Failed to configure terminal input")?;
        TUI_KEYBOARD_ENABLED.store(modes.keyboard_enhanced, Ordering::Relaxed);

        crate::alphacode_core::env::remove_var(INHERITED_MODES_ENV);
        crate::alphacode_core::env::remove_var(INHERITED_THEME_ENV);

        crate::logging::info(&format!(
            "EVENT event=TUI_TERMINAL_MODES phase=initialized pid={} resuming={} handoff={} handoff_raw={} raw_mode={} mouse_capture={} keyboard_enhanced={} focus_change={} idempotent_modes_reasserted={}",
            std::process::id(),
            is_resuming,
            inherited_terminal,
            inherited_modes_raw.as_deref().unwrap_or("none"),
            crossterm::terminal::is_raw_mode_enabled().unwrap_or(false),
            modes.mouse_capture,
            modes.keyboard_enhanced,
            modes.focus_change,
            inherited_terminal,
        ));

        Ok(modes)
    })();

    match runtime_setup {
        Ok(modes) => Ok((
            terminal,
            TuiRuntimeGuard::new(TuiRuntimeState {
                mouse_capture: modes.mouse_capture,
                keyboard_enhanced: modes.keyboard_enhanced,
                focus_change: modes.focus_change,
            }),
        )),
        Err(error) => {
            restore_failed_runtime_setup();
            Err(error)
        }
    }
}

fn cleanup_tui_runtime(state: &TuiRuntimeState, restore_terminal: bool) {
    TUI_RUNTIME_GUARDS.fetch_sub(1, Ordering::Relaxed);
    crate::logging::info(&format!(
        "EVENT event=TUI_TERMINAL_MODES phase=cleanup pid={} restore_terminal={} raw_mode={} mouse_capture={} keyboard_enhanced={} focus_change={}",
        std::process::id(),
        restore_terminal,
        crossterm::terminal::is_raw_mode_enabled().unwrap_or(false),
        state.mouse_capture,
        state.keyboard_enhanced,
        state.focus_change,
    ));

    crate::alphacode_tui::tui::mermaid::clear_image_state();

    let image_cleanup = crate::alphacode_tui::tui::mermaid::take_terminal_image_cleanup_payload();
    if !image_cleanup.is_empty() {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(image_cleanup.as_bytes());
        let _ = stdout.flush();
    }

    if !restore_terminal {
        return;
    }

    if let Err(error) = crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste) {
        crate::logging::warn(&format!("failed to disable bracketed paste: {error}"));
    }

    if state.focus_change
        && let Err(error) = crossterm::execute!(io::stdout(), crossterm::event::DisableFocusChange)
    {
        crate::logging::warn(&format!(
            "failed to disable terminal focus reporting: {error}"
        ));
    }

    if state.mouse_capture {
        if let Err(error) = sync_windows_vt_mouse_capture(false) {
            crate::logging::warn(&format!(
                "failed to disable Windows VT mouse capture: {error}"
            ));
        }

        if let Err(error) = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture)
        {
            crate::logging::warn(&format!("failed to disable mouse capture: {error}"));
        }
    }

    restore_keyboard_reporting();
    restore_base_terminal();
}

pub fn print_session_resume_hint(session_id: &str) {
    let _ = write_session_resume_hint(io::stderr().lock(), session_id);
}

fn write_session_resume_hint(mut writer: impl Write, session_id: &str) -> io::Result<()> {
    let session_name = id::extract_session_name(session_id).unwrap_or(session_id);
    let ansi = crate::console::stderr_supports_ansi();
    let (yellow, bold, reset) = if ansi {
        ("\x1b[33m", "\x1b[1m", "\x1b[0m")
    } else {
        ("", "", "")
    };

    writeln!(writer)?;
    writeln!(writer, "{yellow}Resume {bold}{session_name}{reset}")?;
    writeln!(writer, "  alphacode --resume {session_id}")?;
    writeln!(writer)?;
    Ok(())
}

fn init_tui_terminal_resume() -> Result<ratatui::DefaultTerminal> {
    use ratatui::{Terminal, backend::CrosstermBackend};

    crossterm::terminal::enable_raw_mode().context("Failed to enable raw input on resume")?;

    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal =
        Terminal::new(backend).context("Failed to initialize the terminal on resume")?;

    // A fullscreen terminal starts with empty buffers; clearing the backend is
    // sufficient and avoids a cursor-position query competing with input reads.
    ratatui::backend::Backend::clear(terminal.backend_mut())
        .context("Failed to clear terminal on resume")?;

    Ok(terminal)
}

#[cfg(unix)]
pub fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGABRT => "SIGABRT",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        _ => "unknown",
    }
}

#[cfg(not(unix))]
pub fn signal_name(_sig: i32) -> &'static str {
    "unknown"
}

#[cfg(unix)]
fn signal_crash_reason(sig: i32) -> String {
    match sig {
        libc::SIGHUP => "Terminal or window closed (SIGHUP)".to_string(),
        libc::SIGTERM => "Terminated (SIGTERM)".to_string(),
        libc::SIGINT => "Interrupted (SIGINT)".to_string(),
        libc::SIGQUIT => "Quit signal (SIGQUIT)".to_string(),
        _ => format!("Terminated by signal {} ({})", signal_name(sig), sig),
    }
}

#[cfg(unix)]
fn handle_termination_signal(sig: i32) -> ! {
    mark_current_session_crashed(signal_crash_reason(sig));
    restore_terminal_after_failed_init();

    if let Some(session_id) = get_current_session() {
        print_session_resume_hint(&session_id);
    }

    std::process::exit(128 + sig);
}

#[cfg(unix)]
pub fn spawn_session_signal_watchers() {
    use tokio::signal::unix::{SignalKind, signal};

    fn spawn_one(sig: i32, kind: SignalKind) {
        tokio::spawn(async move {
            let mut stream = match signal(kind) {
                Ok(stream) => stream,
                Err(error) => {
                    crate::logging::error(&format!(
                        "Failed to install {} handler: {}",
                        signal_name(sig),
                        error
                    ));
                    return;
                }
            };

            if stream.recv().await.is_some() {
                crate::logging::info(&format!("Received {} in TUI process", signal_name(sig)));
                handle_termination_signal(sig);
            }
        });
    }

    spawn_one(libc::SIGHUP, SignalKind::hangup());
    spawn_one(libc::SIGTERM, SignalKind::terminate());
    spawn_one(libc::SIGINT, SignalKind::interrupt());
    spawn_one(libc::SIGQUIT, SignalKind::quit());
}

#[cfg(not(unix))]
pub fn spawn_session_signal_watchers() {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_SESSION_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn panic_record_carries_payload_location_and_backtrace() {
        let record = format_panic_record(
            "boom",
            Some("src/example.rs:10:5".to_string()),
            "frame one\nframe two",
        );
        assert!(record.starts_with("[panic] payload=boom location=src/example.rs:10:5\n"));
        assert!(record.contains("backtrace:\nframe one\nframe two\n"));
        let unknown = format_panic_record("boom", None, "");
        assert!(unknown.contains("location=unknown"));
    }

    #[test]
    fn failed_base_mode_setup_never_pushes_keyboard_state() {
        let requested = InheritedTerminalModes {
            mouse_capture: true,
            keyboard_enhanced: true,
            focus_change: true,
        };
        let keyboard_calls = std::cell::Cell::new(0);
        let result = terminal_modes_after_setup(
            requested,
            false,
            || Err(anyhow!("terminal write failed")),
            || {
                keyboard_calls.set(keyboard_calls.get() + 1);
                true
            },
        );
        assert!(result.is_err());
        assert_eq!(keyboard_calls.get(), 0);
    }

    #[test]
    fn keyboard_setup_follows_base_modes_and_inherited_state_is_not_pushed_again() {
        let requested = InheritedTerminalModes {
            mouse_capture: true,
            keyboard_enhanced: true,
            focus_change: false,
        };
        let order = std::cell::RefCell::new(Vec::new());
        let modes = terminal_modes_after_setup(
            requested,
            false,
            || {
                order.borrow_mut().push("base");
                Ok(())
            },
            || {
                order.borrow_mut().push("keyboard");
                true
            },
        )
        .unwrap();
        assert_eq!(order.into_inner(), ["base", "keyboard"]);
        assert_eq!(modes, requested);
        let inherited = terminal_modes_after_setup(
            requested,
            true,
            || Ok(()),
            || panic!("must not push inherited keyboard state"),
        )
        .unwrap();
        assert_eq!(inherited, requested);
        let disabled = terminal_modes_after_setup(
            InheritedTerminalModes {
                keyboard_enhanced: false,
                ..requested
            },
            false,
            || Ok(()),
            || panic!("must not enable a disabled feature"),
        )
        .unwrap();
        assert!(!disabled.keyboard_enhanced);
    }

    fn test_guard() -> TuiRuntimeGuard {
        TuiRuntimeGuard::new(TuiRuntimeState {
            mouse_capture: false,
            keyboard_enhanced: false,
            focus_change: false,
        })
    }

    #[test]
    fn decodes_terminal_modes_from_legacy_handoff() {
        let modes = InheritedTerminalModes {
            mouse_capture: true,
            keyboard_enhanced: false,
            focus_change: true,
        };

        assert_eq!(
            InheritedTerminalModes::decode("mouse=1,keyboard=0,focus=1"),
            Some(modes)
        );
    }

    #[test]
    fn inherited_terminal_modes_reject_malformed_values() {
        assert_eq!(InheritedTerminalModes::decode("mouse=1,keyboard=1"), None);
        assert_eq!(
            InheritedTerminalModes::decode("mouse=yes,keyboard=1,focus=1"),
            None
        );
        assert_eq!(
            InheritedTerminalModes::decode("mouse=1,mouse=0,keyboard=1,focus=1"),
            None
        );
    }

    #[test]
    fn inherited_terminal_modes_reject_unknown_fields() {
        assert_eq!(
            InheritedTerminalModes::decode("mouse=1,keyboard=1,focus=1,extra=0"),
            None
        );
    }

    #[test]
    fn resume_requires_valid_terminal_handoff_metadata() {
        let modes = InheritedTerminalModes {
            mouse_capture: true,
            keyboard_enhanced: true,
            focus_change: true,
        };

        assert!(has_terminal_exec_handoff(true, Some(modes)));
        assert!(!has_terminal_exec_handoff(true, None));
        assert!(!has_terminal_exec_handoff(false, Some(modes)));
    }

    #[test]
    fn panic_restore_decision_covers_detached_console() {
        // Classic case: terminal stdout always restores.
        assert!(panic_should_restore_terminal(true, false));
        assert!(panic_should_restore_terminal(true, true));
        // R-3 gap: a live TUI runtime restores even when the stdout
        // handle does not report as a terminal (detached/redirected
        // Windows launches, hot-exec handoff).
        assert!(panic_should_restore_terminal(false, true));
        // Nothing owned, nothing to restore: escape sequences must not
        // be written into pipes or files.
        assert!(!panic_should_restore_terminal(false, false));
    }

    #[test]
    fn runtime_guard_lifecycle_tracks_active_runtime() {
        // The guard counter is process-global; serialize against the
        // other guard tests through the module's shared test lock.
        let _lock = TEST_SESSION_LOCK.lock().unwrap();
        let before = TUI_RUNTIME_GUARDS.load(Ordering::Relaxed);
        let guard = test_guard();
        assert_eq!(
            TUI_RUNTIME_GUARDS.load(Ordering::Relaxed),
            before + 1,
            "guard creation must register the active runtime"
        );
        assert!(tui_runtime_active());
        guard.finish(true);
        assert_eq!(
            TUI_RUNTIME_GUARDS.load(Ordering::Relaxed),
            before,
            "guard cleanup must unregister the runtime exactly once"
        );
    }

    #[test]
    fn guard_drop_restores_terminal_when_not_finished() {
        let _lock = TEST_SESSION_LOCK.lock().unwrap();
        GUARD_DROP_RESTORES.with(|counter| counter.set(0));

        {
            let _guard = test_guard();
        }

        let restores = GUARD_DROP_RESTORES.with(|counter| counter.get());
        assert_eq!(restores, 1);
    }

    #[test]
    fn guard_finish_disarms_drop_restore() {
        let _lock = TEST_SESSION_LOCK.lock().unwrap();
        GUARD_DROP_RESTORES.with(|counter| counter.set(0));

        let guard = test_guard();
        guard.finish(true);

        let restores = GUARD_DROP_RESTORES.with(|counter| counter.get());
        assert_eq!(restores, 0);
    }

    #[test]
    fn test_session_recovery_tracking() {
        let _guard = TEST_SESSION_LOCK.lock().unwrap();
        set_current_session("test_session_123");

        let stored = get_current_session();
        assert_eq!(stored.as_deref(), Some("test_session_123"));
    }

    #[test]
    fn test_session_recovery_message_format() {
        let _guard = TEST_SESSION_LOCK.lock().unwrap();
        let test_session = "session_format_test_12345";
        set_current_session(test_session);

        if let Some(session_id) = get_current_session() {
            let mut output = Vec::new();
            write_session_resume_hint(&mut output, &session_id).unwrap();
            let output = String::from_utf8(output).unwrap();
            let expected_cmd = format!("alphacode --resume {}", session_id);
            assert!(output.contains(&expected_cmd));
            assert!(output.contains("Resume "));
            assert!(!session_id.is_empty());
        } else {
            panic!("Session ID should be set");
        }
    }

    #[test]
    fn session_resume_hint_writer_reports_closed_stderr_without_panicking() {
        struct ClosedWriter;

        impl Write for ClosedWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "stderr closed"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let error = write_session_resume_hint(ClosedWriter, "session_closed_pipe")
            .expect_err("closed stderr should be reported as an I/O error");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }
}

#[cfg(any(windows, test))]
#[cfg(test)]
mod windows_terminal_tests {
    use super::*;

    #[test]
    fn windows_vt_mouse_enables_sgr_and_never_requests_urxvt_reports() {
        let enable = String::from_utf8_lossy(WINDOWS_VT_MOUSE_ENABLE);
        let disable = String::from_utf8_lossy(WINDOWS_VT_MOUSE_DISABLE);

        for mode in ["1000", "1002", "1003", "1006"] {
            assert!(enable.contains(&format!("?{mode}h")));
            assert!(disable.contains(&format!("?{mode}l")));
        }
        // ConPTY cannot decode urxvt (1015) reports; requesting it leaks
        // escape text into the composer. It must still be disabled so a
        // stale mode from an older build is cleared on entry and exit.
        assert!(!enable.contains("?1015h"));
        assert!(disable.contains("?1015l"));
    }
}

#[cfg(test)]
mod panic_crash_labeling_tests {
    use super::*;

    #[test]
    fn active_session_is_still_labeled_crashed_on_panic() {
        assert!(should_record_panic_as_crash(
            &session::SessionStatus::Active
        ));
    }

    #[test]
    fn already_crashed_session_is_not_relabeled() {
        assert!(!should_record_panic_as_crash(
            &session::SessionStatus::Crashed {
                message: Some("earlier crash".to_string())
            }
        ));
    }

    #[test]
    fn completed_session_is_not_relabeled_by_a_dying_client() {
        for status in [
            session::SessionStatus::Closed,
            session::SessionStatus::Reloaded,
            session::SessionStatus::Compacted,
            session::SessionStatus::RateLimited,
            session::SessionStatus::Error {
                message: "unrelated".to_string(),
            },
        ] {
            assert!(
                !should_record_panic_as_crash(&status),
                "non-active status {status:?} must not be relabeled as crashed"
            );
        }
    }
}
