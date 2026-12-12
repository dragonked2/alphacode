//! First-run quickstart content (v1.1.36 P-3, R-6).
//!
//! One source for the guided first run, shared by the `alphacode
//! quickstart` headless fallback and the first-launch TUI hint, so the
//! two can never drift. The flow ends at a working first prompt: it
//! names the platform, points at the connection check, offers a
//! 60-second read-only example task, and prints the three commands a
//! beginner needs. It also surfaces three features new users kept
//! missing — the GUI, the MCP config location, and session resume
//! (R-6) — in the flow itself and via `/help gui`, `/help mcp`, and
//! `/help resume`.

use super::StartupHints;

/// The three commands printed at the end of the first run.
pub fn beginner_commands() -> [(&'static str, &'static str); 3] {
    [
        ("/model", "see and switch the active model"),
        ("/help", "every command, inside the app"),
        ("alphacode update", "update to the latest release"),
    ]
}

/// The 60-second guided example: read-only, safe in any directory, and
/// it proves the connection end to end — a reply means login, model, and
/// transport all work.
pub fn guided_example_task() -> &'static str {
    "Explain what this project does, list its three largest source files, and suggest one small improvement."
}

/// One line each for the features R-6 surfaces.
pub fn discover_lines() -> [&'static str; 3] {
    [
        "Desktop GUI: run `alphacode gui` (or `alphacode gui --web` for the browser).",
        "MCP servers: configure them in ~/.alphacode/mcp.json — see /help mcp.",
        "Resume a session: run `alphacode --resume`, or pick it in the session list — see /help resume.",
    ]
}

fn platform_label() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

/// The full quickstart text for the headless `alphacode quickstart`
/// command. Pure text: the same content the TUI first-run flow points
/// at, readable without a terminal UI.
pub fn render_quickstart() -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Welcome to AlphaCode — quickstart ({})\n\n",
        platform_label()
    ));
    out.push_str("1. Check the connection\n");
    out.push_str(
        "   Run `alphacode doctor` — it confirms your version, terminal, and update state.\n",
    );
    out.push_str(
        "   Then start `alphacode`: if login is needed, the first-run flow asks before anything else.\n\n",
    );
    out.push_str("2. Send your first prompt (about a minute, read-only)\n");
    out.push_str(&format!("   {}\n\n", guided_example_task()));
    out.push_str("   A reply confirms the connection end to end. That is the whole setup.\n\n");
    out.push_str("3. The three commands a beginner needs\n");
    for (command, what) in beginner_commands() {
        out.push_str(&format!("   {command:<18} {what}\n"));
    }
    out.push_str("\nAlso built in, easy to miss\n");
    for line in discover_lines() {
        out.push_str(&format!("   {line}\n"));
    }
    out
}

/// Title for the retired-free-AI announcement card.
pub const FREE_AI_DISABLED_TITLE: &str = "Free AI update";

/// Body of the retired-free-AI announcement.
pub fn free_ai_disabled_notice() -> String {
    String::from(
        "Due to some users misusing the free AI usage, we have decided to disable it \
         for everyone. Enjoy connecting with 54+ providers — or run a local model.",
    )
}

/// The one-time startup announcement that the bundled free AI tier has been
/// retired.
///
/// Shown once per install (ahead of the periodic nudges, after the first-run
/// quickstart pointer) so every user learns why the free AI is gone and what to
/// do instead, without the notice repeating on every launch.
pub fn free_ai_disabled_hint() -> StartupHints {
    StartupHints {
        auto_send_message: None,
        status_notice: Some(
            "Free AI disabled — connect a provider or run a local model".to_string(),
        ),
        display_message: Some((
            FREE_AI_DISABLED_TITLE.to_string(),
            free_ai_disabled_notice(),
        )),
    }
}

/// The first-launch TUI hint: title + body for the startup display
/// message, shown once on the very first launch.
pub fn first_run_hint() -> StartupHints {
    let mut body = String::new();
    body.push_str("New here? Run `alphacode quickstart` in a terminal for the 60-second guided setup, or just send your first prompt:\n");
    body.push_str(&format!("   {}\n", guided_example_task()));
    for line in discover_lines() {
        body.push_str(&format!("{line}\n"));
    }
    body.push_str(
        "Commands: /model to switch models, /help for everything, `alphacode update` to update.",
    );
    body.push_str("\n\n");
    body.push_str(&free_ai_disabled_notice());
    StartupHints {
        auto_send_message: None,
        status_notice: Some("Welcome to AlphaCode — try `alphacode quickstart`".to_string()),
        display_message: Some(("Welcome".to_string(), body)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quickstart_text_covers_the_whole_flow() {
        let text = render_quickstart();
        // Platform is named.
        assert!(text.contains(platform_label()));
        // The connection check and the guided example are present.
        assert!(text.contains("alphacode doctor"));
        assert!(text.contains(guided_example_task()));
        // All three beginner commands are printed.
        for (command, _) in beginner_commands() {
            assert!(text.contains(command), "missing beginner command {command}");
        }
        // R-6: GUI, MCP config location, and resume are all named.
        assert!(text.contains("alphacode gui"));
        assert!(text.contains("~/.alphacode/mcp.json"));
        assert!(text.contains("alphacode --resume"));
    }

    #[test]
    fn first_run_hint_names_the_discoveries() {
        let hint = first_run_hint();
        let (_, body) = hint.display_message.expect("first-run hint has a body");
        assert!(body.contains("alphacode gui"));
        assert!(body.contains("~/.alphacode/mcp.json"));
        assert!(body.contains("alphacode --resume"));
        assert!(body.contains(guided_example_task()));
    }
}
