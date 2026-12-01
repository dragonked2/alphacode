# Security Policy

Alphacode is an AI coding agent that runs arbitrary code, including shell
commands proposed by a language model. While the agent has built-in safety
gates for destructive commands (see `bash_destructive_gate.rs`), it is still a
powerful tool. Please use it responsibly and report vulnerabilities
responsibly.

## Supported versions

Only the latest release receives security fixes. Please upgrade before filing
a report.

## Reporting a vulnerability

**Please do not file a public GitHub issue for security bugs.**

Email: **tlbbeg313@gmail.com** with the subject prefix `[SECURITY]`.

Include:

1. A clear description of the vulnerability and its impact.
2. Reproduction steps (a transcript, a PoC repo, or a payload).
3. Your `alphacode --version` and platform info.
4. Whether you intend public disclosure and on what timeline.

You should receive an acknowledgement within 72 hours. We aim to ship a fix
within 14 days for high-severity issues.

## Out-of-scope reports

We are interested in real vulnerabilities. Please do **not** report:

- The AI model itself producing bad code (use your provider's safety channels).
- Hypothetical jailbreaks against the underlying model.
- "The agent could be tricked into running X" without a concrete repro.

## Built-in safety features

Alphacode ships with several layers designed to limit blast radius:

- **Destructive-command gate** (`bash_destructive_gate.rs`, deciding in
  `alphacode_command_risk::gate`): refuses catastrophic targets (`/`,
  `$HOME`, credential stores, device nodes) permanently — no justification
  and no setting unlocks them. A destructive command that names a concrete
  target outside the working directory (including a glob or
  runtime-computed target, or a write into an outside path) is held on its
  first attempt and runs only when the same command is re-issued with a
  substantive justification (at least 25 characters, naming the user
  request it serves; a bare "yes"/"ok" does not count), or when a
  headless/unattended run has explicitly opted in in advance with
  `ALPHACODE_ALLOW_DESTRUCTIVE_CONFIRM=1`. Destructive commands inside the
  working directory, and commands whose risk verdict names no concrete
  target (for example a destructive verb merely mentioned in an argument),
  run without a prompt.
- **Risk assessment** (`alphacode_command_risk`): tokenizes shell commands to
  classify risk before they execute.
- **Permission prompts**: interactive tool approvals follow the configured permission policy.
- **Project MCP isolation**: repository-provided MCP definitions are discoverable
  but cannot start processes, including during startup, reload, on-demand
  connections, pooled connections, or headless runs. To enable a server, review
  its command, arguments and environment, install it yourself in the user-level
  `~/.alphacode/mcp.json`, and remove the project entry of the same name.
  User-level MCP servers execute with your account and inherited environment;
  install only servers you trust. No repository setting can grant this trust.
- **Network URL safety**: outbound HTTP fetches are classified against SSRF
  and credential-leak heuristics.
- **Session crash recovery**: a panic or signal labels the session as
  `Crashed` and prints a resume command so the user never loses work.

If you find a way to bypass any of these, please report it.