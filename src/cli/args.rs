use clap::{Parser, Subcommand, ValueEnum};

use super::provider_init::ProviderChoice;

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum TranscriptModeArg {
    Insert,
    Append,
    Replace,
    Send,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum CompletionShellArg {
    Bash,
    Zsh,
    Fish,
    Powershell,
    Elvish,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum GoogleAccessTierArg {
    Full,
    Readonly,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum ProviderAuthArg {
    /// Send the API key as Authorization: Bearer <key> (OpenAI-compatible default)
    Bearer,
    /// Send the API key in an API-key header (defaults to api-key)
    ApiKey,
    /// Do not send authentication, useful for localhost model servers
    None,
}

#[derive(Parser, Debug)]
#[command(name = "alphacode")]
#[command(version = crate::alphacode_build_meta::version())]
#[command(about = "AlphaCode — coding workspace for the terminal and desktop")]
#[command(
    after_help = "Examples:\n  alphacode                        Start the terminal workspace\n  alphacode gui                    Open the desktop app\n  alphacode run 'fix the tests'    Run one task and exit\n  alphacode login                  Connect a provider\n  alphacode quickstart             60-second first-run guide\n  alphacode doctor                 Diagnose setup problems\n  alphacode --resume               Pick a previous session to resume\n\nMost-used commands: run, gui, login, quickstart, doctor, session, provider.\nRun 'alphacode <command> --help' for details on any command.\n\nWebsite: https://alphacli.github.io/\nSource:  https://github.com/dragonked2/alphacode"
)]
pub(crate) struct Args {
    /// Initial provider to use (default: auto-detect). Run `alphacode provider list` for every provider id, or `alphacode login` to connect one. Interactive sessions can switch providers with /model.
    #[arg(
        short,
        long,
        default_value = "auto",
        global = true,
        // ~50 provider ids would bury the rest of --help; the full list is
        // one `alphacode provider list` away (named in the help text above).
        hide_possible_values = true,
        help_heading = "Start"
    )]
    pub(crate) provider: ProviderChoice,

    /// Working directory for the local client process
    #[arg(short = 'C', long, global = true, help_heading = "Start")]
    pub(crate) cwd: Option<String>,

    /// Working directory to send to a remote server when using --socket
    #[arg(long, global = true, help_heading = "Advanced")]
    pub(crate) remote_working_dir: Option<String>,

    /// Skip the automatic update check
    #[arg(long, global = true, help_heading = "Advanced")]
    pub(crate) no_update: bool,

    /// Auto-update when new version is available (default: true for release builds)
    #[arg(long, global = true, default_value = "true", help_heading = "Advanced")]
    pub(crate) auto_update: bool,

    /// Log tool inputs/outputs and token usage to stderr
    #[arg(long, global = true, help_heading = "Advanced")]
    pub(crate) trace: bool,

    /// Suppress non-error CLI/status output for scripting and wrappers
    #[arg(long, global = true, help_heading = "Advanced")]
    pub(crate) quiet: bool,

    /// Resume a session by ID, or list sessions if no ID provided
    #[arg(long, global = true, num_args = 0..=1, default_missing_value = "",
        help_heading = "Start"
    )]
    pub(crate) resume: Option<String>,

    /// Internal: launched as a freshly spawned window, so skip heavy local resume bootstrap.
    #[arg(long, global = true, hide = true)]
    pub(crate) fresh_spawn: bool,

    /// Internal: canonical global hotkey that launched this process.
    #[arg(long, global = true, hide = true, value_name = "CHORD")]
    pub(crate) spawn_hotkey: Option<String>,

    /// Internal: detached helper process that waits for the parent to exit,
    /// then execs into the reload-target binary. Used on Windows where the
    /// running executable cannot be replaced in-place.
    #[arg(long, global = true, hide = true)]
    pub(crate) internal_reload_helper: bool,

    /// Internal: path to the binary that the reload helper should exec into.
    #[arg(long, global = true, hide = true)]
    pub(crate) reload_target: Option<String>,

    /// Internal: parent process ID for the reload helper to wait on.
    #[arg(long, global = true, hide = true)]
    pub(crate) parent_pid: Option<u32>,

    /// Disable auto-detection of alphacode repository and self-dev mode
    #[arg(long, global = true, help_heading = "Advanced")]
    pub(crate) no_selfdev: bool,

    /// Start the onboarding simulator on launch (same as `/onboarding-sim`).
    /// Steps through every first-run onboarding screen with synthetic data;
    /// never touches real auth state.
    #[arg(long = "onboarding-sim", hide = true)]
    pub(crate) onboarding_sim: bool,

    /// Launch the normal TUI, skip onboarding, then autoplay a safe simulation
    /// of receiving, downloading, installing, and restarting after an update.
    #[arg(long = "update-sim", hide = true)]
    pub(crate) update_sim: bool,

    /// Custom socket path for server/client communication
    #[arg(long, global = true, help_heading = "Advanced")]
    pub(crate) socket: Option<String>,

    /// Enable debug socket (broadcasts all TUI state changes)
    #[arg(long, global = true, help_heading = "Advanced")]
    pub(crate) debug_socket: bool,

    /// Model to use (e.g., claude-opus-4-6, gpt-5.5)
    #[arg(short, long, global = true, help_heading = "Start")]
    pub(crate) model: Option<String>,

    /// Named provider profile from [providers.<name>] in config.toml.
    /// Implies --provider openai-compatible for OpenAI-compatible profiles.
    #[arg(long, global = true, help_heading = "Start")]
    pub(crate) provider_profile: Option<String>,

    /// Tool profile to expose to the model: full, acp, minimal/lite/small, or none/off/disabled.
    /// Unknown values are rejected: a typo must never silently widen to the
    /// unrestricted toolset.
    #[arg(
        long,
        global = true,
        value_parser = ["full", "acp", "minimal", "lite", "small", "none", "off", "disabled"],
        ignore_case = true,
        help_heading = "Tools"
    )]
    pub(crate) tool_profile: Option<String>,

    /// Comma-separated explicit allow-list of tools to expose, e.g. bash,read,write,apply_patch. Use '*' or 'all' for the unrestricted full toolset.
    #[arg(long, global = true, help_heading = "Tools")]
    pub(crate) tools: Option<String>,

    /// Comma-separated list of tools to hide after applying the selected profile.
    #[arg(long, global = true, help_heading = "Tools")]
    pub(crate) disabled_tools: Option<String>,

    /// Hide all built-in tools unless --tools or [tools].enabled opts tools back in.
    #[arg(long, global = true, help_heading = "Tools")]
    pub(crate) disable_base_tools: bool,

    /// Permission mode: plan (read-only, ask before edits/shell), build
    /// (full access), ask (confirm mutating/external calls), or auto
    /// (full access, never prompt). Unknown values are rejected.
    #[arg(
        long,
        global = true,
        value_parser = ["plan", "build", "ask", "auto"],
        ignore_case = true,
        help_heading = "Tools"
    )]
    pub(crate) permission_mode: Option<String>,

    /// MCP tool exposure mode: auto, eager, or deferred.
    #[arg(long, global = true, value_parser = ["auto", "eager", "deferred"],
        help_heading = "Tools"
    )]
    pub(crate) mcp_tools: Option<String>,

    /// Token estimate at which --mcp-tools=auto switches to deferred exposure.
    #[arg(long, global = true, value_name = "TOKENS", help_heading = "Tools")]
    pub(crate) mcp_tools_token_threshold: Option<usize>,

    /// Open the desktop GUI.
    #[arg(long, help_heading = "Start")]
    pub(crate) gui: bool,

    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub(crate) enum Command {
    /// Open the desktop GUI.
    Gui {
        /// Print a machine-readable status snapshot.
        #[arg(long)]
        once: bool,
        /// Internal desktop transport.
        #[arg(long, hide = true, conflicts_with = "once")]
        bridge: bool,
        /// Open the web GUI in the default browser (served on localhost).
        #[arg(long, conflicts_with_all = ["once", "bridge"])]
        web: bool,
    },
    /// Start the agent server (background daemon)
    Serve {
        /// Internal: mark this server as temporary so it can self-clean when its owner exits.
        #[arg(long, hide = true)]
        temporary_server: bool,

        /// Internal: owning process pid for a temporary server.
        #[arg(long, hide = true)]
        owner_pid: Option<u32>,

        /// Internal: idle shutdown timeout in seconds for a temporary server.
        #[arg(long, hide = true)]
        temp_idle_timeout_secs: Option<u64>,

        /// Stable display name for this server in connected clients and session pickers.
        ///
        /// Useful for long-lived remote runtimes, e.g. `fabian`, `john`, or
        /// `mount-cloud-fabian`. Unsafe characters are normalized before use.
        #[arg(long)]
        server_name: Option<String>,
    },

    /// Run as an Agent Client Protocol (ACP) adapter backed by the AlphaCode daemon
    Acp,

    /// Internal MCP stdio bridge for Claude Code desktop control.
    #[command(name = "mcp-desktop", hide = true)]
    McpDesktop,

    /// Manage the background server daemon (e.g. `alphacode server stop`).
    Server {
        #[command(subcommand)]
        action: ServerCommand,
    },

    /// Connect to a running server in a line REPL. Run `alphacode` for the full TUI.
    Connect,

    /// Find ways to support the AlphaCode project
    Support {
        #[command(subcommand)]
        action: SupportAction,
    },

    /// Run a single message and exit
    Run {
        /// Emit a machine-readable JSON result instead of streaming text
        #[arg(long, conflicts_with = "ndjson")]
        json: bool,

        /// Emit newline-delimited JSON events while the response streams
        #[arg(long, conflicts_with = "json")]
        ndjson: bool,

        /// Read a UTF-8 prompt from a file
        #[arg(long, value_name = "PATH", conflicts_with = "stdin")]
        prompt_file: Option<std::path::PathBuf>,

        /// Read a UTF-8 prompt from standard input until EOF
        #[arg(long)]
        stdin: bool,

        /// The message to send
        #[arg(
            required_unless_present_any = ["prompt_file", "stdin"],
            conflicts_with_all = ["prompt_file", "stdin"]
        )]
        message: Option<String>,
    },

    /// Login to a provider via OAuth, API key, or local credentials
    Login {
        /// Provider to log in to. Equivalent to --provider for this command, e.g. `alphacode login google`.
        // Distinct clap id: the global `--provider` flag also has id "provider";
        // sharing the id makes clap drop the flag inside `login` (so
        // `alphacode login --provider x` errors) and propagate the global default
        // into this positional.
        #[arg(value_enum, id = "login_provider", value_name = "PROVIDER")]
        provider: Option<ProviderChoice>,

        /// Account label for multi-account support (stored labels are auto-numbered)
        #[arg(long, short = 'a')]
        account: Option<String>,

        /// Do not try to open a browser locally. Useful over SSH or on headless machines.
        #[arg(long, alias = "headless")]
        no_browser: bool,

        /// Print a script-friendly auth URL and persist temporary login state for later completion.
        #[arg(long, conflicts_with_all = ["callback_url", "auth_code"])]
        print_auth_url: bool,

        /// Complete a previously printed auth flow using a full callback URL or query string.
        #[arg(long, conflicts_with = "auth_code")]
        callback_url: Option<String>,

        /// Complete a previously printed auth flow using a provider-issued authorization code.
        #[arg(long, conflicts_with = "callback_url")]
        auth_code: Option<String>,

        /// Emit machine-readable JSON for script-friendly login flows.
        #[arg(long)]
        json: bool,

        /// Resume a pending scriptable login flow that does not require callback/code input.
        #[arg(long, conflicts_with_all = ["print_auth_url", "callback_url", "auth_code"])]
        complete: bool,

        /// Save credentials without running the post-login live provider validation.
        /// Useful for offline setup, CI, or when entering credentials before network access is available.
        #[arg(long)]
        no_validate: bool,

        /// Gmail/Google access tier for non-interactive flows. Defaults to full.
        #[arg(long, value_enum)]
        google_access_tier: Option<GoogleAccessTierArg>,

        /// OpenAI-compatible API base URL. Used with --provider openai-compatible/custom profiles.
        #[arg(long)]
        api_base: Option<String>,

        /// OpenAI-compatible API key. If omitted, alphacode prompts securely when needed.
        #[arg(long)]
        api_key: Option<String>,

        /// Environment variable name to store/use for an OpenAI-compatible API key.
        #[arg(long)]
        api_key_env: Option<String>,
    },

    /// Log in to and manage your AlphaCode account
    Account {
        #[command(subcommand)]
        action: AccountCommand,
    },

    /// Run in simple REPL mode (no TUI)
    Repl,

    /// Update alphacode to the latest version
    Update,

    /// Diagnose the local setup: version, terminal capability, configuration,
    /// leftover processes, and the recon toolchain. Read-only.
    Doctor {
        /// Emit JSON instead of a human-readable report
        #[arg(long)]
        json: bool,
    },

    /// First-run guide: the 60-second path from install to a working first
    /// prompt, in plain text (works headless, no TUI needed).
    Quickstart,

    /// Bundle version, platform, and redacted logs into one shareable
    /// bug-report file (secrets are removed by the redaction engine).
    ReportBug {
        /// Where to write the bundle (default: a timestamped file in
        /// the alphacode directory).
        #[arg(long)]
        output: Option<String>,
    },

    /// Show build/version information in human or JSON form
    Version {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Print a shell completion script for alphacode to stdout
    /// (e.g. `alphacode completions bash > ~/.local/share/bash-completion/completions/alphacode`)
    Completions {
        /// Shell to generate completions for
        shell: CompletionShellArg,
    },

    /// Print the alphacode man page (roff) to stdout
    /// (e.g. `alphacode man > ~/.local/share/man/man1/alphacode.1`)
    Man,

    /// Show usage limits for connected providers
    Usage {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Inspect or change anonymous telemetry settings
    #[command(subcommand)]
    Telemetry(TelemetryCommand),

    /// Self-development mode: run as a canary session on the shared server
    #[command(alias = "selfdev")]
    SelfDev {
        /// Build and test a new canary version before launching
        #[arg(long)]
        build: bool,
    },

    /// Debug socket CLI - interact with running alphacode server
    Debug {
        /// Debug command to run (list, start, sessions, create_session, message, tool, state, history, etc.)
        #[arg(default_value = "help")]
        command: String,

        /// Optional argument for the command
        #[arg(default_value = "")]
        arg: String,

        /// Target a specific session by ID
        #[arg(short = 'S', long)]
        session: Option<String>,

        /// Connect to specific server socket path
        #[arg(short = 's', long)]
        socket: Option<String>,

        /// Wait for response to complete (for message command)
        #[arg(short, long)]
        wait: bool,
    },

    /// Authentication status and validation helpers
    #[command(subcommand)]
    Auth(AuthCommand),

    /// Provider discovery and selection helpers
    #[command(subcommand)]
    Provider(ProviderCommand),

    /// Memory management commands
    #[command(subcommand)]
    Memory(MemoryCommand),

    /// Session management commands
    #[command(subcommand)]
    Session(SessionCommand),

    /// Ambient mode management
    #[command(subcommand)]
    Ambient(AmbientCommand),

    /// Manage one-shot and recurring workspace jobs
    #[command(subcommand)]
    Schedule(ScheduleCommand),

    /// Optional AlphaCode Cloud/Jade integration commands
    #[command(subcommand)]
    Cloud(CloudCommand),

    /// Manage installed plugins
    #[command(subcommand)]
    Plugin(PluginCommand),

    /// Generate a pairing code for iOS/web client
    Pair {
        /// List paired devices instead of generating a code
        #[arg(long)]
        list: bool,

        /// Revoke a paired device by name or ID
        #[arg(long)]
        revoke: Option<String>,
    },

    /// Review and respond to pending ambient permission requests
    Permissions,

    /// Inject externally transcribed text into the active AlphaCode TUI
    Transcript {
        /// Transcript text. If omitted, reads from stdin.
        text: Option<String>,

        /// How to apply the transcript inside AlphaCode
        #[arg(long, value_enum, default_value = "send")]
        mode: TranscriptModeArg,

        /// Target a specific live session instead of the active TUI
        #[arg(short = 'S', long)]
        session: Option<String>,
    },

    /// Run configured dictation: send to last-focused alphacode client or type raw text
    Dictate {
        /// Type the transcript into the focused app instead of sending to alphacode
        #[arg(long)]
        r#type: bool,
    },

    /// Set up the platform global hotkey to launch alphacode
    SetupHotkey {
        /// Internal: run as the macOS hotkey listener process.
        #[arg(long, hide = true)]
        listen_macos_hotkey: bool,

        /// Internal: show a rate-limited shortcut reminder from a CLI SessionStart hook.
        #[arg(long, hide = true, value_name = "CLI")]
        notify_cli_launch: Option<String>,

        /// Internal: run as the Windows hotkey listener process.
        #[arg(long, hide = true)]
        listen_windows_hotkey: bool,

        /// Remove the installed platform global hotkey listener.
        #[arg(long)]
        uninstall: bool,
    },

    /// Install a launcher so alphacode appears in your app launcher
    SetupLauncher,

    /// Browser automation setup and status
    Browser {
        /// Action (setup, status)
        #[arg(default_value = "setup")]
        action: String,
    },

    /// Replay a saved session in the TUI
    Replay {
        /// Session ID, name, or path to session JSON file
        session: String,

        /// Replay related swarm sessions together in a synchronized multi-pane view
        #[arg(long)]
        swarm: bool,

        /// Export timeline as JSON instead of playing
        #[arg(long)]
        export: bool,

        /// Playback speed multiplier (default: 1.0)
        #[arg(long, default_value = "1.0")]
        speed: f64,

        /// Path to an edited timeline JSON file (overrides session timing)
        #[arg(long)]
        timeline: Option<String>,

        /// Auto-edit timeline: compress tool call wait times and gaps between prompts
        #[arg(long)]
        auto_edit: bool,

        /// Export as video file (auto-generates name if no path given)
        #[arg(long, default_missing_value = "auto", num_args = 0..=1)]
        video: Option<String>,

        /// Video width in columns (default: 120)
        #[arg(long, default_value = "120")]
        cols: u16,

        /// Video height in rows (default: 40)
        #[arg(long, default_value = "40")]
        rows: u16,

        /// Video frames per second (default: 60)
        #[arg(long, default_value = "60")]
        fps: u32,

        /// Force centered layout (overrides config)
        #[arg(long, conflicts_with = "no_centered")]
        centered: bool,

        /// Force left-aligned (non-centered) layout (overrides config)
        #[arg(long, conflicts_with = "centered")]
        no_centered: bool,
    },

    /// Model management commands
    #[command(subcommand)]
    Model(ModelCommand),

    /// Show live verification coverage. With no provider/model, prints the full coverage summary.
    #[command(name = "provider-test-coverage", alias = "model-status")]
    ProviderTestCoverage {
        /// Provider to look up. Omit provider and model to print the full coverage summary.
        #[arg(value_name = "PROVIDER")]
        provider_query: Option<String>,

        /// Model to look up. Defaults to the global --model value only when PROVIDER is supplied.
        #[arg(value_name = "MODEL")]
        model_query: Option<String>,

        /// Read coverage from this JSON file instead of the default live-test coverage ledger
        #[arg(long)]
        coverage_file: Option<String>,

        /// Maximum provider/model pairs to list in the full summary (0 = show all)
        #[arg(long, default_value_t = 0)]
        coverage_limit: usize,
    },

    /// Inspect and install the bug-bounty / recon toolchain (subfinder, httpx,
    /// katana, ffuf, dnsx, gau, waybackurls, nuclei, ...).
    ///
    /// `bugbounty` is accepted as an alias of `bug-bounty`: both spellings
    /// appeared in prompts and docs, and the unaliased form made the
    /// documented `alphacode bugbounty --print-token` fail as an unknown
    /// subcommand.
    #[command(name = "bug-bounty", alias = "bugbounty")]
    BugBounty {
        #[command(subcommand)]
        command: BugBountyCommand,
    },

    /// Diagnose why a provider/model or the model picker is broken by walking the
    /// strict end-to-end checkpoints (catalog, picker, model-switch, chat, streaming, tools).
    #[command(name = "provider-doctor", alias = "provider-strict-e2e")]
    ProviderDoctor {
        /// OpenAI-compatible provider id to diagnose (e.g. cerebras, fpt, nvidia-nim)
        #[arg(id = "doctor_provider", value_name = "PROVIDER")]
        provider: String,

        /// How much to exercise: offline (no key/no spend), catalog (key, ~no spend),
        /// or full (key, spends balance: chat + streaming + tools).
        #[arg(long, value_name = "TIER", default_value = "catalog")]
        tier: String,

        /// Emit the report as JSON for scripting
        #[arg(long)]
        json: bool,
    },

    /// Test authentication end-to-end: login (optional), credential probe, refresh, and provider smoke
    AuthTest {
        /// Run the provider login flow before validation (interactive/browser-based)
        #[arg(long)]
        login: bool,

        /// Test all currently configured supported auth providers instead of just --provider
        #[arg(long)]
        all_configured: bool,

        /// Skip the provider runtime smoke prompt
        #[arg(long)]
        no_smoke: bool,

        /// Skip the tool-enabled runtime smoke prompt (the same request path used during normal chat)
        #[arg(long)]
        no_tool_smoke: bool,

        /// Custom smoke prompt (default asks for AUTH_TEST_OK)
        #[arg(long)]
        prompt: Option<String>,

        /// Emit JSON report instead of human-readable output
        #[arg(long)]
        json: bool,

        /// Write the full auth-test report JSON to a file
        #[arg(long)]
        output: Option<String>,

        /// Show strict live provider/model E2E coverage instead of running auth tests
        #[arg(long, conflicts_with_all = ["login", "all_configured", "no_smoke", "no_tool_smoke", "prompt"])]
        coverage: bool,

        /// Fetch live model catalogs and verify context-window resolution for each model with metadata
        #[arg(long, conflicts_with_all = ["login", "no_smoke", "no_tool_smoke", "prompt", "coverage"])]
        context_audit: bool,

        /// Read coverage from this JSON file instead of the default live-test coverage ledger
        #[arg(long, requires = "coverage")]
        coverage_file: Option<String>,

        /// Maximum uncovered provider/model gaps to show in the text coverage report
        #[arg(long, requires = "coverage", default_value_t = 50)]
        coverage_limit: usize,
    },

    /// Save or restore the current set of open alphacode windows across a system reboot
    Restart {
        #[command(subcommand)]
        action: RestartCommand,
    },

    /// Show a live macOS menu bar indicator with running/streaming session counts
    #[command(alias = "menu-bar", alias = "statusbar")]
    Menubar {
        /// Print the current counts once as text and exit (no menu bar item)
        #[arg(long)]
        once: bool,

        /// Emit the current counts as JSON and exit
        #[arg(long, conflicts_with = "once")]
        json: bool,
    },

    /// Serve the stable harness API on a Unix socket, for SDK clients.
    ///
    /// This is the endpoint the TypeScript SDK (`@alphacode/sdk`) connects to. It
    /// ships in the released binary on purpose: the API is only "generally
    /// available" if reaching it does not require a Rust toolchain and a
    /// source checkout.
    #[cfg(unix)]
    #[command(name = "api-bridge", alias = "api")]
    ApiBridge {
        /// Path of the API socket to listen on (default: $XDG_RUNTIME_DIR/alphacode-api.sock)
        ///
        /// Named `--api-socket` rather than `--socket` because the global
        /// `--socket` already selects the *internal daemon* socket, and clap
        /// binds the global first: a subcommand `--socket` silently pointed
        /// both ends of the bridge at the same path.
        #[arg(long = "api-socket")]
        api_socket: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum TelemetryCommand {
    /// Show the current telemetry state without creating an anonymous ID
    Status {
        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },
    /// Enable anonymous usage telemetry
    Enable,
    /// Disable all telemetry persistently
    Disable,
}

#[derive(Subcommand, Debug)]
pub(crate) enum AccountCommand {
    /// Open browser-based device authorization and wait for plan activation
    Login {
        /// Do not open a browser automatically; print the public approval URL instead
        #[arg(long, alias = "headless")]
        no_browser: bool,
    },
    /// Show canonical account, plan, and usage status from /v1/me
    Status {
        /// Emit JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },
    /// Open the public AlphaCode account management page
    Manage,
    /// Revoke the current key when reachable, then securely clear local state
    Logout,
}

#[derive(Subcommand, Debug)]
pub(crate) enum SupportAction {
    /// Open the GitHub repository to star it manually
    Github,
    /// Open the project's donation page
    Donate,
}

#[derive(Subcommand, Debug)]
pub(crate) enum ServerCommand {
    /// Start the background server if it is not already running.
    Start {
        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Internal: hold a lightweight connection open until stdin closes.
    #[command(hide = true)]
    Keepalive,

    /// Pin the shared server channel to an installed version.
    ///
    /// Defaults to the active `current` version. This only selects the daemon's
    /// binary; run `alphacode server reload` separately to apply it.
    Promote {
        /// Installed version to promote (defaults to the current channel)
        version: Option<String>,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Gracefully reload the running background server onto the newest binary.
    ///
    /// This is the preferred way to pick up an upgrade: the daemon hands its
    /// live sessions off to a freshly exec'd server (the same path `/reload`
    /// uses), so headless/swarm work is preserved instead of being killed. If
    /// no server is running, this is a no-op. Use `server stop --force` only
    /// when you need to hard-retire a wedged daemon.
    Reload {
        /// Reload even if the running server is already on the newest binary.
        #[arg(long)]
        force: bool,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Stop the running background server and clear its socket.
    ///
    /// Prefer `server reload` after an upgrade; it preserves live sessions.
    /// `stop` terminates the daemon (SIGTERM, escalating to SIGKILL), which
    /// drops any in-flight headless/swarm sessions, so it requires `--force`
    /// as a deliberate acknowledgement.
    Stop {
        /// Confirm that terminating the daemon (and dropping live sessions) is intended.
        #[arg(long)]
        force: bool,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum CloudCommand {
    /// Upload, list, verify, and view cloud-synced sessions
    Sessions {
        #[command(subcommand)]
        action: CloudSessionsCommand,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum CloudSessionsCommand {
    /// Configure Jade API defaults for cloud sessions on this machine
    Configure {
        /// Jade Session API base URL
        #[arg(long)]
        api_base: Option<String>,

        /// Jade Session API bearer token. Prefer --api-token-env to avoid shell history.
        #[arg(long, conflicts_with = "api_token_env")]
        api_token: Option<String>,

        /// Read the Jade Session API bearer token from this environment variable
        #[arg(long, conflicts_with = "api_token")]
        api_token_env: Option<String>,

        /// Optional Jade token id, e.g. dev-admin
        #[arg(long)]
        api_token_id: Option<String>,

        /// Default Jade user id for commands that do not pass --user-id
        #[arg(long)]
        user_id: Option<String>,

        /// Default private Jade session helper path
        #[arg(long)]
        helper: Option<String>,

        /// Remove the saved cloud sessions config
        #[arg(long)]
        clear: bool,
    },

    /// Show saved Jade API defaults for cloud sessions without printing secrets
    Status {
        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Upload a specific local session JSON file to Jade cloud storage
    Upload {
        /// Path to a local AlphaCode session JSON file
        session_file: String,

        /// Upload without Jade's redaction pass
        #[arg(long)]
        raw: bool,

        #[command(flatten)]
        jade: JadeCloudOptions,
    },

    /// Upload the newest local AlphaCode session to Jade cloud storage
    UploadLatest {
        /// Directory containing local AlphaCode session JSON files
        #[arg(long, default_value = "~/.alphacode/sessions")]
        sessions_dir: String,

        /// Upload without Jade's redaction pass
        #[arg(long)]
        raw: bool,

        #[command(flatten)]
        jade: JadeCloudOptions,
    },

    /// Sync new or changed local sessions to Jade cloud storage (idempotent; safe to schedule)
    Sync {
        /// Directory containing local AlphaCode session JSON files (default: ~/.alphacode/sessions)
        #[arg(long)]
        sessions_dir: Option<String>,

        /// Only consider sessions modified within this many days (ignored with --all)
        #[arg(long)]
        since_days: Option<u64>,

        /// Sync all matching sessions regardless of age
        #[arg(long)]
        all: bool,

        /// Maximum number of sessions to upload in this run
        #[arg(long, default_value_t = 50)]
        max: usize,

        /// Skip this run if the last sync ran fewer than this many minutes ago (for cron/timers)
        #[arg(long)]
        min_interval_mins: Option<u64>,

        /// Upload without Jade's redaction pass
        #[arg(long)]
        raw: bool,

        /// Show what would be uploaded without uploading or recording state
        #[arg(long)]
        dry_run: bool,

        /// Re-upload sessions even if local sync state says they are unchanged
        #[arg(long)]
        force: bool,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,

        #[command(flatten)]
        jade: JadeCloudOptions,
    },

    /// List cloud-uploaded sessions from the Jade index
    List {
        /// Maximum number of sessions to show
        #[arg(long, default_value_t = 25)]
        limit: usize,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,

        #[command(flatten)]
        jade: JadeCloudOptions,
    },

    /// Verify that cloud metadata and the S3 session blob both exist
    Verify {
        /// Session ID to verify
        session_id: String,

        #[command(flatten)]
        jade: JadeCloudOptions,
    },

    /// Render a local HTML dashboard of cloud-uploaded sessions from the Jade index
    Dashboard {
        /// Maximum number of sessions to include
        #[arg(long, default_value_t = 100)]
        limit: usize,

        /// Write the dashboard HTML to this path (default: a temp file)
        #[arg(long)]
        output: Option<String>,

        /// Open the generated dashboard in the default browser
        #[arg(long)]
        open: bool,

        /// Also download each session and link rows to a local per-session viewer
        #[arg(long)]
        with_view: bool,

        #[command(flatten)]
        jade: JadeCloudOptions,
    },

    /// Download and view a cloud-uploaded session
    View {
        /// Session ID to view
        session_id: String,

        /// Output format
        #[arg(long, default_value = "summary")]
        format: CloudSessionViewFormat,

        /// Write HTML output to this path when --format html is used
        #[arg(long)]
        output: Option<String>,

        /// Open the generated HTML file when --format html is used
        #[arg(long)]
        open: bool,

        #[command(flatten)]
        jade: JadeCloudOptions,
    },
}

#[derive(Parser, Debug, Clone)]
pub(crate) struct JadeCloudOptions {
    /// Jade user id to pass to the dev helper
    #[arg(long, default_value = "dev")]
    pub(crate) user_id: String,

    /// AWS CLI profile used by the private dev Jade helper. If omitted, the helper decides.
    #[arg(long)]
    pub(crate) profile: Option<String>,

    /// AWS region used by the private dev Jade helper. If omitted, the helper decides.
    #[arg(long)]
    pub(crate) region: Option<String>,

    /// Path to the private Jade session helper. Defaults to $ALPHACODE_JADE_SESSIONS_HELPER or ~/jade/scripts/jade_sessions.py.
    #[arg(long)]
    pub(crate) helper: Option<String>,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub(crate) enum CloudSessionViewFormat {
    Summary,
    Json,
    Html,
}

impl CloudSessionViewFormat {
    pub(crate) fn as_arg(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Json => "json",
            Self::Html => "html",
        }
    }
}

#[derive(Subcommand, Debug)]
pub(crate) enum RestartCommand {
    /// Save a reboot snapshot of currently active alphacode windows
    Save {
        /// Restore this reboot snapshot automatically the next time plain `alphacode` starts
        #[arg(long)]
        auto_restore: bool,
    },
    /// Restore the most recently saved reboot snapshot
    Restore,
    /// Show the currently saved reboot snapshot
    Status,
    /// Remove the currently saved reboot snapshot
    Clear,
}

#[derive(Subcommand, Debug)]
pub(crate) enum PluginCommand {
    /// List all installed plugins
    List {
        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Install a plugin from a local directory
    Install {
        /// Path to the plugin directory (must contain plugin.json)
        path: String,

        /// Install from a Git repository URL
        #[arg(long)]
        git: bool,

        /// Install the exact Git commit identified by its full hash
        #[arg(long, requires = "git", value_name = "COMMIT")]
        rev: Option<String>,
    },

    /// Remove an installed plugin
    Remove {
        /// Plugin name to remove
        name: String,
    },

    /// Show detailed info about an installed plugin
    Info {
        /// Plugin name
        name: String,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ModelCommand {
    /// List model names you can pass to -m/--model
    List {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,

        /// Show provider/selection summary before the list
        #[arg(long)]
        verbose: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum SessionCommand {
    /// Rename a saved session's human-readable name/title
    Rename {
        /// Session ID or memorable short name, e.g. fox
        session: String,

        /// New session name/title
        #[arg(required_unless_present = "clear")]
        name: Option<String>,

        /// Clear the custom session name/title
        #[arg(long, conflicts_with = "name")]
        clear: bool,

        /// Emit JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },
    /// Export a session as Markdown, JSON, or a shareable HTML file
    /// (credential-shaped strings are redacted unless --no-redact)
    Export {
        /// Session ID or memorable short name
        session: String,

        /// Export format: md, json, or html
        #[arg(long, default_value = "md")]
        format: String,

        /// Write to this file instead of stdout
        #[arg(long, short = 'o')]
        output: Option<String>,

        /// Do not redact credential-shaped strings from the export
        #[arg(long)]
        no_redact: bool,
    },
    /// Import a session previously exported as JSON (or a Claude
    /// Code / Codex JSONL transcript) as a new resumable session
    Import {
        /// Path to the exported session file
        path: String,
    },
    /// Search saved sessions by keyword (title matches rank first)
    Search {
        /// Search terms
        query: Vec<String>,

        /// Maximum hits to show
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Emit JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },
    /// Fork a session into a new session, optionally truncated at a
    /// message index (the original is untouched)
    Fork {
        /// Session ID or memorable short name
        session: String,

        /// Keep only the first N messages
        #[arg(long)]
        at_message: Option<usize>,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ProviderCommand {
    /// List provider IDs you can pass to -p/--provider
    List {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Show the currently requested and resolved provider selection
    Current {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Manage API keys for a provider (up to nine keys; quota errors rotate automatically)
    Keys {
        /// Provider API key variable, e.g. OPENROUTER_API_KEY or OPENAI_API_KEY
        env_key: String,
        /// Private env file name under alphacode's config directory
        #[arg(long)]
        env_file: String,
        /// Add a key from stdin (use `-` to remove a numbered key)
        #[arg(long, conflicts_with = "remove")]
        add_stdin: bool,
        /// Remove key slot 1 through 9
        #[arg(long, conflicts_with = "add_stdin")]
        remove: Option<u8>,
        /// Emit masked key slots as JSON
        #[arg(long)]
        json: bool,
    },

    /// Add a named OpenAI-compatible API provider profile
    Add {
        /// Profile name used with --provider-profile and config defaults, e.g. my-gateway
        name: String,

        /// OpenAI-compatible API base URL, e.g. https://llm.example.com/v1
        #[arg(long, alias = "api-base")]
        base_url: String,

        /// Default model id for this provider profile
        #[arg(short, long)]
        model: String,

        /// Optional model context window in tokens
        #[arg(long)]
        context_window: Option<usize>,

        /// Environment variable name that contains the API key
        #[arg(long, conflicts_with = "no_api_key")]
        api_key_env: Option<String>,

        /// API key value to store in alphacode's private provider env file. Prefer --api-key-stdin for shell history safety.
        #[arg(long, conflicts_with_all = ["api_key_stdin", "no_api_key"])]
        api_key: Option<String>,

        /// Read the API key from stdin and store it in alphacode's private provider env file
        #[arg(long, conflicts_with = "no_api_key")]
        api_key_stdin: bool,

        /// Configure the provider with no API key/authentication
        #[arg(long, conflicts_with_all = ["api_key", "api_key_stdin", "api_key_env"])]
        no_api_key: bool,

        /// Authentication style for the API key
        #[arg(long, value_enum)]
        auth: Option<ProviderAuthArg>,

        /// Header name when --auth api-key is used (default: api-key)
        #[arg(long)]
        auth_header: Option<String>,

        /// Private env file name under alphacode's app config directory for stored API keys
        #[arg(long)]
        env_file: Option<String>,

        /// Make this profile the startup default provider/model
        #[arg(long, alias = "default")]
        set_default: bool,

        /// Replace an existing profile with the same name
        #[arg(long)]
        overwrite: bool,

        /// Allow provider-routing features for OpenRouter-style gateways
        #[arg(long)]
        provider_routing: bool,

        /// Fetch/list models from the provider's /models endpoint
        #[arg(long)]
        model_catalog: bool,

        /// Emit JSON instead of human-readable setup output
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum AuthCommand {
    /// Show configured authentication status for model/tool providers
    Status {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Diagnose provider auth issues and suggest next steps
    Doctor {
        /// Optional provider id or alias to focus diagnosis on one provider
        #[arg(id = "auth_provider", value_name = "PROVIDER")]
        provider: Option<String>,

        /// Run live post-login validation for configured providers during diagnosis
        #[arg(long)]
        validate: bool,

        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum BugBountyCommand {
    /// Orchestrate a complete bug bounty workflow against a target.
    /// Runs the full pipeline: recon → attack surface mapping → vuln discovery → exploitation.
    Orchestrate {
        /// Target domain or URL
        #[arg(value_name = "TARGET")]
        target: String,

        /// Output directory for results
        #[arg(short, long, default_value = "bugbounty_output")]
        output: String,

        /// Run in silent mode (less output)
        #[arg(long)]
        silent: bool,

        /// Emit JSON output
        #[arg(long)]
        json: bool,

        /// Dry run — show what would be executed without running
        #[arg(long)]
        dry_run: bool,

        /// Resume from previous run. Named `--resume-run`, not
        /// `--resume`: the global `--resume` is `Option<String>`
        /// (session id) and is propagated into every subcommand, so a
        /// local `bool` field with the same clap id made
        /// `bug-bounty orchestrate` panic in clap's downcast on every
        /// invocation (found by dogfooding v1.1.23).
        #[arg(long = "resume-run")]
        resume_run: bool,

        /// Hide the per-action target in the workflow view. By default
        /// every planned action is displayed with the exact target it
        /// will act on (v1.1.36 R-8), so an operator can see precisely
        /// which host a scanner will touch before it runs.
        #[arg(long)]
        hide_action_targets: bool,
    },
    /// Report which recon tools are present and which are missing, with the
    /// exact install command for each.
    Doctor {
        /// Only report on these tools (default: all)
        #[arg(value_name = "TOOL")]
        tools: Vec<String>,

        /// Emit JSON instead of markdown
        #[arg(long)]
        json: bool,
    },
    /// Install the named recon tools. Nothing is installed implicitly by the
    /// agent; this is always an explicit, user-initiated action.
    Install {
        /// Tools to install. Omit to install the whole default pipeline.
        #[arg(value_name = "TOOL")]
        tools: Vec<String>,

        /// Install every tool the orchestrator's task graph can drive,
        /// including the heavyweight scanners (nmap, sqlmap, nikto) that the
        /// default pipeline deliberately leaves out.
        #[arg(long, conflicts_with = "dry_run")]
        all: bool,

        /// Show what would run without installing anything
        #[arg(long)]
        dry_run: bool,

        /// Emit JSON instead of a human-readable log
        #[arg(long)]
        json: bool,
    },
    /// List the tools that can be installed automatically.
    List {
        /// Emit JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Print a blank program definition (program.json) for a platform.
    /// The template contains structure only — no targets; fill in the
    /// scope from the program brief and place it in the hunt directory.
    ProgramTemplate {
        /// Platform: hackerone, bugcrowd, intigriti, yeswehack, or a
        /// custom label
        #[arg(long, default_value = "hackerone")]
        platform: String,
    },
    /// Inspect and drive the submission transaction ledger of a hunt
    /// directory. Submissions are exactly-once, approval-gated, and
    /// reconciled — never blind-retried.
    Submissions {
        /// Hunt directory holding submissions.json (and program.json)
        #[arg(long, default_value = "bugbounty_output")]
        dir: String,

        /// Emit JSON output
        #[arg(long)]
        json: bool,

        #[command(subcommand)]
        action: SubmissionCommand,
    },
    /// Issue an engagement grant the agent can install from inside a session.
    ///
    /// Writes `~/.alphacode/engagement.token` (owner-only) recording exactly
    /// what is authorized, and prints the token. The agent then calls
    /// `investigation` with `action: "authorize"` and that token. This is the
    /// operator channel: the agent's own write tools refuse `~/.alphacode`, so a
    /// grant cannot be manufactured from tool input.
    ///
    /// `token` is accepted as an alias because the grant is what the command
    /// prints and what the in-session `authorize` action consumes.
    /// Record the operator's submission decision for an engagement.
    ///
    /// Writes `operator-decision.json` in the Alphacode home, which
    /// agent tools refuse exactly like the engagement grant file, and
    /// the command-risk gate refuses this invocation from agent tools
    /// — the agent may request a decision, never record one. Until a
    /// decision exists the engagement reads `pending` and its
    /// submission report stays watermarked DRAFT.
    Decide {
        /// Engagement session id (shown in investigation status/summary)
        #[arg(long)]
        session: String,
        /// Decide one finding instead of the whole engagement
        #[arg(long)]
        finding: Option<String>,
        /// The decision: approved or rejected
        #[arg(long, value_parser = ["approved", "rejected"])]
        decision: String,
        /// Who decided
        #[arg(long, default_value = "operator")]
        by: String,
        /// Decision note
        #[arg(long, default_value = "")]
        note: String,
    },
    #[command(alias = "token")]
    PrintToken {
        /// In-scope rule: a host, domain (`example.com`, `*.example.com`),
        /// IP, CIDR, or URL prefix. Repeat for multiple rules.
        #[arg(long = "scope", value_name = "RULE", required = true)]
        scope: Vec<String>,

        /// Explicit exclusion. Repeatable. Exclusions always win.
        #[arg(long = "exclude", value_name = "RULE")]
        exclude: Vec<String>,

        /// Maximum requests per second the grant allows.
        #[arg(long = "rate", value_name = "RPS", default_value_t = 5)]
        rate: u32,

        /// Maximum concurrent network operations the grant allows.
        #[arg(long = "concurrency", value_name = "N", default_value_t = 4)]
        concurrency: u32,

        /// How long the grant stays valid, in hours.
        #[arg(long = "valid-hours", value_name = "HOURS", default_value_t = 12)]
        valid_hours: i64,

        /// Print the grant JSON (including the token) instead of a short summary.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum SubmissionCommand {
    /// List all submission records and their states.
    List,
    /// Open a submission transaction for a finding (state DISCOVERED).
    Begin {
        /// Finding identifier
        #[arg(long)]
        finding: String,
        /// Report title
        #[arg(long)]
        title: String,
        /// Root-cause identity (dedup key across findings and sessions)
        #[arg(long)]
        root_cause: Option<String>,
        /// Platform label (default: the program's, else hackerone)
        #[arg(long)]
        platform: Option<String>,
    },
    /// Evaluate a finding against the reportability gate (scope, proof,
    /// impact, reproduction, duplicates, program policy).
    Validate {
        /// Finding identifier (must have a submission record)
        #[arg(long)]
        finding_id: String,
        /// Path to the finding JSON
        #[arg(long)]
        finding: String,
        /// Path to observed HTTP exchanges JSON (default: none)
        #[arg(long)]
        observed: Option<String>,
    },
    /// Mark a validated finding's report as drafted.
    Draft {
        /// Finding identifier
        #[arg(long)]
        finding: String,
    },
    /// Move a drafted report to AWAITING_APPROVAL.
    RequestApproval {
        /// Finding identifier
        #[arg(long)]
        finding: String,
    },
    /// Record the user's explicit approval for a submission.
    Approve {
        /// Finding identifier
        #[arg(long)]
        finding: String,
        /// Who approved
        #[arg(long)]
        by: String,
        /// Approval note
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Begin the (single) submission attempt. Requires approval.
    Start {
        /// Finding identifier
        #[arg(long)]
        finding: String,
    },
    /// Mark an in-progress submission's outcome as uncertain. Never
    /// retry from here — reconcile.
    Uncertain {
        /// Finding identifier
        #[arg(long)]
        finding: String,
        /// What happened (timeout, crash, lost session)
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Reconcile an uncertain submission against the platform's actual
    /// state: with --report-id when the report is found on the platform,
    /// without when inspection found no submission (voids approval).
    Reconcile {
        /// Finding identifier
        #[arg(long)]
        finding: String,
        /// Report id observed on the platform, if any
        #[arg(long)]
        report_id: Option<String>,
        /// Who reconciled
        #[arg(long, default_value = "operator")]
        by: String,
        /// Inspection note
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Confirm an in-progress submission with its platform report id.
    Confirm {
        /// Finding identifier
        #[arg(long)]
        finding: String,
        /// Report id issued by the platform
        #[arg(long)]
        report_id: String,
    },
    /// Mark a submitted report as triaged.
    Triage {
        /// Finding identifier
        #[arg(long)]
        finding: String,
    },
    /// Close a submission record (resolved or closed).
    Close {
        /// Finding identifier
        #[arg(long)]
        finding: String,
        /// Close as resolved (default: closed without resolution)
        #[arg(long)]
        resolved: bool,
        /// Closing note
        #[arg(long, default_value = "")]
        note: String,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum AmbientCommand {
    /// Show ambient mode status
    Status,
    /// Show recent ambient activity log
    Log,
    /// Manually trigger an ambient cycle
    Trigger,
    /// Stop ambient mode
    Stop,
    /// Run an ambient cycle in a visible TUI (internal, spawned by the ambient runner)
    #[command(hide = true)]
    RunVisible,
}

#[derive(Subcommand, Debug)]
pub(crate) enum ScheduleCommand {
    /// Schedule a fresh session in the current workspace
    Create {
        /// Delay before the first run, in minutes
        #[arg(long, conflicts_with = "at", required_unless_present_any = ["at", "every_minutes"])]
        in_minutes: Option<std::num::NonZeroU32>,
        /// RFC 3339 timestamp for the first run
        #[arg(long)]
        at: Option<String>,
        /// Repeat at this interval in minutes
        #[arg(long)]
        every_minutes: Option<std::num::NonZeroU32>,
        /// Read a UTF-8 prompt from a file
        #[arg(long, value_name = "PATH", conflicts_with = "stdin")]
        prompt_file: Option<std::path::PathBuf>,
        /// Read a UTF-8 prompt from standard input
        #[arg(long)]
        stdin: bool,
        /// The task prompt
        #[arg(required_unless_present_any = ["prompt_file", "stdin"], conflicts_with_all = ["prompt_file", "stdin"])]
        message: Option<String>,
    },
    /// List jobs and their next due times
    List {
        #[arg(long)]
        json: bool,
    },
    /// Pause future runs of a job
    Pause { id: String },
    /// Resume a paused job
    Resume { id: String },
    /// Cancel future runs of a job
    Cancel { id: String },
}

#[derive(Subcommand, Debug)]
pub(crate) enum MemoryCommand {
    /// List all stored memories
    List {
        /// Filter by scope (project, global, all)
        #[arg(short, long, default_value = "all")]
        scope: String,

        /// Filter by tag
        #[arg(short, long)]
        tag: Option<String>,
    },

    /// Search memories by query
    Search {
        /// Search query
        query: String,

        /// Use semantic search (embedding-based) instead of keyword
        #[arg(short, long)]
        semantic: bool,
    },

    /// Export memories to a JSON file
    Export {
        /// Output file path
        output: String,

        /// Export scope (project, global, all)
        #[arg(short, long, default_value = "all")]
        scope: String,
    },

    /// Import memories from a JSON file
    Import {
        /// Input file path
        input: String,

        /// Import scope (project, global)
        #[arg(short, long, default_value = "project")]
        scope: String,

        /// Overwrite existing memories with same ID
        #[arg(long)]
        overwrite: bool,
    },

    /// Show memory statistics
    Stats,

    /// Clear test memory storage (used by debug sessions)
    ClearTest,
}

#[cfg(test)]
mod tests;
