<a id="readme-top"></a>

<div align="center">

<a href="https://alphacli.github.io/">
  <img src="logo.png" alt="AlphaCode logo: free open-source AI coding agent for the terminal, powered by AlphaCloud" width="840">
</a>

<br>

# AlphaCode: Free Open-Source AI Coding Agent for Your Terminal

### Free out of the box with **AlphaCloud**. No API key. No credit card. No sign-up.

**A free Claude Code alternative built in Rust.** AlphaCode reads your codebase, edits files, runs commands and tests, drives a real Firefox session, controls desktop apps, and verifies its own work. Start instantly on **AlphaCloud**, our built-in free model, then switch to any of **54+ providers** (Claude, GPT, Gemini, DeepSeek, Copilot, OpenRouter) or a **local model** (Ollama, LM Studio) whenever you like.

<br>

[![GitHub stars](https://img.shields.io/github/stars/dragonked2/alphacode?style=for-the-badge&label=Stars&labelColor=1a1a2e&color=FFD34D&logo=github&logoColor=white)](https://github.com/dragonked2/alphacode/stargazers)
[![Latest release](https://img.shields.io/github/v/release/dragonked2/alphacode?style=for-the-badge&label=Release&labelColor=1a1a2e&color=D7A93F)](https://github.com/dragonked2/alphacode/releases)
[![MIT license](https://img.shields.io/github/license/dragonked2/alphacode?style=for-the-badge&label=License&labelColor=1a1a2e&color=F5A623)](LICENSE)

[![AlphaCloud free tier](https://img.shields.io/badge/AlphaCloud-free_built--in_model-FFD34D?style=flat-square&labelColor=1a1a2e)](#alphacloud-free-built-in-ai-no-api-key)
[![Built with Rust](https://img.shields.io/badge/Rust-native_binary-DEA584?style=flat-square&logo=rust&logoColor=white&labelColor=1a1a2e)](#installation-options)
[![40+ agent tools](https://img.shields.io/badge/Agent_tools-40%2B-D7A93F?style=flat-square&labelColor=1a1a2e)](#built-in-tools-skills-and-mcp)
[![54+ providers](https://img.shields.io/badge/Providers-54%2B-2CBB5D?style=flat-square&labelColor=1a1a2e)](#models-and-providers)
[![Windows, macOS, Linux](https://img.shields.io/badge/Platforms-Windows_%7C_macOS_%7C_Linux-4A90D9?style=flat-square&labelColor=1a1a2e)](#install-in-30-seconds)
[![Last commit](https://img.shields.io/github/last-commit/dragonked2/alphacode?style=flat-square&label=Last_commit&labelColor=1a1a2e&color=8E7CC3)](https://github.com/dragonked2/alphacode/commits/main)
[![SignPath Foundation](https://img.shields.io/badge/Code_signing-SignPath_Foundation-6E4AFF?style=flat-square&labelColor=1a1a2e)](https://signpath.org/)
[![Repository insights on Trendshift](https://img.shields.io/badge/Trendshift-Repository_insights-6366F1?style=flat-square&labelColor=1a1a2e)](https://trendshift.io/repositories/219032)

<br>

<table align="center">
  <tr>
    <td align="center" width="180"><h3>$0</h3><sub>to start with<br><a href="#alphacloud-free-built-in-ai-no-api-key">AlphaCloud</a></sub></td>
    <td align="center" width="180"><h3>~28 MB</h3><sub>RAM for one session<br>(<a href="#benchmarks">see benchmarks</a>)</sub></td>
    <td align="center" width="180"><h3>40+</h3><sub>built-in agent tools<br>files, shell, web, UI</sub></td>
    <td align="center" width="180"><h3>54+</h3><sub>providers, or a<br>local model</sub></td>
  </tr>
</table>

<br>

[**⚡ Install**](#install-in-30-seconds) &nbsp;·&nbsp;
[**☁️ AlphaCloud**](#alphacloud-free-built-in-ai-no-api-key) &nbsp;·&nbsp;
[**🚀 Quick start**](#quick-start) &nbsp;·&nbsp;
[🎬 Demo](#demo) &nbsp;·&nbsp;
[🧠 How it works](#how-alphacode-works) &nbsp;·&nbsp;
[✨ Features](#features) &nbsp;·&nbsp;
[🔌 Models](#models-and-providers)

[📚 Docs](docs) &nbsp;·&nbsp;
[🌐 Website](https://alphacli.github.io/) &nbsp;·&nbsp;
[🦊 Firefox Agent](https://addons.mozilla.org/en-US/firefox/addon/alphacode-browser-agent/) &nbsp;·&nbsp;
[💬 Discussions](https://github.com/dragonked2/alphacode/discussions) &nbsp;·&nbsp;
[🐞 Report a bug](https://github.com/dragonked2/alphacode/issues)

</div>

<br>

## Install in 30 seconds

**macOS / Linux**

```bash
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1 | iex
```

**Then, in any project folder:**

```bash
alphacode          # starts on AlphaCloud: free, no API key required
```

Optional:

```bash
alphacode doctor   # check your setup
alphacode --gui    # open the desktop/web workbench
```

`alphacode --gui` (or `alphacode gui`) opens the workbench: a native desktop window on Windows and macOS, or your default browser on Ubuntu and other Linux desktops. Use `alphacode gui --web` to force browser mode on any platform. Release binaries ship with the GUI pre-built and need no Node.js. See [the desktop guide](docs/gui.md) for Linux requirements and shutdown behavior.

> [!TIP]
> Want to read the script first, pin a version, or build from source? See [Installation options](#installation-options).

## AlphaCloud: free built-in AI, no API key

**AlphaCloud is the free model tier built into AlphaCode.** Install, type `alphacode`, and you are working with an AI coding agent in under a minute. There is nothing to buy, no account to create, and no key to paste.

| | |
|---|---|
| 💸 **Free** | Start coding with AI at zero cost. |
| 🔑 **No API key** | Skip the "create an account, add billing, copy a key" ritual. |
| 🛠️ **Tool-capable** | AlphaCloud works with the full agent loop: files, shell, tests, web, browser. |
| 🔄 **Never locked in** | Switch to Claude, GPT, Gemini, DeepSeek, or a local model any time with `/model`. |
| ⚡ **Instant start** | Zero configuration. Install, run, and give it a task. |

**Who AlphaCloud is for:** students, hobbyists, people evaluating AI coding agents, open-source maintainers, teams trying AlphaCode before choosing a provider, and anyone who wants a free alternative to paid terminal agents.

```bash
alphacode                         # AlphaCloud by default
alphacode run "explain this repo" # one-shot task on AlphaCloud
/model                            # switch providers inside the UI
```

> [!NOTE]
> AlphaCloud is a free tier backed by third-party model infrastructure, so availability, speed, and usage limits can change. For heavy workloads, [connect your own provider](#models-and-providers) or [run a local model](#local-models-ollama-lm-studio-and-other-servers).

## Demo

From install to a first completed task. Click the image to open it at full size, or [watch the MP4](alphacode-demo.mp4).

[![AlphaCode demo: terminal AI coding agent going from install to a first completed task](alphacode-demo.svg)](alphacode-demo.svg "Open the AlphaCode demo at full size")

## Why developers choose AlphaCode

<table>
  <tr>
    <td width="33%" valign="top"><h3>☁️ Free with AlphaCloud</h3>Install and start working with no API key, no billing, and no sign-up. Switch to your own provider or a local model anytime.</td>
    <td width="33%" valign="top"><h3>🔌 Use any model</h3>Claude, GPT, Gemini, Copilot, DeepSeek, Ollama, LM Studio, and any OpenAI-compatible endpoint. 54+ providers.</td>
    <td width="33%" valign="top"><h3>🦊 Beyond the editor</h3>Drives a real Firefox session and native desktop apps, not only files and shells.</td>
  </tr>
  <tr>
    <td valign="top"><h3>🪶 Lightweight</h3>A native Rust binary. About 28 MB of RAM for one session in our <a href="#benchmarks">benchmarks</a>.</td>
    <td valign="top"><h3>💾 Resumable</h3>Sessions survive terminal restarts, crashes, and dropped SSH connections.</td>
    <td valign="top"><h3>🐝 Multi-agent</h3>Swarm mode splits big goals across parallel agents.</td>
  </tr>
  <tr>
    <td valign="top"><h3>✅ Verifies its work</h3>Runs tests, reviews its own diff, and reports evidence.</td>
    <td valign="top"><h3>🧩 Extensible</h3>Skills, MCP servers, and hooks add your own workflows.</td>
    <td valign="top"><h3>📖 Open source</h3>MIT licensed. No lock-in.</td>
  </tr>
</table>

## Find what you need

| I want to...                              | Go to                                                                                   |
|-------------------------------------------|-----------------------------------------------------------------------------------------|
| Use AI coding for free, no API key        | [AlphaCloud](#alphacloud-free-built-in-ai-no-api-key)                                   |
| Try AlphaCode in under two minutes        | [Quick start](#quick-start)                                                             |
| Understand how a request is handled       | [How AlphaCode works](#how-alphacode-works)                                             |
| Copy a prompt that works                  | [Prompt cookbook](#prompt-cookbook)                                                     |
| See what it can do                        | [Features](#features)                                                                   |
| Compare it with other terminal agents     | [AlphaCode vs other terminal coding agents](#alphacode-vs-other-terminal-coding-agents) |
| Use Claude, GPT, Gemini, or a local model | [Models and providers](#models-and-providers)                                           |
| Automate a website in Firefox             | [Firefox browser automation](#firefox-browser-automation)                               |
| Control a desktop application             | [Desktop automation](#desktop-automation)                                               |
| Run several agents in parallel            | [Swarm mode](#swarm-mode)                                                               |
| Look up a command or shortcut             | [Commands and shortcuts](#commands-and-shortcuts)                                       |
| Fix an install or setup problem           | [Troubleshooting](#troubleshooting)                                                     |
| Remove AlphaCode cleanly                  | [Uninstall](#uninstall)                                                                 |
| Ask a question or get help                | [Get help](#get-help)                                                                   |
| Help improve the project                  | [Contributing](#contributing)                                                           |

<details>
<summary><b>Full table of contents</b></summary>

<br>

- [Install in 30 seconds](#install-in-30-seconds)
- [AlphaCloud: free built-in AI, no API key](#alphacloud-free-built-in-ai-no-api-key)
- [Demo](#demo)
- [Why developers choose AlphaCode](#why-developers-choose-alphacode)
- [What is AlphaCode?](#what-is-alphacode)
- [How AlphaCode works](#how-alphacode-works)
- [Quick start](#quick-start)
- [Prompt cookbook](#prompt-cookbook)
- [Tips for great results](#tips-for-great-results)
- [Features](#features)
- [AlphaCode vs other terminal coding agents](#alphacode-vs-other-terminal-coding-agents)
- [Firefox browser automation](#firefox-browser-automation)
- [Desktop automation](#desktop-automation)
- [Large files and parallel commands](#large-files-and-parallel-commands)
- [Swarm mode](#swarm-mode)
- [Sessions and memory](#sessions-and-memory)
- [Models and providers](#models-and-providers)
- [Built-in tools, skills, and MCP](#built-in-tools-skills-and-mcp)
- [Security testing and bug bounty workflows](#security-testing-and-bug-bounty-workflows)
- [Safety and reliability](#safety-and-reliability)
- [Benchmarks](#benchmarks)
- [Installation options](#installation-options)
- [Configuration](#configuration)
- [Commands and shortcuts](#commands-and-shortcuts)
- [Troubleshooting](#troubleshooting)
- [Uninstall](#uninstall)
- [FAQ](#faq)
- [Use cases](#use-cases)
- [Documentation and project links](#documentation-and-project-links)
- [Get help](#get-help)
- [Security reporting](#security-reporting)
- [Contributing](#contributing)
- [Sponsors and partners](#sponsors-and-partners)
- [Support AlphaCode](#support-alphacode)

</details>

---

## What is AlphaCode?

**AlphaCode is a free, open-source AI coding agent written in Rust that runs in your terminal.** Instead of only suggesting code in a chat window, it works directly in your development environment. It can inspect a repository, plan a task, edit files, run commands and tests, search the web, operate a real Firefox session, interact with native desktop applications, and report what it verified.

<p align="center">
  <img src="assets/alphacode-brain.svg" alt="Animated diagram of the AlphaCode Brain, the agent core that plans, acts, and verifies." width="900">
</p>

It is an open-source alternative to terminal coding agents such as **Claude Code, Codex CLI, Aider, OpenCode, Gemini CLI, and GitHub Copilot CLI**, with a free built-in model (**AlphaCloud**), a small memory footprint, real-browser and desktop automation, and the freedom to choose your model.

```mermaid
flowchart LR
    A["Describe a goal"] --> B["Understand the project"]
    B --> C["Plan the work"]
    C --> D["Act: code, web, browser, desktop"]
    D --> E["Verify with tests and evidence"]
    E --> F["Report what changed"]
```

The loop is **understand, plan, execute, observe, verify**. It ends with a report of what changed, what was checked, and what remains.

<details>
<summary><b>New to AI coding agents? Read this first</b></summary>

<br>

An **AI coding agent** is different from an autocomplete tool or a chatbot. You describe a goal in plain English, and the agent does the work itself: it reads your files, makes edits, runs your tests, looks at the results, and tries again if something fails. You stay in control through permission prompts and by reviewing the final diff.

AlphaCode runs in a terminal, so it works alongside any editor (VS Code, JetBrains, Neovim, Zed, Emacs, and more). Open a terminal in your project folder, run `alphacode`, and talk to it. With [AlphaCloud](#alphacloud-free-built-in-ai-no-api-key) you do not need an API key to try it.

</details>

## How AlphaCode works

**How a request flows through the brain.** Every request, from "explain this repo" to "fix this bug and prove it", follows the same loop. The model decides what to do next, a tool does it, and the result feeds back in until the work is verified.

<p align="center">
  <img src="assets/brain-flow.svg" alt="Animated diagram of the AlphaCode agent loop. A goal moves through nine steps: goal, context, plan, reason, safety check, act, observe, verify, and report. If verification fails, the loop returns to the reason step. The Rust agent core at the center draws on a system prompt, project analyzer, code search, and sessions with memory, and acts through a model router, tools, swarm agents, and a safety harness." width="900">
</p>

<details>
<summary><b>Prefer a static diagram? Open the Mermaid version</b></summary>

<br>

```mermaid
flowchart TD
    YOU(["1. You describe a goal"]) --> CTX["2. Gather context<br/>project files, saved session, memory"]
    CTX --> PLAN["3. Plan<br/>break the goal into small steps"]
    PLAN --> MODEL["4. Model reasons<br/>AlphaCloud, your provider, or a local model"]
    MODEL --> TOOLS

    subgraph TOOLS["Choose the right tool"]
        T1["Files and search<br/>read, edit, patch, alphagrep"]
        T2["Terminal<br/>bash, batch, bg"]
        T3["Web<br/>websearch, webfetch, httpflow"]
        T4["Firefox and desktop<br/>browser, desktop"]
        T5["Swarm agents<br/>parallel sub-tasks"]
        T6["Skills and MCP<br/>reusable workflows, external tools"]
    end

    TOOLS --> SAFE{"5. Risky action?"}
    SAFE -->|"yes"| ASK["You approve or deny"]
    SAFE -->|"no"| RUN["6. Run the tool"]
    ASK -->|"approved"| RUN
    ASK -->|"denied"| MODEL
    RUN --> OBS["7. Observe the result<br/>output, errors, page state"]
    OBS --> CHECK{"8. Verified?<br/>tests pass, diff is scoped"}
    CHECK -->|"not yet"| MODEL
    CHECK -->|"yes"| REPORT(["9. Report<br/>what changed, what was checked, what remains"])
    RUN -.-> SAVE[("Session saved to disk<br/>resume any time")]

    classDef goal fill:#FFD34D,stroke:#B8860B,color:#1a1a2e
    class YOU,REPORT goal
```

</details>

The same flow in words:

| Step | What happens |
|-----:|--------------|
| 1 | **Goal.** You describe what you want in plain English. |
| 2 | **Gather context.** AlphaCode looks at your project, the saved session, and project memory. |
| 3 | **Plan.** It breaks your goal into small, checkable steps. |
| 4 | **Reason.** The model you chose (AlphaCloud, your provider, or a local model) decides the next action, including which tool to use: files and search, terminal, web, Firefox and desktop, swarm agents, or skills and MCP. |
| 5 | **Safety check.** Risky actions pause and ask you first. If you deny one, the model re-plans. |
| 6 | **Act.** The tool runs. |
| 7 | **Observe.** AlphaCode reads the output, errors, or page state. |
| 8 | **Verify.** It checks the result, for example by running tests and reviewing its own diff. If the work is not done, it loops back to step 4. |
| 9 | **Report.** You get a summary of what changed, what was checked, and what remains. |

Throughout the loop, the session is saved to disk, so you can [resume it](#sessions-and-memory) after a restart, crash, or dropped SSH connection.

<details>
<summary><b>Illustrative walkthrough: "Fix the failing test"</b></summary>

<br>

This is a simplified illustration of how the loop plays out, not literal program output.

1. **You:** `Fix the failing test in the export module and make sure the suite passes.`
2. **Gather and plan:** AlphaCode searches the code (`alphagrep`), reads the relevant files (`read`), and plans: reproduce, locate, fix, re-verify.
3. **Run:** it runs the test suite (`bash`) and sees the failure.
4. **Reason and act:** it finds the cause, then makes a minimal change (`edit`).
5. **Safety check:** if a step is risky, such as touching something outside the project, it asks you first.
6. **Verify:** it re-runs the tests. If they still fail, it loops back and tries again.
7. **Report:** it summarizes the root cause, the change, the test results, and anything left to do. You review the result with `/diff`.

</details>

<p align="right"><a href="#readme-top">↑ Back to top</a></p>

## Quick start

Four steps from zero to your first task. No API key needed.

### 1. Install

Use the one-line installer from [Install in 30 seconds](#install-in-30-seconds).

> [!IMPORTANT]
> On Windows, run AlphaCode from **Windows Terminal or PowerShell**. Do not double-click `alphacode.exe`; the temporary console closes as soon as the process exits.

### 2. Check your setup and launch

```bash
cd your-project
alphacode doctor
alphacode
```

`alphacode doctor` checks your environment and reports common setup issues. AlphaCode starts on [AlphaCloud](#alphacloud-free-built-in-ai-no-api-key), so no key is required. When you want a different model, connect one of 54+ providers or run a local model. Third-party providers may require their own credentials and may incur charges.

The first launch includes a short onboarding flow for preferences such as telemetry, model defaults, and key bindings. Press <kbd>Esc</kbd> to skip any step.

### 3. Give it a task

Type a request in the terminal UI:

```text
Explain this project and identify its main entry points.
```

Or ask it to find and repair a bug:

```text
Find the highest-impact bug, fix it with the smallest reasonable change, and run the relevant tests.
```

To run a task without opening the interactive UI:

```bash
alphacode run "fix the failing test"
```

For scripts and CI, keep multiline prompts in a UTF-8 file or pipe them through standard input. Both forms support the same JSON output modes as an inline prompt.

```bash
alphacode run --json --prompt-file review.md
cat review.md | alphacode run --ndjson --stdin
```

### 4. Optional: connect Firefox

Install the [AlphaCode Browser Agent extension](https://addons.mozilla.org/en-US/firefox/addon/alphacode-browser-agent/), then run:

```bash
alphacode browser setup
alphacode browser status
```

The status command reports whether the browser bridge is available and responding.

### Cheat sheet

The seven things you will use most:

| Do this                       | With this                |
|-------------------------------|--------------------------|
| Start the interactive UI      | `alphacode`              |
| Run one task and exit         | `alphacode run "<task>"` |
| Pick or switch a model        | `/model`                 |
| Review what the agent changed | `/diff`                  |
| Shrink a long conversation    | `/compact`               |
| Continue where you left off   | `alphacode --resume`     |
| Fix setup problems            | `alphacode doctor`       |

<p align="right"><a href="#readme-top">↑ Back to top</a></p>

## Prompt cookbook

Copy, paste, and adjust. Plain English works; specific goals work better.

| Goal                       | Example prompt                                                                                                                |
|----------------------------|-------------------------------------------------------------------------------------------------------------------------------|
| **Learn a codebase**       | `Explain how this project is structured and where a request flows from entry point to database.`                              |
| **Fix a bug**              | `Find why the app crashes when users upload a PDF. Fix the root cause, add a regression test, and run the tests.`             |
| **Add a feature**          | `Add a --json flag to the export command. Follow existing conventions, add tests, and update the README.`                     |
| **Refactor safely**        | `Split utils.rs into focused modules without changing behavior. Run the full test suite after each step.`                     |
| **Review a change**        | `Review my uncommitted changes for bugs, missing tests, and edge cases. Be specific.`                                         |
| **Test a web app**         | `Open the app in Firefox, test the signup form with invalid input, and report anything that looks broken.`                    |
| **Automate a desktop app** | `Open Calculator, calculate 123 × 456, and read the result.`                                                                  |
| **Big parallel job**       | `/swarm "Analyze this application from architecture, security, testing, and performance perspectives."`                       |
| **Security review**        | `Trace untrusted input to sensitive operations and report which issues are reproducible in this authorized test environment.` |

## Tips for great results

1. **State the goal and how to check it.** "Fix the failing login test and make sure `cargo test` passes" beats "fix login".
2. **Name your constraints.** For example: "do not change the public API" or "keep this dependency-free".
3. **Start from a clean git state.** Commit or stash first, so every change the agent makes is easy to review and easy to undo.
4. **Review before you ship.** Run `/diff` and read the changes, especially before merging or deploying.
5. **Keep tasks focused.** One clear task at a time works better than a long list. For work that splits cleanly, try [Swarm mode](#swarm-mode).
6. **Long session getting sluggish?** Run `/compact`, or start a fresh session and [resume](#sessions-and-memory) later.

## Features

| Capability                 | What it does                                                                              |
|----------------------------|-------------------------------------------------------------------------------------------|
| ☁️ **AlphaCloud free AI**  | Built-in free model. Start with no API key, no billing, and no sign-up                    |
| 🤖 **AI coding agent**     | Understands natural-language tasks, plans multi-step work, edits code, and checks results |
| 📝 **Code and file tools** | Reads and writes files, applies targeted edits and patches, and searches code             |
| ⌨️ **Terminal execution**  | Runs commands, batches operations, and supports background jobs with safety controls      |
| 🌍 **Web tools**           | Searches, fetches, and analyzes web content and HTTP flows                                |
| 🦊 **Firefox automation**  | Works with pages, DOM, forms, tabs, frames, screenshots, downloads, and existing sessions |
| 🖥️ **Desktop automation**  | Uses platform accessibility APIs to interact with native applications                     |
| 🐝 **Swarm mode**          | Coordinates multiple agents on work that can be split into independent tasks              |
| 💾 **Persistent sessions** | Resumes work across terminal restarts                                                     |
| 🧠 **Project memory**      | Keeps continuity during longer workflows                                                  |
| 🧩 **Skills and MCP**      | Adds reusable workflows and connections to external tools and services                    |
| 🔌 **Model choice**        | Supports 54+ hosted providers, local models, and OpenAI-compatible endpoints              |
| 🪟 **Cross-platform**      | Runs on Windows, macOS, and Linux                                                         |

**Coding and repository work:** explore an unfamiliar codebase, trace a bug, refactor a module, add a feature, run a build, create regression tests, review a diff, or investigate a failure.

**Web workflows and QA:** combine web tools with a real browser to inspect dynamic pages, fill forms, validate user flows, and capture screenshots. Browser automation is especially useful when a page depends on JavaScript or an existing authenticated session.

## AlphaCode vs other terminal coding agents

AlphaCode belongs to the same family as Claude Code, Codex CLI, Aider, OpenCode, Gemini CLI, and GitHub Copilot CLI. These tools differ in licensing, supported models, pricing, and features, and they change quickly, so check each project's own documentation for current details.

| | **AlphaCode** | Typical vendor-tied terminal agent |
|---|---|---|
| **Cost to start** | Free with [AlphaCloud](#alphacloud-free-built-in-ai-no-api-key), no API key | Usually needs a paid plan or an API key |
| **License** | MIT, fully open source | Varies |
| **Model choice** | 54+ providers, local models, any OpenAI-compatible endpoint | Often one vendor's models |
| **Local / private models** | Ollama and LM Studio supported | Varies |
| **Real browser control** | Firefox session via native messaging | Varies |
| **Desktop app control** | Windows UI Automation, macOS Accessibility, Linux AT-SPI2 | Varies |
| **Multi-agent swarms** | Built in (`/swarm`) | Varies |
| **Memory footprint** | ~28 MB for one session ([benchmarks](#benchmarks)) | See [benchmarks](#benchmarks) |

<table>
  <tr>
    <th align="left" width="60%">✅ AlphaCode is a good fit when you want</th>
    <th align="left" width="40%">↔️ Consider another tool when you need</th>
  </tr>
  <tr>
    <td valign="top">
      <ul>
        <li>to <b>start free</b> with <b>AlphaCloud</b> and no API key</li>
        <li>an <b>MIT-licensed</b> agent with no vendor lock-in</li>
        <li>to connect <b>54+ providers</b> or run a <b>local model</b></li>
        <li>to keep model traffic on your machine with <b>Ollama or LM Studio</b></li>
        <li>a <b>real browser</b> (Firefox) and <b>native desktop apps</b> in the same agent that edits your code</li>
        <li><b>low memory use</b>, especially with many concurrent sessions</li>
        <li><b>multi-agent swarms</b> for work that splits into parallel tasks</li>
      </ul>
    </td>
    <td valign="top">
      <ul>
        <li>a <b>graphical IDE</b> rather than a terminal</li>
        <li>a workflow tied deeply to <b>one vendor's models and ecosystem</b></li>
      </ul>
    </td>
  </tr>
</table>

> [!NOTE]
> Using more than one agent is common. AlphaCode works on plain files and shell commands, so it can sit alongside whatever else you use.

## Firefox browser automation

The [AlphaCode Browser Agent](https://addons.mozilla.org/en-US/firefox/addon/alphacode-browser-agent/) is a Firefox extension that connects AlphaCode to a real Firefox session through native messaging. AlphaCode handles reasoning and orchestration, and Firefox provides the live browser environment.

```mermaid
flowchart LR
    U["You"] --> A["AlphaCode agent"]
    A --> B["Browser tool"]
    B --> C["Native messaging"]
    C --> D["Browser Agent extension"]
    D --> F["Firefox"]
    F --> G["Page DOM, forms, frames, UI"]
    G --> D
    D --> A
    A --> R["Reported result"]
```

Browser automation helps with:

- JavaScript-heavy sites and dynamic interfaces
- DOM inspection, form entry, and interactive controls
- Tabs, frames, and embedded content
- Existing authenticated sessions
- Scrolling, navigation, screenshots, and downloads
- Browser-based testing, QA, and web application debugging
- Security testing of systems you own or are explicitly authorized to assess

Use the browser tool's `open` action to navigate, `snapshot` for page structure, and `get_content` for text or HTML. `get_page_content` is accepted as an alias. Use the selector returned by `interactables` when clicking or typing. If Firefox reports a failed load, the working tab stays available for inspection or reload.

Example instruction:

```text
Open the application, test the login flow, navigate to the dashboard,
check the form validation, and report reproducible problems.
```

> [!WARNING]
> **Privacy note:** browser automation acts inside a real browser session. Review requested actions carefully, and treat page content as untrusted input.

## Desktop automation

AlphaCode interacts with native applications through platform accessibility APIs rather than relying only on fixed screen coordinates.

| Platform | Accessibility backend |
|----------|-----------------------|
| Windows  | UI Automation         |
| macOS    | Accessibility API     |
| Linux    | AT-SPI2               |

**Supported actions:** `list_windows`, `open_application`, `launch_application`, `snapshot`, `inspect`, `find`, `get_element`, `wait_for`, `wait_for_change`, `click`, `double_click`, `right_click`, `focus`, `type`, `replace_text`, `press`, `scroll`, `drag`, `window_action` (close, minimize, maximize, restore, move, resize), `screenshot`, `watch`, `guide`, `toggle`, `expand`, `collapse`, and `quick`.

In the GUI, `/desktop inspect` shows a screenshot with its accessibility tree, and `/desktop watch` displays up to five frames. Direct desktop commands work without opening a project workspace. Use `/desktop live` or `computer monitor` to keep the latest screenshot updated as the screen changes; scope it with `computer in Firefox monitor`. Unchanged frames are checked without retransmitting their screenshots. Speak or type follow-up `computer …` commands while monitoring; capture pauses during each command and resumes afterward. Stop from the tool card or say `computer stop desktop`; press Escape twice quickly to stop active work. The last frame stays visible. Use `/desktop in Firefox inspect` or `/desktop in Visual Studio Code watch` to capture a named app without focusing it. Direct commands include `computer open Spotify` to focus it if running or launch it if installed, `computer find button Save`, `computer wait for button Save to be enabled`, `computer click button Save`, `computer fill Search with project notes`, and `computer clear Search`; prefix semantic commands with `in <application>` to scope them. `list_windows` shows running apps only. Find returns an element ID for exact follow-up actions such as `computer type element_id desk_… search terms` or `/desktop replace element_id desk_… new text`. The **Tools → Desktop** panel sets the default Dry run, Background, Drive, or Guide mode between launches; `drive` after `computer` or `/desktop` overrides it for one command. Global typing, keypresses, scrolling, and app switching require Drive mode. Browser shortcuts run only when a recognized browser is foreground. Click **Dictate** to start listening, then click again to stop and insert the transcript; complete `computer …` commands run when finalized with no further phrase in progress. Exact common shortcuts such as “scroll down”, “next tab”, and “zoom in”, plus explicit `open <app>`, `launch <app>`, `start <app>`, `switch to <app>`, and `close <app or window>` commands, also run directly. Browser recognition can show interim words; Windows System.Speech shows finalized phrases while listening, and both keep ordinary dictation in the draft. Say `stop` or `cancel` in a fresh draft during a running turn to stop it.

Example:

```text
Open Calculator, calculate 123 × 456, and read the result.
```

The expected result is `56088`. Actual desktop interaction depends on a working accessibility backend and on the target application being available. If it does not work, see [Troubleshooting](#troubleshooting).

## Large files and parallel commands

Ask AlphaCode to group independent work in one turn. For example:

> Read the project manifest and README together. Run independent read-only checks in a compact batch, then summarize failures. Wait for those results before editing.

- A single `read` can take up to 20 paths. Text-only groups overlap up to four reads. Media groups run in order to limit memory use. Text shares a 28 KB page budget before any tighter context limit. Follow the returned continuation for each file. `offset` starts at zero and `start_line` starts at one.
- For minified JSON or a long log line, use a direct UTF-8 byte range such as `{"file_path":"example.json","byte_offset":0,"byte_limit":4096}`. Use the returned next byte offset to continue. A page can end early to keep a character intact. Byte ranges accept one text file and omit line fields. Line pages also expose `next_line_byte` when more lines remain. For unchanged files, pass that value as `byte_offset` to skip directly to the next raw page.
- A `batch` accepts up to 20 tool calls. Adjacent read-only operations can overlap. Writes, unclassified commands and external effects run in sequence. Set `compact` to `true` for short previews of each result. The middle of long results may be omitted. Request full details for the specific calls that need them.
- The default read-only concurrency cap is 16 per group. Set `ALPHACODE_PARALLEL_READ_ONLY_CAP` to a value from 1 to 64 to tune it. Batching can reduce model round trips. Each underlying command or service request still runs separately.

## Swarm mode

Swarm mode splits a large goal into parallel or semi-independent tasks and coordinates the results.

```mermaid
flowchart TD
    G["Large goal"] --> P["Planner"]
    P --> A["Agent A: code analysis"]
    P --> B["Agent B: security review"]
    P --> C["Agent C: tests"]
    P --> D["Agent D: documentation"]
    A --> M["Coordinator"]
    B --> M
    C --> M
    D --> M
    M --> R["Review"]
    R --> F["Final result"]
```

Example command inside AlphaCode:

```text
/swarm "Analyze this application from architecture, security, testing, and performance perspectives."
```

> [!NOTE]
> Swarm mode works best when a task can be divided so that agents do not modify the same files at the same time.

## Sessions and memory

Persistent sessions preserve context across terminal restarts and support longer debugging, research, security-review, and refactoring workflows.

```bash
alphacode --resume           # Resume the latest session
alphacode --resume <id>      # Resume a specific session
```

Project memory keeps continuity during longer workflows. Use `/memory` inside AlphaCode to manage or inspect it.

<p align="right"><a href="#readme-top">↑ Back to top</a></p>

## Models and providers

AlphaCode is model-agnostic. **AlphaCloud is the default and costs nothing to start.** Pick the path that fits you:

| Your situation                                               | Best path                            | How to start                                                         |
|--------------------------------------------------------------|--------------------------------------|----------------------------------------------------------------------|
| **"I just want to try it, for free."**                       | **AlphaCloud** (built in)            | Install, then run `alphacode`. No key needed.                        |
| **"I already pay for Claude, ChatGPT, Gemini, or Copilot."** | Sign in with your account            | Run `alphacode login`                                                |
| **"I have an API key."**                                     | Provider API key                     | Set the key (for example `ANTHROPIC_API_KEY`) and run `alphacode`    |
| **"I want to keep model traffic on my machine."**            | Local model with Ollama or LM Studio | See [Local models](#local-models-ollama-lm-studio-and-other-servers) |
| **"I want many models behind one key."**                     | OpenRouter or OrcaRouter             | `alphacode login`, or set the gateway key                            |

### Supported providers

| Provider                   | Authentication or requirement                | Notes                                                                       |
|----------------------------|----------------------------------------------|-----------------------------------------------------------------------------|
| **AlphaCloud**             | None                                         | Free built-in tier. Default for new users                                   |
| Anthropic (Claude)         | OAuth or API key                             | Built-in provider support                                                   |
| OpenAI (GPT and o-series)  | OAuth, API key, or supported sign-in flow    | Reasoning, vision, and tools depend on the selected model and flow          |
| Google Gemini              | OAuth or API key                             |                                                                             |
| GitHub Copilot             | OAuth                                        | Requires an eligible account or subscription                                |
| Cursor                     | OAuth                                        | Reuses a Cursor session where supported                                     |
| AWS Bedrock                | AWS credentials                              | Build with `--features bedrock`                                             |
| Azure                      | Azure AD or API key                          | Build with `--features azure-auth`                                          |
| OpenRouter                 | API key                                      | Access to a wide range of models, including DeepSeek                        |
| OrcaRouter                 | API key or browser login (OAuth 2.0 + PKCE)  | Model list is read from `GET /v1/models`; non-chat models are filtered out  |
| Muse.ai                    | Existing account session (no OAuth)          | Stateful remote agent: no token streaming, tool calling or model list. See [docs/muse-provider.md](docs/muse-provider.md) |
| Muse Code (`musecode`)     | Meta Model API key (`MODEL_API_KEY`)         | Defaults to Muse Spark 1.3 through the pay-as-you-go Model API. Run `alphacode login --provider musecode` or select **Muse Code** in `/login`. Meta reserves subscription credentials for its CLI. [API key setup](https://dev.meta.ai/docs/authentication) · [Subscription details](https://dev.meta.ai/docs/muse-code/subscriptions) |
| MartLLM (`martllm`)        | API key (`MARTLLM_API_KEY`)                  | OpenAI-compatible chat at `https://api.martllm.com/v1`; prepaid balance. Set `MARTLLM_API_KEY` or pick **MartLLM** in `alphacode login`. [Docs](https://martllm.com/docs?ref=agent:alphacode) |
| TrustedRouter              | API key (`TRUSTEDROUTER_API_KEY`)            | OpenAI-compatible gateway at `https://api.trustedrouter.com/v1`; the model list is read live. Pick **TrustedRouter** in `alphacode login`. [Docs](https://trustedrouter.com/docs?utm_source=alphacode) |
| Ollama and LM Studio       | None (local server)                          | See [Local models](#local-models-ollama-lm-studio-and-other-servers)        |
| OpenAI-compatible endpoint | Endpoint-specific key or configuration       | Add with `alphacode provider add <name>`                                    |

### Provider and model commands

```bash
alphacode login                    # Open the provider sign-in flow
alphacode login --provider openai  # Sign in with a specific provider
alphacode provider list            # List configured providers
alphacode provider add <name>      # Add an OpenAI-compatible endpoint
alphacode provider current         # Show the active provider and model
alphacode model list               # List available models
alphacode model use <model>        # Select a model
```

In the terminal UI, type `/model` to open the model and provider selector.

### Local models (Ollama, LM Studio, and other servers)

Run AlphaCode against a model on your own machine with no cloud account.

**LM Studio**

1. Load a chat model and start **Local Server** (default port `1234`).
2. Run `alphacode --provider lmstudio`. AlphaCode queries `http://localhost:1234/v1/models` and picks the first chat model.
3. To choose a model explicitly, pass the exact ID shown by LM Studio:

   ```bash
   alphacode --provider lmstudio --model <model-id>
   ```

**Ollama**

```bash
ollama serve
alphacode --provider ollama                    # or add: --model <model-id>
```

AlphaCode uses the context window reported by the server when available. For local models with up to 32K context, it uses a shorter task prompt and a bounded set of relevant tool schemas. Simple greetings may not need tool schemas at all.

> [!NOTE]
> This reduces prompt overhead but does **not** increase the model server's configured context window. Set the context length in the server itself, and leave enough room for output.

### Authentication notes

Many providers use environment variables such as `ANTHROPIC_API_KEY` or `OPENAI_API_KEY`. You can also run `alphacode login` from your shell, or `/login` inside AlphaCode.

**OpenAI Codex OAuth:** sign-in uses a local callback at `http://localhost:1455/auth/callback`. Make sure port `1455` is free. If login times out, check whether another process is listening on that port, then retry `/login`.

See the [documentation](docs) for provider-specific setup and troubleshooting.

## Built-in tools, skills, and MCP

AlphaCode includes **40+ tools**. Names and availability can vary with the build and enabled features.

| Category            | Examples                                                                                                    |
|---------------------|-------------------------------------------------------------------------------------------------------------|
| **Files**           | `read`, `write`, `edit`, `multiedit`, `patch`, `apply_patch`, `ls`                                          |
| **Search**          | `alphagrep`, `session_search`, `conversation_search`                                                        |
| **Execution**       | `bash`, `batch`, `bg`                                                                                       |
| **Web and browser** | `browser`, `webfetch`, `websearch`, `scrapling`, `httpflow`, `open`                                         |
| **Desktop**         | `desktop`, `macos_computer_use`                                                                             |
| **Agent workflow**  | `memory`, `initiative`, `todo`, `plan`, `swarm`                                                             |
| **Utilities**       | `doctor`, `self_improve`, `selfdev`, `cron`, `schedule`, `jwt`, `clipboard`, `side_panel`, `discover_tools` |

### Skills

Skills add reusable, specialized workflows without changing the core agent. Browse them with `/skills`. Examples include `/bugbounty`, `/meme-coin-audit`, and `/frontend-design`.

Share skills as a plugin with `plugin.json` and a `skills/` directory. The manifest requires a `name` and `version`. To use another layout, set `skills` to the relative directories that each contain a `SKILL.md`.

```bash
alphacode plugin install ./my-plugin
alphacode plugin install --git --rev <full-commit-hash> <repository-url>
alphacode plugin list
```

### Scheduled tasks

Run `alphacode schedule` to manage one-shot and recurring jobs for a workspace. Each run gets a fresh session. The shared server stays up while an active workspace job is pending, and jobs resume on its next startup after a shutdown.

```bash
alphacode schedule create --in-minutes 15 "Summarize the current worktree changes"
alphacode schedule create --every-minutes 1440 --prompt-file daily-review.md
alphacode schedule list --json
alphacode schedule pause <id>
alphacode schedule resume <id>
alphacode schedule cancel <id>
```

Use `--at` with an RFC 3339 timestamp to choose the first run. After downtime, one overdue run catches up and the original interval resumes. Pause and cancel apply to future runs. AlphaCode records each occurrence before starting it, so a server failure after that point can skip the occurrence rather than repeat its side effects. Use the in-chat `schedule` tool for one-shot reminders tied to a chat. Use `cron` to manage legacy entries.

### Model Context Protocol (MCP)

MCP support lets you connect external tools, services, and custom integrations. See the [documentation](docs) for the configuration each server requires.

## Security testing and bug bounty workflows

AlphaCode's code analysis, HTTP tools, browser automation, terminal execution, memory, and multi-agent workflows can support repeatable application-security reviews.

```text
Review this API for insecure direct object references and provide reproducible evidence.
```

```text
Trace this parameter through the application and determine whether it reaches a dangerous sink.
```

```text
Use the authorized test environment in Firefox to test input validation and document reproducible findings.
```

> [!CAUTION]
> **Authorization required.** Test only systems you own or are explicitly authorized to assess.

<details>
<summary><b>Guarded stateful hunts (advanced)</b></summary>

<br>

The live `investigation` tool provides a guarded lifecycle for authenticated experiments. Install the operator's scope first, start an investigation, and configure two owned named `httpflow` sessions with `configure_session`. The session guard needs a GET canary, its expected success status, a response marker, and an `identity_pointer` into its JSON response. Provisioning actually verifies that each session returns its own declared account ID.

Use `hunt_status` and `hunt_advance` to drive Scope → Provision → Map → Rank → Probe → Validate → Chain → Gap Audit → Report. Phase exits write their required artifacts. Structured plans include a benign counter-hypothesis/expected secure behavior, positive and negative controls, an observable oracle, bounded attempts, and a reopen condition. The ranked queue contains at most twelve actionable leads; `rank` re-scores without resetting counters or the phase clock. Deferred and parked hypotheses remain recorded.

Execute experiments through `investigation execute`. Guarded HTTP calls carry the lead ID, run through the normal registry scope gates, use host pacing, and are bracketed by session canaries. Direct HTTP bypasses and general browser scripts are rejected. Browser interaction requires an explicit `human_gate` for CAPTCHA, Turnstile, MFA, or SSO. Inspect each result with `classify_control` or `record_attempt`; working controls get no more probe budget. Invalid sessions and indeterminate requests cannot become finding evidence or be silently replayed. Setup/rotate/reset operations retain a durable intent and save returned material privately before returning.

The optional `refresh` is a repeatable HTTP login/session renewal call. For bearer sessions, `identity_headers` binds account IDs to header maps; optional `identity_refreshes` and `identity_totp` provide per-account overrides. Set `refresh_token_pointer` to the token in the renewal JSON, `refresh_token_header` (default `authorization`), and `refresh_token_prefix` (for example `Bearer `) to persist and apply a newly returned token before the probe. Post-probe canary failure always invalidates that block; renewal cannot retroactively validate it. For SHA-1 TOTP, supply `totp` with `secret_base32`, `digits` (6 or 8), and `period_seconds`, and place `{{TOTP}}` in the refresh body. Secrets stay in the private engagement store. The optional `time_budget_seconds` defaults to 10,800 seconds for the percentage-based phases; initial phase caps are separate.

Use `verify` for captured differential proof, `finalize_finding` for all seven validation gates, and `chain` for an independent transition experiment. Report generation requires exactly one verified impact edge per finalized finding and writes the complete gap audit first. `export` saves the engagement summary and gap audit. Files live under the session's private engagement directory; caller-supplied pass flags do not generate final validation records.

Hunting prompts include transferable research questions distilled from disclosed reports. The `hunt_reasoning` tool turns observed product structure into explicit assumptions, prerequisites, counterexamples and proposed controlled tests. Structured `investigation` plans preserve controls, bounded dispatches and reassessment decisions. These support investigation; they do not certify findings or establish competitive performance. See the [reasoning curriculum and study workflow](docs/engineering/report-driven-reasoning-2026-11-14.md).

</details>

## Safety and reliability

An agent that can change files, execute commands, and operate applications needs careful oversight. AlphaCode includes these safeguards:

- Blocks certain destructive filesystem and device targets
- Permission prompts for risky actions
- Safety controls for shell execution
- SSRF and credential-leak heuristics for network operations
- Tracks interrupted sessions instead of silently losing them
- Timeouts and emergency-stop handling for desktop automation
- Input-state cleanup when operations fail
- Treats browser and desktop content as potentially untrusted

> [!WARNING]
> These safeguards reduce risk; they do not guarantee that every action is safe or correct. **Review important diffs before merging or deploying.** Use `/diff` to inspect changes.

**Session resilience.** Sessions are resumable and designed to recover from interruptions. Crashes, signals, or dropped SSH connections can mark a session as `Crashed` and provide a resume command. Transcripts are persisted to disk rather than kept entirely in process memory.

**Coding-quality contract.** For code-changing tasks, AlphaCode is instructed to:

1. **Keep changes small:** avoid bundling unrelated edits, and report adjacent issues separately.
2. **Watch for regressions:** rerun relevant tests and investigate new warnings or failures.
3. **Self-review:** check that the objective is covered, evidence is available, the diff is scoped, and edge cases are reviewed.
4. **Report clearly:** state what changed, what was verified, and what remains.

The agent's instructions are not a substitute for independently reviewing the implementation and test results.

<p align="right"><a href="#readme-top">↑ Back to top</a></p>

## Benchmarks

AlphaCode is written in Rust and designed to keep runtime overhead modest. The charts show resident memory (RAM) for one active session and for ten concurrent sessions. Lower is better.

<p align="center">
  <img src="assets/benchmarks.svg" alt="Bar charts of resident memory. With one active session AlphaCode uses 27.8 MB, versus 140.0 MB for Codex CLI up to 386.6 MB for Claude Code. With ten concurrent sessions AlphaCode uses 117.0 MB, versus 334.8 MB for Codex CLI up to 3,237.2 MB for OpenCode." width="900">
</p>

<details>
<summary><b>See the exact numbers</b></summary>

<br>

| Tool                   | One active session   | Ten concurrent sessions   |
|------------------------|---------------------:|--------------------------:|
| **AlphaCode**          | **27.8 MB (1.0×)**   | **117.0 MB (1.0×)**       |
| Codex CLI              | 140.0 MB (5.0×)      | 334.8 MB (2.9×)           |
| pi                     | 144.4 MB (5.2×)      | 833.0 MB (7.1×)           |
| Cursor Agent           | 214.9 MB (7.7×)      | 1,632.4 MB (14.0×)        |
| Antigravity CLI        | 243.7 MB (8.8×)      | 1,021.2 MB (8.7×)         |
| GitHub Copilot CLI     | 333.3 MB (12.0×)     | 1,756.5 MB (15.0×)        |
| OpenCode               | 371.5 MB (13.4×)     | 3,237.2 MB (27.7×)        |
| Claude Code            | 386.6 MB (13.9×)     | 2,300.6 MB (19.7×)        |

</details>

<!-- TODO (maintainer): add the measurement date, tool versions, OS/CPU/RAM and the exact workload here. Undated benchmarks are the easiest claim for readers to dismiss. -->

> [!NOTE]
> These are **historical measurements**, not an independent benchmark or a guarantee of performance on every machine or workload. Competing tools change quickly, so re-measure before drawing conclusions.

<details>
<summary><b>Reproducing a comparison</b></summary>

<br>

Compare tools under the same conditions and record:

- AlphaCode version or commit
- OS, CPU, and RAM
- Build profile and enabled features
- Number of concurrent sessions
- Measurement method and warm/cold state
- The exact workload

</details>

### Coding task benchmark

Run a repeatable Python bug fix against a specific AlphaCode binary, provider, and model. Use a provider already configured on your machine. Each trial starts with a fresh copy of the same broken file and checks the resulting behavior with assertions kept outside the agent's workspace.

```bash
python scripts/coding_task_benchmark.py --provider ollama --model YOUR_LOCAL_MODEL --trials 5
```

Use `--binary` to compare builds. The JSON report records completion, behavior checks, wall-clock time, and usage when the provider reports it. Trials disable automatic follow-up turns. Omit `--model` to measure a provider's default route, for example `--provider openrouter`. Use the same pinned provider and model, machine, and trial count for comparisons. This single fixture measures a specific repair workflow.

## Installation options

The quick-start commands use the latest installer. Not sure which method to use?

| If you…                                      | Use                                       |
|----------------------------------------------|-------------------------------------------|
| Just want it working                         | The one-line installer above              |
| Need a reproducible, pinned version          | Installer with `--version` / `-Version`   |
| Must review scripts before running them      | Download the script, read it, then run it |
| Don't want your PATH or shell profile edited | `--no-path` / `-NoPath`                   |
| Want to hack on AlphaCode                    | The "Build from source" section below     |

<details>
<summary><b>Windows</b></summary>

<br>

```powershell
irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1 | iex
```

The installer:

- detects your CPU architecture and downloads a release;
- verifies the release's SHA-256 checksum;
- installs `alphacode.exe` under `%LOCALAPPDATA%\Programs\alphacode\bin\`;
- adds that folder to the current user's `Path` and activates it in the current shell;
- needs **no administrator rights** for the user-level install.

It writes the user-level `HKCU\Environment\Path` rather than the machine-wide path, appends its entry without duplicating it on re-run, preserves existing shell-only PATH entries, and broadcasts `WM_SETTINGCHANGE` so new terminals pick up the change.

To pass installer parameters, load the script as a script block instead of piping directly to `iex`:

| Parameter         | Purpose                                            |
|-------------------|----------------------------------------------------|
| `-Version vX.Y.Z` | Pin a release version                              |
| `-FromSource`     | Build from source instead of downloading a release |
| `-PathDryRun`     | Preview the PATH change without writing it         |
| `-NoPath`         | Do not modify PATH                                 |
| `-Prefix <dir>`   | Choose a custom installation prefix                |

```powershell
$installer = [scriptblock]::Create((irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1))

& $installer -Version vX.Y.Z      # Pin a release version
& $installer -FromSource          # Build from source
& $installer -PathDryRun          # Preview the PATH change
& $installer -NoPath              # Do not modify PATH
& $installer -Prefix "$env:LOCALAPPDATA\Programs\alphacode"   # Custom prefix
```

Run one parameter at a time, or combine them, for example `& $installer -Version vX.Y.Z -NoPath`. Replace `vX.Y.Z` with a real tag from the [releases page](https://github.com/dragonked2/alphacode/releases).

</details>

<details>
<summary><b>macOS and Linux</b></summary>

<br>

```bash
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash
```

The installer downloads a release, verifies its checksum, installs `alphacode` under `~/.local/bin`, and updates a supported shell profile (bash, zsh, fish, nushell, csh, and ksh). It is safe to re-run without duplicating its profile entry.

| Option             | Purpose                             |
|--------------------|-------------------------------------|
| `--version vX.Y.Z` | Pin a release version               |
| `--no-path`        | Do not modify PATH                  |
| `--link`           | Link into `/usr/local/bin`          |
| `--prefix <dir>`   | Choose a custom installation prefix |

```bash
# Pin a release version
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash -s -- --version vX.Y.Z

# Do not modify PATH
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash -s -- --no-path

# Link into /usr/local/bin
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash -s -- --link

# Choose a custom installation prefix
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash -s -- --prefix ~/.local
```

</details>

<details>
<summary><b>Build from source</b></summary>

<br>

```bash
git clone https://github.com/dragonked2/alphacode.git
cd alphacode
cargo build --release
./target/release/alphacode --version
```

The project pins Rust edition 2024 in [`rust-toolchain.toml`](rust-toolchain.toml), and a C toolchain for your platform is also required.

Pre-built release binaries ship with the desktop/web GUI already embedded (no Node.js required). When building from source with the embedded GUI, build the frontend assets first (requires Node.js 22+):

```bash
cd src/cli/gui/ui && npm ci && npm run build
```

On Windows contributors can also run `scripts/build-gui.ps1` to build both the frontend and the Rust binary in one step.

The default build omits some heavier optional stacks. Enable them when you need them:

```bash
cargo build --release --features bedrock,embeddings,pdf,renderer
```

For Azure AD authentication, add `azure-auth`, for example `--features bedrock,azure-auth,embeddings,pdf,renderer`.

</details>

**Verify and update**

```bash
alphacode --version
alphacode doctor
alphacode update
```

On Windows you can also check command resolution with `Get-Command alphacode`.

## Configuration

AlphaCode stores its configuration, sessions, and logs outside the project directory.

The default state root is `~/.alphacode/` on Linux and macOS or `%USERPROFILE%/.alphacode/` on Windows. Set `ALPHACODE_HOME` to override it. The root contains `config.toml`, `sessions/`, and `logs/`.

A health monitor records memory use, slow operations, error rates, and subsystem liveness in `health.json`.

| Section        | Purpose                           |
|----------------|-----------------------------------|
| `[provider]`   | Provider and model selection      |
| `[features]`   | Feature flags                     |
| `[display]`    | UI preferences                    |
| `[websearch]`  | Search settings                   |
| `[agents]`     | Agent and swarm settings          |
| `[hooks]`      | Lifecycle hooks                   |
| `[safety]`     | Notifications and safety controls |
| `[compaction]` | Context management                |
| `[power]`      | Power-management behavior         |
| `[gateway]`    | Remote gateway settings           |

**Themes:** Royal Gold is the default terminal look, with a matching palette for light terminal backgrounds. Use `/theme` to browse themes, `/theme royal-gold` to select it, or `/theme off` to return to the default. Your saved theme and individual `/colors` overrides are preserved.

See [`docs/configuration.md`](docs/configuration.md) for the full reference.

<p align="right"><a href="#readme-top">↑ Back to top</a></p>

## Commands and shortcuts

### CLI commands

| Command                         | Purpose                                      |
|---------------------------------|----------------------------------------------|
| `alphacode`                     | Launch the interactive terminal UI           |
| `alphacode doctor`              | Check setup and common environment issues    |
| `alphacode login`               | Authenticate with a provider                 |
| `alphacode run "<task>"`        | Run a task non-interactively                 |
| `alphacode repl`                | Start the simple REPL without the TUI        |
| `alphacode provider add <name>` | Add an OpenAI-compatible endpoint            |
| `alphacode provider list`       | List configured providers                    |
| `alphacode provider current`    | Show the active provider and model           |
| `alphacode model list`          | List available models                        |
| `alphacode model use <model>`   | Select a model                               |
| `alphacode browser setup`       | Configure the browser bridge                 |
| `alphacode browser status`      | Check browser connectivity                   |
| `alphacode --resume`            | Resume the latest session                    |
| `alphacode --resume <id>`       | Resume a specific session                    |
| `alphacode --version`           | Show the installed version                   |
| `alphacode update`              | Update AlphaCode                             |

### Slash commands

| Command            | Purpose                                     |
|--------------------|---------------------------------------------|
| `/help`            | Show help                                   |
| `/login`           | Sign in to a provider from inside AlphaCode |
| `/model`           | Open the model and provider picker          |
| `/agents`          | Manage agents                               |
| `/swarm "<goal>"`  | Split a large goal across multiple agents   |
| `/compact`         | Compact context                             |
| `/memory`          | Manage or inspect project memory            |
| `/skills`          | Browse skills                               |
| `/theme`           | Browse and select themes                    |
| `/diff`            | Review changes                              |
| `/poke`            | Trigger an automatic follow-up              |
| `/screenshot-mode` | Configure screenshot capture                |
| `/exit`            | Exit while preserving the session           |

### Keyboard shortcuts

| Shortcut                        | Action                                             |
|---------------------------------|----------------------------------------------------|
| <kbd>F1</kbd>                   | Show shortcut reference                            |
| <kbd>Ctrl</kbd>+<kbd>T</kbd>    | Toggle queue mode                                  |
| <kbd>Ctrl</kbd>+<kbd>Y</kbd>    | Accept the suggested fallback model after an error |
| <kbd>Ctrl</kbd>+<kbd>C</kbd>    | Interrupt the current turn (quit when idle)        |
| <kbd>Esc</kbd>                  | Close a dialog or go back                          |
| <kbd>Shift</kbd>+<kbd>Tab</kbd> | Cycle favorited models                             |

## Troubleshooting

Start with `alphacode doctor`, which catches most setup problems.

On Windows, an interactive session normally uses one terminal client and one shared server. After a reload, the original launcher may also stay open to keep Command Prompt waiting until the session ends. Later reloads pass the wait back to that same launcher.

| Symptom                              | Quick fix                                                                                 |
|--------------------------------------|-------------------------------------------------------------------------------------------|
| `alphacode` command not found        | Open a **new** terminal. Still failing? See the PATH steps below.                         |
| Window closes instantly on Windows   | Run `alphacode` from Windows Terminal or PowerShell, not by double-click.                 |
| Firefox Browser Agent not responding | `alphacode browser setup`, then `alphacode browser status`.                               |
| Desktop automation unavailable       | Check accessibility permissions for your OS (details below).                              |
| OpenAI login times out               | Free up localhost port `1455`, then retry `/login`.                                       |
| Anything else                        | `alphacode doctor`, then [open an issue](https://github.com/dragonked2/alphacode/issues). |

<details>
<summary><b><code>alphacode</code> command not found</b></summary>

<br>

Open a **new** terminal first so it can read the updated PATH. If it is still not found, confirm the install location and PATH settings.

**bash**

```bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
source ~/.bashrc
```

**zsh (default on modern macOS)**

```bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
source ~/.zshrc
```

**fish**

```fish
fish_add_path $HOME/.local/bin
```

**Windows:** re-run the installer (unless you used `-NoPath`), or add `%LOCALAPPDATA%\Programs\alphacode\bin` to your user PATH and open a new PowerShell window.

</details>

<details>
<summary><b>The Firefox Browser Agent is not responding</b></summary>

<br>

```bash
alphacode browser status
alphacode browser setup
```

Then confirm that the [AlphaCode Browser Agent extension](https://addons.mozilla.org/en-US/firefox/addon/alphacode-browser-agent/) is installed and enabled in Firefox.

</details>

<details>
<summary><b>Desktop automation is unavailable</b></summary>

<br>

- **macOS:** grant Accessibility and Screen Recording permissions under *System Settings → Privacy & Security*.
- **Linux:** check that AT-SPI2 is available.
- **Windows:** elevated applications may require AlphaCode to run with appropriate privileges.

</details>

<details>
<summary><b>OpenAI login times out</b></summary>

<br>

Port `1455` on localhost may already be in use. Check for another process listening on that port, stop it if appropriate, and retry `/login`. See the [documentation](docs) for provider-specific steps.

</details>

Still stuck? Run `alphacode doctor` and [open an issue](https://github.com/dragonked2/alphacode/issues) with reproducible steps and relevant logs.

> [!WARNING]
> Remove secrets and tokens from diagnostic output before sharing it.

## Uninstall

Close active AlphaCode sessions first. On Windows, a running `alphacode.exe` cannot be removed until its process exits.

**Recommended: uninstall script.** By default it removes the installed executable and leaves your configuration and saved sessions in place.

```bash
# macOS / Linux
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/uninstall.sh | bash
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/uninstall.ps1 | iex
```

<details>
<summary><b>Remove all local data (permanent)</b></summary>

<br>

> [!CAUTION]
> Purging is **permanent**. It may delete configuration, saved sessions, logs, and locally stored sign-in data. Back up anything you need first.

```bash
# macOS / Linux
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/uninstall.sh | bash -s -- --purge

# Equivalent environment-variable form
curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/uninstall.sh | ALPHACODE_PURGE=1 bash
```

```powershell
# Windows (PowerShell)
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/uninstall.ps1))) -Purge
```

</details>

<details>
<summary><b>Manual uninstall</b></summary>

<br>

| Item | Linux and macOS | Windows |
| --- | --- | --- |
| Binary | `~/.local/bin/alphacode` | `%LOCALAPPDATA%/Programs/alphacode/` |
| Default state root | `~/.alphacode/` | `%USERPROFILE%/.alphacode/` |

Remove only the binary to keep your settings and sessions. Delete the data directories only if you intend to remove local state as well.

```bash
# Linux and macOS
rm -f ~/.local/bin/alphacode
```

```powershell
# Windows (PowerShell)
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\Programs\alphacode"
```

If you installed with `cargo install --path .`, run `cargo uninstall alphacode`. If you built from a clone, delete the cloned repository separately.

</details>

<details>
<summary><b>Additional cleanup</b></summary>

<br>

- **PATH entry:** remove the AlphaCode entry from your shell profile or user PATH. On Windows, use the Environment Variables dialog so `%USERPROFILE%`-style entries are not expanded unintentionally.
- **Firefox extension:** open `about:addons`, select *AlphaCode Browser Agent*, and choose **Remove**.
- **Native messaging registration:** if you ran `alphacode browser setup`, remove the AlphaCode registration after checking its exact name:
  - Linux: files in `~/.mozilla/native-messaging-hosts/`
  - macOS: files in `~/Library/Application Support/Mozilla/NativeMessagingHosts/`
  - Windows: a **registry key** under `HKCU\Software\Mozilla\NativeMessagingHosts` (remove it with Registry Editor or `Remove-Item -Path "HKCU:\Software\Mozilla\NativeMessagingHosts\<name>"`)
- **Credentials:** remove exported `*_API_KEY` variables, and revoke provider API keys or OAuth grants you no longer need.
- **Scheduled tasks:** cancel pending tasks with `alphacode schedule cancel <id>` before deleting local application data.

**Verify removal**

```bash
command -v alphacode                                  # macOS / Linux
```

```powershell
Get-Command alphacode -ErrorAction SilentlyContinue   # Windows
```

If the shell still finds the command, open a new terminal or refresh the shell's command cache.

</details>

<p align="right"><a href="#readme-top">↑ Back to top</a></p>

## FAQ

<details>
<summary><b>What is AlphaCloud?</b></summary>

<br>

AlphaCloud is the free model tier built into AlphaCode. It lets you use the agent with no API key, no billing, and no sign-up. Install AlphaCode, run `alphacode`, and give it a task. When you want a different model, switch to Claude, GPT, Gemini, DeepSeek, a local model, or any of 54+ providers with `/model`. See [AlphaCloud](#alphacloud-free-built-in-ai-no-api-key).

</details>

<details>
<summary><b>Is AlphaCode free? Is there a free alternative to Claude Code?</b></summary>

<br>

Yes. AlphaCode is open source under the MIT License, and **AlphaCloud** gives you a free built-in model with no API key. It is a free, open-source alternative to terminal coding agents like Claude Code, Codex CLI, Aider, and OpenCode. AlphaCloud is backed by third-party model infrastructure, so usage limits and availability can change, and any provider you add yourself may have its own terms or charges.

</details>

<details>
<summary><b>Do I need an API key?</b></summary>

<br>

No. AlphaCloud works without one. You only need a key if you choose to connect a provider that requires it, and you can also run a local model with no key at all.

</details>

<details>
<summary><b>Can AlphaCode use Claude, GPT, Gemini, DeepSeek, or local models like Ollama?</b></summary>

<br>

Yes. It supports 54+ providers and any OpenAI-compatible endpoint, including local servers such as Ollama and LM Studio. Authentication methods and model capabilities depend on your selected provider and model. See [Models and providers](#models-and-providers).

</details>

<details>
<summary><b>How is AlphaCode different from Claude Code, Codex CLI, Aider, or OpenCode?</b></summary>

<br>

They all belong to the same family of terminal coding agents. AlphaCode's focus is a free built-in model (AlphaCloud), a small memory footprint (see [Benchmarks](#benchmarks)), control of a real Firefox session and native desktop apps through accessibility APIs, built-in multi-agent swarms, and freedom to use any model or provider under an MIT license. See [AlphaCode vs other terminal coding agents](#alphacode-vs-other-terminal-coding-agents).

</details>

<details>
<summary><b>Does my code leave my machine?</b></summary>

<br>

That depends on the model you choose. With AlphaCloud or any hosted provider, the context AlphaCode sends to the model (such as relevant files and your prompts) goes to that service under its terms. With a local model through Ollama or LM Studio, model traffic stays on your machine. Web and browser tools make their own network requests when you use them. The first-run onboarding also lets you set telemetry preferences.

</details>

<details>
<summary><b>Which programming languages and editors does it work with?</b></summary>

<br>

AlphaCode works at the level of files and shell commands in your project folder, so it is not tied to one language or editor. Quality on a given language or framework depends mostly on the model you select. Run it in a terminal next to your editor of choice.

</details>

<details>
<summary><b>Which operating systems are supported?</b></summary>

<br>

Windows, macOS, and Linux. Individual features and desktop automation backends vary by operating system and build configuration.

</details>

<details>
<summary><b>Can AlphaCode automate websites and browser testing?</b></summary>

<br>

Yes. The Firefox integration supports real-browser workflows such as navigation, DOM and form interaction, tabs, frames, screenshots, and downloads. It requires a correctly configured browser bridge and extension. See [Firefox browser automation](#firefox-browser-automation).

</details>

<details>
<summary><b>Can AlphaCode control desktop applications?</b></summary>

<br>

Yes, through platform accessibility APIs on Windows, macOS, and Linux. Required permissions and the level of support depend on the operating system and target application.

</details>

<details>
<summary><b>Is it safe to let an AI agent run commands and edit files?</b></summary>

<br>

AlphaCode includes permission prompts, shell safety controls, and other safeguards (see [Safety and reliability](#safety-and-reliability)), but no safeguard is perfect. Commit or stash before you start, review important diffs with `/diff` before merging or deploying, and treat browser and web content as untrusted.

</details>

<details>
<summary><b>Is AlphaCode suitable for beginners?</b></summary>

<br>

Yes. You can start with plain-English instructions and no API key, and the [Prompt cookbook](#prompt-cookbook) has examples to copy. Review code changes and actions carefully, particularly before deploying software or running sensitive operations.

</details>

<details>
<summary><b>Can I use AlphaCode for security testing and bug bounty work?</b></summary>

<br>

Yes, for authorized security research and testing. Only assess systems you own or have explicit permission to test. See [Security testing and bug bounty workflows](#security-testing-and-bug-bounty-workflows).

</details>

<details>
<summary><b>Does AlphaCode remember previous work?</b></summary>

<br>

Persistent sessions and project memory support longer workflows across terminal restarts. Use `alphacode --resume` to continue the latest session, or `alphacode --resume <session-id>` to continue a specific one.

</details>

<details>
<summary><b>How do I update AlphaCode?</b></summary>

<br>

Run `alphacode update`.

</details>

<details>
<summary><b>How can I contribute or ask for a feature?</b></summary>

<br>

Open an issue or start a thread in [Discussions](https://github.com/dragonked2/alphacode/discussions), or read the [Contributing](#contributing) section to send a pull request.

</details>

## Use cases

| Area                     | Examples                                                                                                                         |
|--------------------------|----------------------------------------------------------------------------------------------------------------------------------|
| **Software development** | Debugging, refactoring, feature work, test generation, code review, repository exploration, documentation, build troubleshooting |
| **Web development**      | Frontend and backend changes, API testing, browser-based testing, UI validation                                                  |
| **Application security** | Authorized penetration testing, bug bounty work, code audits, HTTP analysis, reproducible vulnerability reports                  |
| **QA and testing**       | Regression testing, form validation, UI verification, reproducibility checks                                                     |
| **Automation**           | Browser workflows, desktop applications, repetitive tasks, supported data-collection workflows                                   |
| **Learning**             | Free AI pair programming on AlphaCloud for students and self-taught developers                                                   |

## Documentation and project links

| Resource                                                                                          | What you will find                 |
|---------------------------------------------------------------------------------------------------|------------------------------------|
| [Documentation index](docs)                                                                       | Guides and provider-specific setup |
| [Configuration reference](docs/configuration.md)                                                  | Every config section and option    |
| [Changelog](CHANGELOG.md)                                                                         | What changed in each release       |
| [Releases](https://github.com/dragonked2/alphacode/releases)                                      | Downloads and release notes        |
| [Official website](https://alphacli.github.io/)                                                   | Overview and news                  |
| [Firefox Browser Agent](https://addons.mozilla.org/en-US/firefox/addon/alphacode-browser-agent/) | Browser automation extension       |
| [Contributing guide](CONTRIBUTING.md)                                                             | How to submit changes              |
| [Code of conduct](CODE_OF_CONDUCT.md)                                                             | Community standards                |
| [Security policy](SECURITY.md)                                                                    | How to report vulnerabilities      |

## Get help

| I need to…                         | Best place                                                                  |
|------------------------------------|-----------------------------------------------------------------------------|
| Ask a question or share an idea    | [GitHub Discussions](https://github.com/dragonked2/alphacode/discussions)   |
| Report a reproducible bug          | [GitHub Issues](https://github.com/dragonked2/alphacode/issues)             |
| Check my setup                     | `alphacode doctor`                                                          |
| Report a security vulnerability    | Privately, per [`SECURITY.md`](SECURITY.md)                                 |

## Security reporting

Report vulnerabilities **privately** using the instructions in [`SECURITY.md`](SECURITY.md). For issues specific to the Firefox extension, Mozilla's add-on reporting tools may also be appropriate.

## Contributing

Issues, reproducible bug reports, documentation updates, and pull requests are welcome. New here? Look for a small bug or a docs improvement to start.

```bash
git clone https://github.com/dragonked2/alphacode.git
cd alphacode
cargo build --release
cargo test --lib
cargo clippy --lib -- -D warnings
```

Before opening a pull request, check that:

- [ ] The release build succeeds
- [ ] Relevant tests pass
- [ ] New behavior includes tests where appropriate
- [ ] Clippy passes
- [ ] Public APIs are documented
- [ ] New dependencies are justified
- [ ] User-visible changes are documented

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) before submitting a change.

### Contributors

Thanks to everyone who has contributed code, tests, or reviews.

- [@levz0r](https://github.com/levz0r): lifecycle hooks now inherit the attached client's terminal environment ([#20](https://github.com/dragonked2/alphacode/issues/20)), so hooks target the pane a session is actually shown in.
- [@thaer-assfour](https://github.com/thaer-assfour): reported two desktop/TUI defects with clear reproductions: pasted text losing its first character ([#37](https://github.com/dragonked2/alphacode/issues/37)) and the GUI showing only the last assistant message ([#38](https://github.com/dragonked2/alphacode/issues/38)). Both are fixed in 1.1.21.
- [@mharsikarim](https://github.com/mharsikarim): reported the Kaspersky `Trojan-Spy.Win32.Stealer.fxcr` false positive ([#36](https://github.com/dragonked2/alphacode/issues/36)) with the exact hash, engine version, and VirusTotal link. That report led us to the root cause (security-methodology documentation shipping as plaintext inside the binary) and to the fix and release guard in 1.1.21.
- [@Ahmed-Makled](https://github.com/Ahmed-Makled): fixed a macOS/iTerm2 input freeze caused by mouse-move event floods ([#39](https://github.com/dragonked2/alphacode/pull/39)).
- [@Ahmedfahmy8308](https://github.com/Ahmedfahmy8308): cross-platform native GUI (loopback WebSocket bridge with CSWSH origin checks + React workbench), Arabic BiDi/RTL shaping across CLI/TUI/markdown, Gemini/Antigravity schema normalization and failover diagnostics, unified OAuth account visibility, reliable conversation auto-titling, and the Bedrock feature gate, fast streaming retries, and workspace-chat synchronization in [#188](https://github.com/dragonked2/alphacode/pull/188). Thank you!
- [@3bdulrahmanOthman](https://github.com/3bdulrahmanOthman): created [design-director](https://github.com/3bdulrahmanOthman/design-director) (MIT), the provider-neutral design-direction system that AlphaCode's bundled `design-director` skill (`/design-director`) is based on. Thank you!
- [@MarouaHattab](https://github.com/MarouaHattab): fixed Gemini thought-signature preservation across streaming and follow-up tool calls in [#237](https://github.com/dragonked2/alphacode/pull/237), and fixed Groq login validation by replacing a retired default model in [#238](https://github.com/dragonked2/alphacode/pull/238). Thank you!
- [@deepa-wagent](https://github.com/deepa-wagent): added the AI API (`aiapi.network`) OpenAI-compatible provider in [#229](https://github.com/dragonked2/alphacode/pull/229). Thank you!
- [@anubisrouter](https://github.com/anubisrouter): added the Anubis Router OpenAI-compatible provider in [#226](https://github.com/dragonked2/alphacode/pull/226). Thank you!
- [@ym2632600](https://github.com/ym2632600): reported the Termux (Android arm64) `arboard` source-build failure with a clear reproduction and fix suggestion in [#230](https://github.com/dragonked2/alphacode/issues/230). Thank you!

## Sponsors and partners

AlphaCode is free and open source, and it is kept that way with the help of organizations that provide services to open-source projects and to users who cannot pay for a frontier model. Thank you.

| Partner | What they provide | How AlphaCode uses it |
|---|---|---|
| [**Token Harbor**](https://tokenharbor.ai/) | A unified, OpenAI-compatible API gateway for leading hosted models, with a zero-priced, tool-capable tier. | Helps power the free **AlphaCloud** experience, so a new user can start without a paid key. The default route is a zero-cost, tool-capable model. [See provider setup](#models-and-providers). |
| [**Browser302**](https://proxy302.com/register?ref=1f76b3d8f018d5b7c8) (Sponsored) | Cloud-based isolated Chromium infrastructure for AI agents and browser automation, with remote browser control, MCP integration, and dedicated residential IP options. | Sponsored partnership. Browser302 provides isolated cloud Chromium infrastructure for AI agents, featuring remote browser automation, MCP integration, and dedicated residential IP support. |
| [**SignPath Foundation**](https://signpath.org/) | Free code signing for open-source projects. | AlphaCode has been accepted into the program; the release pipeline is wired to Authenticode-sign the Windows builds. [See the code-signing runbook](docs/engineering/code-signing.md). |
| **Individual supporters** | One-off and recurring support for development time. | [Buy Me a Coffee](https://www.buymeacoffee.com/dragonked2). |

Want to sponsor or partner with the project? Open a [discussion](https://github.com/dragonked2/alphacode/discussions) or reach out through the [website](https://alphacli.github.io/). Providers and tooling companies whose service integrates with AlphaCode are welcome to get in touch.

## Support AlphaCode

If AlphaCode saves you time, the best ways to help are free:

- ⭐ **Star the repository** so more developers can find it
- 🐞 **Report reproducible bugs** and suggest improvements
- 📝 **Improve the docs** or test new releases
- 🔧 **Contribute code**
- 📣 **Share it** with a teammate or your community

<p align="center">
  <a href="https://github.com/dragonked2/alphacode"><img src="https://img.shields.io/badge/Star_AlphaCode_on_GitHub-FFD34D?style=for-the-badge&logo=github&logoColor=black&labelColor=1a1a2e" alt="Star AlphaCode on GitHub"></a>
  <a href="https://addons.mozilla.org/en-US/firefox/addon/alphacode-browser-agent/"><img src="https://img.shields.io/badge/Get_the_Firefox_Browser_Agent-FF7139?style=for-the-badge&logo=firefoxbrowser&logoColor=white&labelColor=1a1a2e" alt="Get the AlphaCode Firefox Browser Agent"></a>
  <a href="https://www.buymeacoffee.com/dragonked2"><img src="https://img.shields.io/badge/Support_the_Project-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black&labelColor=1a1a2e" alt="Support the project on Buy Me a Coffee"></a>
</p>

### Spread the word

<p align="center">
  <a href="https://twitter.com/intent/tweet?text=AlphaCode%3A%20a%20free%2C%20open-source%20AI%20coding%20agent%20for%20the%20terminal.%20Free%20built-in%20AlphaCloud%20model%2C%20no%20API%20key%20needed%20%28Rust%29&url=https%3A%2F%2Fgithub.com%2Fdragonked2%2Falphacode"><img src="https://img.shields.io/badge/Share_on-X-000000?style=flat-square&logo=x&logoColor=white" alt="Share AlphaCode on X"></a>
  <a href="https://www.reddit.com/submit?url=https%3A%2F%2Fgithub.com%2Fdragonked2%2Falphacode&title=AlphaCode%3A%20free%20open-source%20AI%20coding%20agent%20for%20the%20terminal%20with%20a%20free%20built-in%20model"><img src="https://img.shields.io/badge/Share_on-Reddit-FF4500?style=flat-square&logo=reddit&logoColor=white" alt="Share AlphaCode on Reddit"></a>
  <a href="https://news.ycombinator.com/submitlink?u=https%3A%2F%2Fgithub.com%2Fdragonked2%2Falphacode&t=AlphaCode%3A%20Free%20open-source%20AI%20coding%20agent%20in%20Rust"><img src="https://img.shields.io/badge/Share_on-Hacker_News-FF6600?style=flat-square&logo=ycombinator&logoColor=white" alt="Share AlphaCode on Hacker News"></a>
  <a href="https://www.linkedin.com/sharing/share-offsite/?url=https%3A%2F%2Fgithub.com%2Fdragonked2%2Falphacode"><img src="https://img.shields.io/badge/Share_on-LinkedIn-0A66C2?style=flat-square&logo=linkedin&logoColor=white" alt="Share AlphaCode on LinkedIn"></a>
</p>

### Star history

<a href="https://star-history.com/#dragonked2/alphacode&Date">
  <img src="https://api.star-history.com/svg?repos=dragonked2/alphacode&type=Date" alt="AlphaCode GitHub star history chart" width="640">
</a>

<br>

<p align="center">
  Built with Rust by <a href="https://github.com/dragonked2">Ali Essam</a> · MIT licensed · Open source
</p>

<p align="center"><a href="#readme-top">↑ Back to top</a></p>
