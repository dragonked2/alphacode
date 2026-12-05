//! Tests for the conservative read-only command classifier (N-8).
//!
//! The classifier's contract is one-way safety: a false negative only
//! costs parallelism, a false positive would parallelize a mutation.
//! These cases pin both directions.

use super::command_is_read_only;

#[test]
fn plain_read_only_commands_qualify() {
    for cmd in [
        "ls -la",
        "ls",
        "cat src/main.rs",
        "head -n 50 Cargo.toml",
        "tail -f app.log",
        "wc -l src/*.rs",
        "grep -rn TODO src",
        "rg --files",
        "/usr/bin/grep foo bar.txt",
        "pwd",
        "which cargo",
        "stat Cargo.lock",
        "file target/debug/alphacode",
        "du -sh target",
        "df -h",
        "ps aux",
        "printenv PATH",
        "uname -a",
        "id",
        "whoami",
        "tree -L 2 src",
        "find src -name '*.rs'",
        "find . -type f -name '*.md'",
    ] {
        assert!(command_is_read_only(cmd), "expected read-only: {cmd}");
    }
}

#[test]
fn anything_with_shell_syntax_is_mutating() {
    for cmd in [
        "ls > out.txt",
        "cat a >> b",
        "grep x f | wc -l",
        "ls; rm -rf build",
        "ls && cat x",
        "ls || cat x",
        "cat $(which ls)",
        "echo `date`",
        "ls\nrm x",
        "(ls)",
        "ls &",
        "cat < input.txt",
        "FOO=bar ls",
        "ls $HOME",
    ] {
        assert!(!command_is_read_only(cmd), "expected mutating: {cmd:?}");
    }
}

#[test]
fn unlisted_programs_and_find_actions_are_mutating() {
    for cmd in [
        "rm -rf build",
        "cargo build",
        "git status",
        "sed -n 1p file",
        "awk '{print}' file",
        "sort -o out.txt in.txt",
        "tee out.txt",
        "touch newfile",
        "mkdir dir",
        "find . -delete",
        "find . -exec rm {} +",
        "find . \"-delete\"",
        "find . -fprint out.txt",
        "",
        "   ",
    ] {
        assert!(!command_is_read_only(cmd), "expected mutating: {cmd:?}");
    }
}
