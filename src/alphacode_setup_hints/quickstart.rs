//! Shared terminal/GUI onboarding and installation guidance.
pub fn install_command(platform: &str) -> &'static str {
    if platform == "windows" {
        "powershell -NoProfile -ExecutionPolicy Bypass -Command \"irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1 | iex\""
    } else {
        "curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash"
    }
}

pub fn guide() -> String {
    format!(
        "AlphaCode quickstart ({})\n\n1. Run alphacode and follow connection setup. Send: Reply with READY. Continue after the connection answers.\n2. Try this 60-second task: Explain this directory and suggest one small improvement. Ask before changing files.\n3. /model selects a model; /help shows help; alphacode update installs updates.\n\nGUI: alphacode gui\nMCP: configure ~/.alphacode/mcp.json (or ALPHACODE_HOME/mcp.json).\nResume: alphacode --resume, or use the session picker.\nHelp: /help or https://github.com/dragonked2/alphacode/issues\nInstall: {}\nUpdates preserve user configuration; source checkouts use fast-forward updates and retain local edits.\n",
        std::env::consts::OS,
        install_command(std::env::consts::OS)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_names_connection_example_and_discovery_paths() {
        let text = guide();
        for required in [
            "READY",
            "60-second",
            "/model",
            "/help",
            "alphacode update",
            "alphacode gui",
            "mcp.json",
            "--resume",
        ] {
            assert!(text.contains(required), "{required}");
        }
        assert!(install_command("windows").contains("install.ps1"));
        assert!(install_command("linux").contains("install.sh"));
        assert_eq!(install_command("linux"), install_command("macos"));
    }
}
