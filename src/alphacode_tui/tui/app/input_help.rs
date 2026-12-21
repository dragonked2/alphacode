use super::*;

impl App {
    pub(super) fn command_help(&self, topic: &str) -> Option<String> {
        let topic = topic.trim().trim_start_matches('/').to_lowercase();
        let help = match topic.as_str() {
            "help" | "commands" => {
                "/help\nOpen the command and keyboard reference. Press / or Ctrl+F inside help to filter it. Enter browses results; Esc clears the filter, then closes help. F1 closes help directly.\n\n/help <command>\nShow detailed help for one command."
            }
            "gui" => {
                "gui\nAlphaCode also has a desktop GUI: run `alphacode gui` in a terminal to open it, or `alphacode gui --web` for the browser version. The GUI and the TUI share the same sessions."
            }
            "mcp" => {
                "mcp\n/mcp or /mcp status lists configured servers, transport, and current status. In a local TUI, run /mcp add burp to install Burp's standard local HTTP endpoint, set BURP_MCP_TOKEN to Burp's agent token, then run /restart to load the new config. If AlphaCode was started without the variable, exit and launch it from an environment where it is set; /restart cannot change the process environment. Then check /mcp status. Use /mcp edit for other servers or to change the saved definition. In Settings → Connectors in the GUI, you can add, test, enable, disable, and remove servers. For remote TUI sessions, MCP config belongs on the server machine; use that machine's GUI Connectors page or edit its file.\n\nBurp Suite Professional: create an MCP agent in Burp's Agents tab and copy its token. Burp listens on the same computer only.\n\nCaido's documented server is a community project and can be built locally; see https://docs.caido.io/app/tutorials/mcp.\n\nServers defined inside a repository (.alphacode/mcp.json or .mcp.json) are discoverable but never run automatically. Review and copy a project server into your user config before running it."
            }
            "find" | "search" => {
                "/find [text]\nFind text in the transcript and jump to each match.\n\nOpens a search bar above the composer. The query filters the transcript live, Enter and the arrow keys step through the matches (scrolling the viewport to each one), Alt+C toggles case-sensitivity, and Esc closes the bar.\n\n/find\nOpen the search with an empty query.\n\n/find needle\nOpen the search with 'needle' already filled in.\n\nCtrl+F does the same thing with the keyboard."
            }
            "compact" => {
                "/compact\nForce context compaction now.\nStarts background summarization and applies it automatically when ready.\n\n/compact mode\nShow current compaction mode for this session.\n\n/compact mode <reactive|proactive|semantic>\nChange compaction mode for this session."
            }
            "cache" => {
                "/cache stats\nShow KV cache stats for this session: cache read/write totals, hit ratios, current baseline, and recent miss attributions.\n\n/cache\nToggle Anthropic cache TTL between 5 minutes and 1 hour.\n\n/cache 1h  or  /cache 5m\nSet Anthropic cache TTL explicitly."
            }
            "fix" => {
                "/fix\nRun recovery actions when the model cannot continue.\nRepairs missing tool outputs, resets provider session state, and starts compaction when possible."
            }
            "rewind" => {
                "/rewind\nShow numbered conversation history.\n\n/rewind N\nRewind to message N (drops everything after it and resets provider session).\n\n/rewind undo\nUndo the most recent rewind and restore the removed messages."
            }
            "copy" => {
                "/copy\nCopy the entire current session to the system clipboard as readable Markdown.\n\nIncludes all retained conversation messages and tool calls/results, including history hidden by compaction, folded output, or /cls. Preserves original text without terminal borders or soft wrapping. Available in-progress text is labeled as a snapshot. Image attachments are represented by labels; binary payloads and opaque provider replay state are omitted.\n\nConnected clients request the full transcript from their attached server session. Clipboard work runs in the background. Native clipboard access or a terminal that supports clipboard forwarding is required; terminal forwarding limits may apply."
            }
            "clear" => {
                "/clear\nClear current conversation, queue, and display; starts a fresh session."
            }
            "cls" | "clear-view" => {
                "/cls\nClear the rendered view only. The model keeps its full context; nothing is sent or forgotten. Also on Ctrl+L."
            }
            "model" | "set" => {
                "/model\nOpen model picker.\n\n/model <name>\nSwitch model.\n\n/model <name>@<provider>\nPin OpenRouter routing (@auto clears pin).\n\n/set model <name>\nAlias for /model <name>. Works with any provider-style model id\nincluding TokenRouter: /set model qwen/qwen3.8-max-free\n\nExamples:\n  /model claude-opus-4-6\n  /set model qwen/qwen3.8-max-free\n  /model gpt-5.5\n  /model deepseek/deepseek-chat"
            }
            "provider-test-coverage"
            | "provider test coverage"
            | "model-status"
            | "model status" => {
                "/provider-test-coverage\nShow alphacode live verification evidence for the current provider/model.\n\n/provider-test-coverage <provider> <model>\nLook up a specific provider/model pair in the live-test coverage ledger.\n\nThe report shows last-tested time, alphacode build, passed/missing checkpoints, readiness gaps, and a caveat that missing evidence is not a provider failure."
            }
            "engagement" | "security engagement" => {
                "/engagement [status]\nShow the current local security-engagement checkpoint: scope-rule counts, hypothesis states, ledger budgets, in-flight work, assets without validated experiments, and the highest-ranked in-scope lead. This is a read-only view and does not send requests.\n\nA missing checkpoint or empty candidate list is not evidence that a target is secure or that coverage is complete. Remote engagement state is held by the server; ask the connected agent to run investigation status."
            }
            "refresh-model-list" => {
                "/refresh-model-list\nForce-refresh provider model catalogs, update /model, and persist the refreshed cache."
            }
            "agents" => {
                "/agents\nOpen the agent-model config picker.\n\n/agents <swarm|review|judge|memory|ambient>\nJump straight to that agent role's saved model override."
            }
            "swarm-prompt" => {
                "/swarm-prompt\nOpen the active swarm routing prompt in $VISUAL or $EDITOR.\n\nAlphacode uses a nonblank project override at ./.alphacode/swarm-prompt.md when present, then ~/.alphacode/swarm-prompt.md, then the built-in default. If no editable override exists, this command creates the global file from the built-in default. Restart or reload Alphacode after editing because running agent tool registries cache the prompt."
            }
            "subagent" => {
                "/subagent <prompt>\nLaunch a subagent immediately.\n\nOptional flags:\n  --type <kind>         sets the subagent type (default general)\n  --model <name>        overrides the subagent model for this run\n  --continue <id>       resumes an existing subagent session"
            }
            "observe" => {
                "/observe\nToggle transient observe mode for the side panel.\n\n/observe on\nEnable observe mode and focus the observe page.\n\n/observe off\nDisable observe mode.\n\n/observe status\nShow whether observe mode is enabled.\n\nObserve mode shows only the latest tool call or tool result added to context, and it is not persisted to disk."
            }
            "todos" | "todo" => {
                "/todos\nSwitch between the Session summary and todo details. The todo shortcut does the same.\n\n/todos on\nOpen todo details in Session.\n\n/todos off\nReturn to the Session summary.\n\n/todos status\nShow the todo shortcut."
            }
            "splitview" | "split-view" => {
                "/splitview\nToggle a transient split view that mirrors the current chat in the side panel.\n\n/splitview on\nEnable split view and focus the mirrored chat page.\n\n/splitview off\nDisable split view.\n\n/splitview status\nShow whether split view is enabled.\n\nThis gives the side panel its own scroll position for the same conversation so you can read older context while keeping the main composer active."
            }
            "btw" => {
                "/btw <question>\nAsk a side question without derailing the current session.\n\nForks (splits) the session into a new window with the full conversation cloned, and the forked session starts by answering the question. The original session keeps working uninterrupted."
            }
            "git" => {
                "/git\nShow git status --short --branch for the current session working directory.\n\n/git status\nAlias for /git."
            }
            "commit" => {
                "/commit\nAsk the agent to inspect current uncommitted changes and create interactive, logical commits.\n\nThe agent should group related files or hunks, preserve unrelated work, validate as appropriate, and report the commits created plus anything left uncommitted."
            }
            "commit-push" | "commit-and-push" => {
                "/commit-push\nSame as /commit, then push the new commits to the remote tracking branch.\n\nThe agent groups related changes into logical commits, preserves unrelated work, then runs git push (using git push -u if the branch has no upstream). It will not force-push or rewrite already-pushed history, and reports the commits created plus the push result."
            }
            "fast-release" | "cut-release" | "commit-push-release" => {
                "/fast-release\nSame as /commit-push, then publish the release as quickly as possible from the local Linux machine.\n\nThe agent picks the semver bump and first runs scripts/quick-release.sh --prepare-fast before changing Cargo.toml. This refreshes and records the warm target/selfdev Linux binary without invalidating the cache for a version change. The agent then makes one release-metadata commit containing Cargo.toml, Cargo.lock, and the changelog, pushes it, and runs scripts/quick-release.sh --fast-local. That command wraps the prepared binary with the release identity, publishes Linux and the GitHub release immediately, and lets CI replace it with the portable Linux build while adding every other platform and final signoff assets. /cut-release is a compatibility alias."
            }
            "remote-release" => {
                "/remote-release\nSame as /commit-push, then push the release tag without running any local build.\n\nThe agent picks the semver bump, updates Cargo.toml/Cargo.lock and the changelog, commits and pushes, then runs scripts/quick-release.sh --remote. GitHub Actions builds, signs, checksums, and publishes every platform; the release remains a draft until the remote gates pass."
            }
            "triage" => {
                "/triage [focus]\nTriage open GitHub issues for the current repo, then autonomously fix the safe ones.\n\nThe agent lists untriaged issues with gh, classifies each (auto-fix, needs-info, needs-human, duplicate, question), applies existing labels, fixes and verifies the clear-cut bugs, and reports back with a summary table. Every public comment is clearly signed as the Alphacode agent, and issues are never closed as wontfix/invalid without your confirmation.\n\nOptional focus text narrows the triage, for example /triage only crash reports."
            }
            "catchup" => {
                "/catchup\nOpen the Catch Up picker for finished sessions that need attention.\n\n/catchup next\nTeleport to the next session needing attention and open a Catch Up brief in the side panel.\n\n/catchup list\nAlias for opening the picker."
            }
            "back" => {
                "/back\nReturn to the previous session you came from via Catch Up.\n\nWorks after a /catchup next jump or after selecting a session from the Catch Up picker."
            }
            "subagent-model" => {
                "/subagent-model\nShow the current subagent model policy for this session.\n\n/subagent-model <name>\nPin a fixed model for future subagents in this session.\n\n/subagent-model inherit\nReset to using the current active model."
            }
            "autoreview" => {
                "/autoreview\nShow autoreview status for this session.\n\n/autoreview on\nEnable end-of-turn autoreview for this session.\n\n/autoreview off\nDisable autoreview for this session.\n\n/autoreview now\nLaunch a headed reviewer immediately in a new window."
            }
            "autojudge" => {
                "/autojudge\nShow autojudge status for this session.\n\n/autojudge on\nEnable end-of-turn autojudge for this session. The autojudge acts like a completion manager: it tells the parent agent either to continue with specific next steps or that it is fine to stop.\n\n/autojudge off\nDisable autojudge for this session.\n\n/autojudge now\nLaunch a headed autojudge immediately in a new window."
            }
            "review" => {
                "/review\nLaunch a one-shot headed review session immediately.\n\nThe reviewer will DM this session when done. If OpenAI ChatGPT OAuth is available, it prefers gpt-5.5."
            }
            "judge" => {
                "/judge\nLaunch a one-shot headed judge session immediately.\n\nThe judge will DM this session when done. If OpenAI ChatGPT OAuth is available, it prefers gpt-5.5."
            }
            "effort" => {
                "/effort\nShow current effort and the levels available for this model.\n\n/effort <level>\nSet effort (none|minimal|low|medium|high|xhigh|max|swarm|swarm-deep). Higher reasoning effort may take longer. The swarm rungs also enable additional agents (light fan-out or the deep task graph).\n\n/effort default\nRestore the provider/model default where supported. This differs from none, which explicitly requests no reasoning. Remote changes are confirmed by the server.\n\nAlso: {effort_keys} to cycle."
            }
            "fast" => {
                "/fast\nShow whether fast mode is enabled, plus the saved default.\n\n/fast on\nEnable fast mode (service_tier = priority) for the current session.\n\n/fast off\nDisable fast mode for the current session.\n\n/fast status\nShow current fast-mode status.\n\n/fast default on\nSave fast mode as the default on startup.\n\n/fast default off\nSave fast mode as the default off on startup.\n\n/fast default status\nShow the saved fast-mode default."
            }
            "memory" => "/memory [on|off|status]\nToggle memory features for this session.",
            "log" => {
                "/log mark [note]\nWrite a distinctive ALPHACODE_LOG_MARK line to ~/.alphacode/logs/alphacode-YYYY-MM-DD.log with the current session, provider, model, working directory, and optional note. Use this to mark a spot for agents to inspect later."
            }
            "goals" => {
                "/goals\nOpen the goals overview in the side panel.\n\n/goals resume\nResume the most relevant active goal for this session/project.\n\n/goals show <id>\nOpen a specific goal in the side panel."
            }
            "swarm" => "/swarm [on|off|status]\nToggle swarm features for this session.",
            "overnight" => {
                "/overnight <hours>[h|m] [mission]\nStart one overnight coordinator with a target wake/report time. The coordinator prioritizes verifiable, low-risk work, maintains structured logs, updates review notes, and generates a review HTML page.\n\n/overnight status\nShow the latest overnight run status.\n\n/overnight log\nShow recent overnight events.\n\n/overnight review\nOpen the generated review page.\n\n/overnight cancel\nRequest cancellation after the current coordinator turn reaches a safe boundary."
            }
            "dictate" | "dictation" => {
                "/dictate\nRun the configured external speech-to-text command and inject the transcript into alphacode.\n\nConfigure [dictation] in ~/.alphacode/config.toml:\n  command       shell command that prints transcript to stdout,\n                for example ~/.local/bin/my-whisper-script --grammar-target code\n  mode          insert|append|replace|send\n  key           optional hotkey (for example alt+;)\n  timeout_secs  max wait time"
            }
            "computer-voice" | "desktop-voice" => {
                "/computer-voice (alias: /desktop-voice)\nRun the configured dictation command and send its transcript as a task for AlphaCode's desktop tool. Run the command again or use your configured dictation hotkey to stop capture. This always sends the transcript to the active conversation; consequential desktop actions still follow the desktop safety rules.\n\nConfigure [dictation].command in ~/.alphacode/config.toml."
            }
            "poke" => {
                "/poke [on|off|status]\nPoke the model to resume when it has stopped with incomplete todos.\n\n\
                Auto-poke now starts enabled by default, and Ctrl+P toggles it on/off.\n\
                Set auto_poke = false under [features] in ~/.alphacode/config.toml to start with it disabled.\n\
                /poke or /poke on arms auto-poke and immediately pokes if work remains.\n\
                /poke off disarms auto-poke and clears any queued poke follow-ups.\n\
                /poke status shows whether auto-poke is currently armed.\n\
                If a turn is currently running, the poke is queued and sent right after that turn finishes.\n\
                Injects a reminder with the number of incomplete todos and prompts the model to either\n\
                finish the work, update the todo list to reflect what is done, or ask for user input if genuinely blocked."
            }
            "transfer" => {
                "/transfer\nCompact the current session into a summary-only handoff, copy the current todo list to a fresh session, and open that transferred session in a new window.\n\nIf a turn is currently running, alphacode first soft-pauses the current session at the next safe point, then performs the transfer."
            }
            "plan" => {
                "/plan [goal]\nDraft a plan without implementing anything. The model inspects the repo, then presents a structured plan (Goal, Scope, Approach, Validation, Open questions) as a dedicated plan card in the conversation.\n\nNothing is edited: it stops after presenting the plan. Once you approve, it converts the plan into a todo list and starts the work.\n\n/plan with no goal plans the task currently in focus."
            }
            "improve" => {
                "/improve [focus]\nStart an autonomous repo-improvement loop. The model inspects the project, writes a ranked todo list, implements the highest-leverage safe improvements, validates them, then keeps going until further work has diminishing returns.\n\n/improve plan [focus]\nGenerate a ranked improve todo list only, without editing files.\n\n/improve resume\nResume the last saved improve mode for this session using the current improve todos.\n\n/improve status\nShow the inferred status of the current improve run and todo batch.\n\n/improve stop\nAsk the model to stop after the next safe point, update todos, and summarize remaining work."
            }
            "refactor" => {
                "/refactor [focus]\nStart a refactor loop aimed at moving the repo toward a practical 10/10. The main agent inspects the project, writes a ranked refactor todo list, implements the best safe refactors itself, validates each batch, and asks one independent read-only subagent to review each meaningful batch before continuing.\n\n/refactor plan [focus]\nGenerate a ranked refactor todo list only, without editing files.\n\n/refactor resume\nResume the last saved refactor mode for this session using the current refactor todos.\n\n/refactor status\nShow the inferred status of the current refactor run and todo batch.\n\n/refactor stop\nAsk the model to stop after the next safe point, update todos, and summarize remaining work."
            }
            "reload" => {
                "/reload\nReload into the newest available binary if one is ready. This is fast and does not rebuild."
            }
            "restart" => {
                "/restart\nRestart alphacode with the current binary. Session is preserved.\nUseful after config changes, MCP server updates, or env var changes."
            }
            "rebuild" => {
                "/rebuild\nRun git pull --ff-only, cargo build --release, and release tests in the background. alphacode stays usable and reloads automatically when the build is ready."
            }
            "selfdev" => {
                "/selfdev\nSpawn a new self-dev alphacode session in a separate terminal.\n\n/selfdev <prompt>\nSpawn a new self-dev session and auto-deliver the prompt to it.\n\n/selfdev status\nShow current self-dev/build status."
            }
            "fork" | "split" => {
                "/fork\nFork the current session into a new terminal pane or window. Clones the full conversation history so both sessions continue from the same point. Inside tmux, alphacode automatically opens a right-side pane.\n\n/fork <prompt>\nFork the session and start the new pane/window by answering the prompt. The original session keeps working uninterrupted.\n\n/split\nAlias for /fork."
            }
            "resume" | "sessions" => {
                "/resume\nOpen the interactive session picker. Browse and search all sessions, preview conversation history, and resume the highlighted session. By default, Enter resumes in the current terminal and Ctrl+Enter opens a new terminal; keybindings.session_picker_enter can swap those actions.{resume_shortcut}\n\nPress Esc to return to your current session.\n\nFrom the shell, run `alphacode --resume` to list sessions or `alphacode --resume <id>` to reopen one directly. A turn that failed mid-stream can also be resumed in place — see the key shown in the error message."
            }
            "info" => "/info\nShow session metadata and token usage.",
            "context" => {
                "/context\nShow the full session context snapshot: prompt/context composition, compaction state, model/provider/runtime details, queued work, todos, and side-panel state."
            }
            "usage" => {
                "/usage\nFetch and display usage limits for connected providers. This command only reports real connected-provider usage windows and reset times."
            }
            "subscription" => {
                "/subscription\nShow curated alphacode subscription status for this session, including router config, runtime mode, curated models, and planned tier budget scaffolding."
            }
            "subscribe" => {
                "/subscribe\nWhy subscribe to alphacode: more tokens on curated frontier models, one browser sign-in with no API keys, failover routing, and funding open-source development. Lists plans and prices, then start with /login alphacode."
            }
            "version" => "/version\nShow alphacode version/build details.",
            "changelog" => "/changelog\nShow recent changes embedded in this build.",
            "quit" => "/quit\nExit alphacode.",
            "config" => {
                "/config\nShow active configuration.\n\n/config ui\nOpen the interactive settings overlay (arrows to move, Space/Enter to toggle, Esc to close).\n\n/config init\nCreate default config file.\n\n/config edit\nOpen config in $EDITOR."
            }
            "alignment" => {
                "/alignment\nShow the current alignment and the saved default.\n\n/alignment centered\nSave centered alignment as the default and apply it immediately.\n\n/alignment left\nSave left-aligned mode as the default and apply it immediately.\n\nPress Alt+C anytime to toggle alignment just for the current session."
            }
            "compact-notifications" => {
                "/compact-notifications\nShow whether swarm/file-activity notifications are compact.\n\n/compact-notifications on\nCollapse file-activity notifications to a single line (path · summary), dropping the intent and diff preview.\n\n/compact-notifications off\nRestore the full multi-line notification cards."
            }
            "show-alphagrep-output" => {
                "/show-alphagrep-output\nShow whether full alphagrep search output renders inline in the transcript.\n\n/show-alphagrep-output on\nRender the full alphagrep search results inline beneath each alphagrep call instead of just the one-line summary.\n\n/show-alphagrep-output off\nShow only the compact one-line alphagrep summary."
            }
            "tool-call-details" => {
                "/tool-call-details\nCheck whether tool output previews are enabled.\n\n/tool-call-details on\nShow commands, paths, and bounded output previews.\n\n/tool-call-details off\nKeep tool rows compact. Shell failures still show a short diagnostic preview."
            }
            "auth" | "login" => {
                "/auth\nShow authentication status for all providers.\n\n/login\nInteractive provider selection - pick a provider to log into.\n\n/login <provider>\nStart login flow directly for any provider shown by /login or the /login completions.\n\nUse /login alphacode for curated alphacode subscription access via your router, not OpenRouter BYOK."
            }
            "account" | "accounts" => {
                "/account\nOpen the inline account picker showing both Claude and OpenAI accounts together. It lists saved accounts plus new/replace actions for each provider.\n\n/account claude  or  /account openai\nOpen the inline picker filtered to that provider.\n\n/account <provider> settings\nShow provider-specific account/settings details.\n\n/account <provider> login\nStart or refresh credentials for a provider.\n\n/account claude add  or  /account openai add\nCreate the next numbered OAuth account directly.\n\n/account <provider> switch <label>\nSwitch the active account for multi-account providers.\n\n/account <provider> remove <label>\nRemove a saved account.\n\n/account default-provider <provider|auto>\nSet the preferred default provider for future sessions.\n\n/account default-model <model|clear>\nSet the preferred default model for future sessions.\n\nOpenAI-specific settings:\n  /account openai transport ...\n  /account openai effort ...\n  /account openai fast on|off\n\nCustom provider settings:\n  /account openai-compatible api-base ...\n  /account openai-compatible api-key-name ...\n  /account openai-compatible env-file ...\n  /account openai-compatible default-model ..."
            }
            "theme" => {
                "/theme\nList the built-in looks, moods, and themes with truecolor previews.\n\n/theme <name>\nApply a mood or theme (saved to config, applied immediately).\n\n/theme off\nRestore the Royal Gold default.\n\n/colors retunes individual roles on top of the base a theme sets."
            }
            "colors" | "color" => {
                "/colors\nList every configurable color role.\n\n/colors <role> <#rrggbb>\nSet one role's color (saved to config).\n\n/colors reset [role]\nReset one role, or all of them.\n\n/colors harmony\nScore the palette and list what to fix.\n\n/colors generate <#rrggbb>\nBuild a whole harmonious palette from one seed color.\n\n/colors export\nPrint the palette as config TOML."
            }
            "keys" | "keybindings" => {
                "/keys\nShow detected terminal and OS shortcuts and any conflicts with alphacode's own keybindings.\n\n/keys refresh\nRescan the machine instead of reusing the cached snapshot (up to a day old)."
            }
            "diff" => {
                "/diff\nCycle the diff display mode (off -> inline -> full -> pinned -> file).\n\n/diff <off|inline|full|pinned|file>\nSet a specific mode.\n\n/diff status\nShow the current mode."
            }
            "transport" => {
                "/transport\nShow the current connection transport and the available ones.\n\n/transport <auto|https|websocket>\nSet the transport."
            }
            "cancel" | "stop" => {
                "/cancel\nInterrupt the turn or operation currently in flight (also Ctrl+C).\nThe session and its context are preserved."
            }
            "session" => "/session\nAlias for /resume: open the interactive session picker.",
            "active" => {
                "/active\nManage the live sessions on this server and see which are working versus ready."
            }
            "update" => {
                "/update\nStart a background update and reload automatically when the new binary is ready.\n\n/reload\nReload into an already-downloaded binary without rebuilding."
            }
            "transcript" => {
                "/transcript\nOpen the current session transcript file in your editor.\n\n/transcript path\nPrint the transcript path instead of opening it."
            }
            "thinking-display" => {
                "/thinking-display\nShow the current thinking-display mode.\n\n/thinking-display <off|full|current>\n  off      never show thinking text\n  full     keep every thinking trace in the transcript\n  current  show live thinking, then collapse it once a tool runs or the answer commits\n\nTo change how hard the model thinks, use /effort."
            }
            "remote" => {
                "/remote\nReach this session from another machine over the network.\n\n/remote on | off\nEnable or disable the gateway.\n\n/remote pair\nShow a pairing code and QR for a new device.\n\n/remote revoke <device>\nRemove a paired device.\n\nSetup: /remote on, restart the server, then /remote pair."
            }
            "ssh" => {
                "/ssh\nList configured SSH remotes.\n\n/ssh add [name]\nAdd a remote (alphacode asks for the target).\n\n/ssh <name>\nConnect to a remote.\n\n/ssh status\nShow connection status.\n\n/ssh disconnect <name>\nDisconnect. Alphacode stores targets only, never SSH passwords."
            }
            "workspace" => {
                "/workspace\nShow workspace status.\n\n/workspace on | off\nEnable or disable workspace mode.\n\n/workspace add [right|up|down]\nSplit the current session and place it in the workspace."
            }
            "terminal-setup" => {
                "/terminal-setup\nConfigure your terminal so Shift+Enter inserts a newline (via the kitty keyboard protocol). Safe to run repeatedly."
            }
            "record" => "/record\nRecord a demo capture of the current session.",
            "telemetry" => {
                "/telemetry\nShow what anonymous telemetry alphacode sends.\n\n/telemetry <everything|no-prompts|nothing>\nSet the telemetry level."
            }
            "feedback" => "/feedback\nSend feedback about alphacode.",
            "support" => "/support\nOpen a support email draft with your diagnostics prefilled.",
            "skills" => {
                "/skills\nList loaded skills and alphacode-endorsed recommendations.\n\nActivate a skill by typing its slash command (for example /optimization)."
            }
            "add" => {
                "/add [path]\nBrowse the current directory or a supplied directory; select a skill file of any name. Files need YAML name and description plus instructions. Use quotes around paths with spaces. A directory containing plugin.json installs a local plugin. Existing installations are preserved. Standard references, scripts, assets and agents folders are copied with skills."
            }
            "productivity" | "wrapped" => {
                "/productivity\nGenerate your productivity report from session transcripts.\n\nAlias: /wrapped."
            }
            "test" => {
                "/test [claim]\nRun layered verification against a claim or the current changes and produce a proof artifact."
            }
            "initiatives" => {
                "/initiatives\nOpen the initiatives (goals) overview in the side panel.\n\n/initiatives resume\nResume the most relevant active initiative.\n\n/initiatives show <id>\nOpen a specific initiative."
            }
            "models" => {
                return Some(format!(
                    "/models is an alias for /model.\n\n{}",
                    self.command_help("model")?
                ));
            }
            "hotkeys" => "/hotkeys\nList hotkeys together with your personal usage counts.",
            "debug-visual" => {
                "/debug-visual\nToggle the visual debug overlay used to inspect TUI layout and widget placements."
            }
            "screenshot-mode" | "screenshot" => {
                "/screenshot-mode\nToggle screenshot capture mode.\n\n/screenshot\nCapture a screenshot debug state."
            }
            "save" => {
                "/save\nBookmark the current session so it appears at the top of /resume.\n\n/save <label>\nBookmark with a custom label for easy identification.\n\nSaved sessions are shown in a dedicated \"Saved\" section in the session picker."
            }
            "rename" => {
                "/rename <session name>\nSet a custom display title for the current session. This updates the window title and /resume display.\n\n/rename --clear\nClear the custom name and return to the generated session title."
            }
            "unsave" => "/unsave\nRemove the bookmark from the current session.",
            "client-reload" if self.is_remote => {
                "/client-reload\nForce client binary reload in remote mode."
            }
            "server-reload" if self.is_remote => {
                "/server-reload\nForce server binary reload in remote mode."
            }
            "continue" | "resumeall" | "resume-all" if self.is_remote => {
                "/continue\nContinue every interrupted live session that would auto-resume on a reload.\n\nThe server walks all currently-live sessions and, for each idle one that still owes the model a reply (a turn that errored or was interrupted mid-generation), injects the standard \"continue where you left off\" reminder so it picks back up. Sessions that are busy, fresh, or already complete are left untouched.\n\nAlias: /resumeall."
            }
            _ => return self.registry_help(topic.as_str()),
        };
        let help = help.replace(
            "{effort_keys}",
            &crate::alphacode_tui::tui::keybind::effort_switch_keys_label(),
        );
        let resume_shortcut = match crate::alphacode_tui::tui::keybind::load_open_resume_key().label
        {
            Some(label) => format!(" You can also press {label} to open it directly."),
            None => String::new(),
        };
        let help = help.replace("{resume_shortcut}", &resume_shortcut);
        // Mac keyboards have no "Alt" key; show the ⌥ keycap instead.
        let help = help.replace(
            "Alt+",
            &format!("{}+", crate::alphacode_tui_core::keybind::alt_label()),
        );
        Some(help)
    }

    /// Detailed help for a command that has no hand-written `/help` topic.
    ///
    /// `/help <cmd>` used to answer with "Unknown command" for any command the
    /// palette advertised but the hand-written topic table had not covered —
    /// currently most of the registry. That is the worst possible answer from a
    /// *help* command: the user asked about a command alphacode just suggested,
    /// and the reply claimed it does not exist.
    ///
    /// Two salvage paths, both derived from the single registry the palette and
    /// `/help` already share, so a newly registered command is documented the
    /// moment it is registered:
    /// 1. exact registry hit → say what the command is and how to see the rest;
    /// 2. alias rows that name their target (`Alias for /x`) → redirect to that
    ///    command's full help;
    /// 3. otherwise `None` so the caller can offer a spell-corrected guess.
    ///
    /// A registry row that carries the whole definition inline — the compact
    /// `"/cmd\nline one\nline two"` shape — is printed verbatim, because that
    /// *is* its detailed help.
    pub(super) fn registry_help(&self, topic: &str) -> Option<String> {
        let needle = format!("/{}", topic.trim().trim_start_matches('/').to_lowercase());
        let (name, help) = crate::alphacode_tui::tui::app::registered_command_entries()
            .find(|(name, _)| name.to_lowercase() == needle)?;

        // An alias row names its target; the target's own help is far more
        // useful than the one-line "Alias for ..." registry text.
        if let Some(target) = help.strip_prefix("Alias for /") {
            let target = target.trim();
            if let Some(detailed) = self.command_help(target) {
                return Some(format!("{name} is an alias for /{target}.\n\n{detailed}"));
            }
        }
        if help.contains('\n') {
            return Some(help.to_string());
        }
        Some(format!(
            "{name}\n{help}\n\nRun {name} to use it, or /help to list every command."
        ))
    }

    /// Up to three registered commands that look like a typo of `topic`.
    ///
    /// Used only to make the miss message actionable ("Did you mean /theme?")
    /// instead of a dead end. Ranking reuses the same typo-tolerant matcher the
    /// palette uses, so `/help conver` suggests `/convert`-style neighbours the
    /// user already sees while typing.
    pub(super) fn command_help_suggestions(&self, topic: &str) -> Vec<String> {
        let needle = format!("/{}", topic.trim().trim_start_matches('/').to_lowercase());
        if needle.len() < 3 {
            return Vec::new();
        }
        let mut scored: Vec<(i32, String)> =
            crate::alphacode_tui::tui::app::registered_command_entries()
                .filter_map(|(name, _)| {
                    crate::alphacode_tui::tui::fuzzy::fuzzy_score(&needle, &name.to_lowercase())
                        .or_else(|| {
                            // A trailing replacement (them3 → theme) can fall below
                            // the palette's score floor. Help should still offer a
                            // command with just one substituted character.
                            let candidate = name.to_lowercase();
                            (needle.chars().count() == candidate.chars().count()
                                && needle.chars().nth(1) == candidate.chars().nth(1)
                                && needle
                                    .chars()
                                    .zip(candidate.chars())
                                    .filter(|(left, right)| left != right)
                                    .count()
                                    == 1)
                                .then_some(0)
                        })
                        .map(|score| (score, name.to_string()))
                })
                .collect();
        // Highest score first; ties broken alphabetically for a stable list.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.dedup_by(|a, b| a.1 == b.1);
        scored.into_iter().take(3).map(|(_, name)| name).collect()
    }
}
