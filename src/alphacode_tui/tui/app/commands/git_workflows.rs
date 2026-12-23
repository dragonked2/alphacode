//! Git workflows.
use super::*;

pub(super) fn git_command_repo_dir(app: &App) -> Result<PathBuf, String> {
    if let Some(path) = active_working_dir(app) {
        if path.is_dir() {
            return Ok(path);
        }

        return Err(format!(
            "Unable to run /git: session working directory {} is not accessible from this alphacode client.",
            path.display()
        ));
    }

    if app.is_remote {
        return Err(
            "Unable to run /git: the remote session does not have a working directory.".to_string(),
        );
    }

    std::env::current_dir()
        .map_err(|_| "Unable to determine a working directory for /git.".to_string())
}

pub(super) fn run_git_command(repo_dir: &std::path::Path, args: &[&str]) -> Result<String, String> {
    // Bounded: this runs on a spawned thread, but a hung git (dead
    // fsmonitor, stalled network mount) used to leak that thread and the
    // child forever, one pair per /git, and `status` output was buffered
    // whole however large the tree.
    let mut command = Command::new("git");
    command.args(args).current_dir(repo_dir);
    let output = crate::alphacode_base::platform::command_output_capped(
        &mut command,
        std::time::Duration::from_secs(15),
        256 * 1024,
    )
    .map_err(|error| format!("Failed to run git {}: {}", args.join(" "), error))?;

    if output.timed_out {
        return Err(format!("git {} timed out after 15s", args.join(" ")));
    }
    let status = output
        .status
        .ok_or_else(|| format!("git {} produced no exit status", args.join(" ")))?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let failure = if stderr.is_empty() {
            format!("git {} exited with status {}", args.join(" "), status)
        } else {
            stderr
        };
        return Err(failure);
    }

    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string())
}

pub(super) fn build_git_status_message_for_dir(repo_dir: PathBuf) -> Result<String, String> {
    let repo_root =
        run_git_command(&repo_dir, &["rev-parse", "--show-toplevel"]).map_err(|error| {
            format!(
                "No git repository found for {}: {}",
                repo_dir.display(),
                error
            )
        })?;
    let status = run_git_command(&repo_dir, &["status", "--short", "--branch"])?;

    let repo_root_path = std::path::Path::new(&repo_root);
    let relative_dir = repo_dir
        .strip_prefix(repo_root_path)
        .ok()
        .and_then(|path| {
            if path.as_os_str().is_empty() {
                None
            } else {
                Some(path.display().to_string())
            }
        })
        .unwrap_or_else(|| ".".to_string());

    let heading = if relative_dir == "." {
        format!("/git in {}", repo_root)
    } else {
        format!("/git in {} ({})", repo_root, relative_dir)
    };

    let status_block = status
        .lines()
        .map(|line| format!("  {}", line))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(format!("{heading}\n\n{status_block}"))
}

pub(super) fn handle_git_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/git" && trimmed != "/git status" {
        if trimmed.starts_with("/git ") {
            app.push_display_message(DisplayMessage::error(
                "Usage: /git or /git status".to_string(),
            ));
            return true;
        }
        return false;
    }

    let session_id = active_session_id(app);
    match git_command_repo_dir(app) {
        Ok(repo_dir) => {
            app.set_status_notice("Git status loading...");
            std::thread::spawn(move || {
                let result = build_git_status_message_for_dir(repo_dir);
                Bus::global().publish(BusEvent::GitStatusCompleted(GitStatusCompleted {
                    session_id,
                    result,
                }));
            });
        }
        Err(error) => app.push_display_message(DisplayMessage::error(error)),
    }
    true
}

pub(in crate::alphacode_tui::tui::app) fn build_commit_prompt() -> String {
    "Make interactive, logical commits for the current uncommitted work. Inspect the git state first, including unstaged and staged changes. Group related changes into small coherent commits, staging only the files or hunks that belong together. Preserve unrelated user or agent work, do not discard changes, and do not amend existing commits unless clearly necessary. For each commit, use a concise conventional-style message when possible. Validate as appropriate for the changed files before committing, and report the commits created plus any remaining uncommitted changes.".to_string()
}

pub(in crate::alphacode_tui::tui::app) fn build_commit_push_prompt() -> String {
    let mut prompt = build_commit_prompt();
    prompt.push(' ');
    prompt.push_str(
        "After creating the commits, push them to the remote tracking branch with git push (set the upstream with git push -u if the branch has no upstream yet). If the push fails, report the error instead of force-pushing, and never force-push or rewrite already-pushed history. Finally, report the commits created and the push result.",
    );
    prompt
}

pub(super) fn build_release_prompt(
    before_bump_instruction: &str,
    release_instruction: &str,
) -> String {
    let mut prompt = build_commit_push_prompt();
    prompt.push(' ');
    prompt.push_str("Then cut a release. Find the last release tag (git describe --tags --abbrev=0 or gh release list) and review everything that changed since it to pick the semver bump: patch for fixes and small internal changes, minor for new features, major only for breaking changes. ");
    if !before_bump_instruction.is_empty() {
        prompt.push_str(before_bump_instruction);
        prompt.push(' ');
    }
    prompt.push_str("Bump the version in the root Cargo.toml, refresh Cargo.lock (for example with cargo check), and, if the repo has a changelog/ directory, write a user-facing changelog entry changelog/v<version>.json following changelog/README.md (translate commits into user-visible effects, skip internal-only changes, update changelog/index.json). Commit the version bump together with the changelog entry as one release-metadata commit, and push. ");
    prompt.push_str(release_instruction);
    prompt.push_str(" Do not force-push or move existing tags. Finally, report the new version, the commits created, the tag push, and the release status.");
    prompt
}

pub(in crate::alphacode_tui::tui::app) fn build_fast_release_prompt() -> String {
    build_release_prompt(
        "Before editing Cargo.toml or the changelog for the version bump, run scripts/quick-release.sh --prepare-fast v<version>. It must refresh the warm target/selfdev cache for the Linux x86_64 binary while the existing Cargo version is unchanged and record the prepared commit.",
        "Then run scripts/quick-release.sh --fast-local v<version>. It must wrap the prepared selfdev binary with the release identity, publish that Linux asset and the GitHub release immediately, and let CI replace it with the portable Linux artifact while adding macOS, Windows, FreeBSD, signatures, and final checksums. Do not run the separate local macOS cross-build or wait for release optimization. If preparation is stale or the release-metadata commit contains code changes, stop instead of publishing a binary that differs from the tag.",
    )
}

pub(in crate::alphacode_tui::tui::app) fn build_remote_release_prompt() -> String {
    build_release_prompt(
        "",
        "Then run scripts/quick-release.sh --remote v<version> to push the tag immediately without any local build. Let the release workflow build, sign, checksum, and publish every platform, and leave publication gated on those remote checks.",
    )
}

pub(in crate::alphacode_tui::tui::app) fn build_triage_prompt(focus: &str) -> String {
    let mut prompt = String::from(
        "Triage the open GitHub issues for the repository in the current working directory, then autonomously fix the ones that are safe to fix. \
        Hard rules: every public comment, issue reply, or PR description you post MUST end with a clear agent attribution line like '--- *— Alphacode agent (automated triage), on behalf of @<repo-owner>*' so it can never be mistaken for the human. \
        Never close an issue as wontfix/invalid without user confirmation (closing as completed is fine only after a verified fix). Be brief, friendly, and factual toward reporters. Prefer a branch + PR unless the repo's established norm is committing directly to the default branch. \
        Workflow: (1) Collect: verify gh auth status, identify the repo with gh repo view, list open issues newest-first (gh issue list --state open --limit 50 --json number,title,labels,createdAt,author,comments,body), focus on untriaged ones (no labels or no maintainer/agent comment), and read each candidate fully with gh issue view <n> --comments. \
        (2) Classify each into exactly one bucket and track them in a todo list: auto-fix (clear, reproducible, low-risk, verifiable), needs-info (comment asking for the specific missing details), needs-human (design decisions, breaking changes, security-sensitive, large refactors), duplicate (link the original, do not close without confirmation unless unambiguous), or question/support (answer directly if verifiable against the code or docs). Apply existing labels only (check gh label list first, never invent labels). \
        (3) Fix the auto-fix bucket: locate the root cause first (demote to needs-human if you cannot pin it confidently), implement the smallest correct fix with a test when practical, verify with builds/tests before claiming anything, commit referencing the issue (fix: <summary> (fixes #<n>)), and comment on the issue describing what was done, signed. If there are more than about 3 auto-fix issues, consider spawning swarm workers, one per issue, and synthesize their reports. \
        (4) Report back with a compact table of issue number, title, bucket, and action taken, plus links to commits/PRs and one-line recommendations for the needs-human issues.",
    );
    let focus = focus.trim();
    if !focus.is_empty() {
        prompt.push_str(" Additional focus from the user: ");
        prompt.push_str(focus);
    }
    prompt
}

pub(in crate::alphacode_tui::tui::app) fn triage_launch_notice(interrupted: bool) -> String {
    if interrupted {
        "👉 Interrupting and starting GitHub issue triage...".to_string()
    } else {
        "🚀 Starting GitHub issue triage...".to_string()
    }
}

pub(super) fn handle_triage_command_local(app: &mut App, rest: &str) {
    let prompt = build_triage_prompt(rest);
    if app.is_processing {
        super::super::commands_improve::interrupt_and_queue_synthetic_message(
            app,
            prompt,
            "Interrupting for /triage...",
            triage_launch_notice(true),
        );
    } else {
        app.push_display_message(DisplayMessage::system(triage_launch_notice(false)));
        super::super::commands_improve::start_synthetic_user_turn(app, prompt);
    }
}

pub(in crate::alphacode_tui::tui::app) fn commit_launch_notice(interrupted: bool) -> String {
    if interrupted {
        "👉 Interrupting and starting logical commits...".to_string()
    } else {
        "🚀 Starting logical commits...".to_string()
    }
}

pub(in crate::alphacode_tui::tui::app) fn commit_push_launch_notice(interrupted: bool) -> String {
    if interrupted {
        "👉 Interrupting and starting logical commits + push...".to_string()
    } else {
        "🚀 Starting logical commits + push...".to_string()
    }
}

pub(in crate::alphacode_tui::tui::app) fn fast_release_launch_notice(interrupted: bool) -> String {
    if interrupted {
        "👉 Interrupting and starting logical commits + push + fast local release...".to_string()
    } else {
        "🚀 Starting logical commits + push + fast local release...".to_string()
    }
}

pub(in crate::alphacode_tui::tui::app) fn remote_release_launch_notice(
    interrupted: bool,
) -> String {
    if interrupted {
        "👉 Interrupting and starting logical commits + push + remote release...".to_string()
    } else {
        "🚀 Starting logical commits + push + remote release...".to_string()
    }
}

pub(super) fn handle_commit_command_local(app: &mut App) {
    let prompt = build_commit_prompt();
    if app.is_processing {
        super::super::commands_improve::interrupt_and_queue_synthetic_message(
            app,
            prompt,
            "Interrupting for /commit...",
            commit_launch_notice(true),
        );
    } else {
        app.push_display_message(DisplayMessage::system(commit_launch_notice(false)));
        super::super::commands_improve::start_synthetic_user_turn(app, prompt);
    }
}

pub(super) fn handle_commit_push_command_local(app: &mut App) {
    let prompt = build_commit_push_prompt();
    if app.is_processing {
        super::super::commands_improve::interrupt_and_queue_synthetic_message(
            app,
            prompt,
            "Interrupting for /commit-push...",
            commit_push_launch_notice(true),
        );
    } else {
        app.push_display_message(DisplayMessage::system(commit_push_launch_notice(false)));
        super::super::commands_improve::start_synthetic_user_turn(app, prompt);
    }
}

pub(super) fn handle_fast_release_command_local(app: &mut App) {
    let prompt = build_fast_release_prompt();
    if app.is_processing {
        super::super::commands_improve::interrupt_and_queue_synthetic_message(
            app,
            prompt,
            "Interrupting for /fast-release...",
            fast_release_launch_notice(true),
        );
    } else {
        app.push_display_message(DisplayMessage::system(fast_release_launch_notice(false)));
        super::super::commands_improve::start_synthetic_user_turn(app, prompt);
    }
}

pub(super) fn handle_remote_release_command_local(app: &mut App) {
    let prompt = build_remote_release_prompt();
    if app.is_processing {
        super::super::commands_improve::interrupt_and_queue_synthetic_message(
            app,
            prompt,
            "Interrupting for /remote-release...",
            remote_release_launch_notice(true),
        );
    } else {
        app.push_display_message(DisplayMessage::system(remote_release_launch_notice(false)));
        super::super::commands_improve::start_synthetic_user_turn(app, prompt);
    }
}
