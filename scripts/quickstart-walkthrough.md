# Quickstart walkthrough checklist (v1.1.36 P-3)

Goal: a new user goes from the release page to a first successful prompt
in ≤5 minutes, unaided, on each platform. Automated content checks live
in `scripts/quickstart_walkthrough.sh`; the timed end-to-end pass is
this checklist.

## All platforms

1. Fresh profile (new OS user, or an empty `HOME` / `%USERPROFILE%`
   sandbox). Start a timer.
2. Install from the release page using the platform command below.
3. Run `alphacode quickstart`. Confirm it names the platform, points at
   `alphacode doctor`, prints the guided example task, the three
   beginner commands (`/model`, `/help`, `alphacode update`), and the
   GUI / MCP / resume pointers.
4. Run `alphacode`. If login is requested, complete it — no other setup
   step may be required first.
5. Send the guided example task exactly as printed. A reply = success.
6. Stop the timer. Record the elapsed time and any step where the user
   had to guess, search, or leave the terminal.

Pass bar: ≤5 minutes, zero guessed steps.

## Platform install commands

- Windows: `irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1 | iex`
- macOS / Linux: `curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash`

## Results

| Platform | Date | Elapsed | Guessed steps | Verdict |
|----------|------|---------|---------------|---------|
| Windows  |      |         |               |         |
| Ubuntu   |      |         |               |         |
| macOS    |      |         |               |         |

The timed rows are filled in by whoever runs the walkthrough on real
hardware; the content assertions in the shell script run anywhere.
