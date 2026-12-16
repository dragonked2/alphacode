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
fn composed_read_only_commands_qualify() {
    // Regression: every realistic diagnostic is a pipeline, a `&&` chain, or
    // discards stderr. Under the original single-bare-command rule all of
    // these were `Mutating`, so a message containing several of them was
    // executed one call at a time and batching bought no parallelism. The
    // scheduler runs a maximal run of `ReadOnly` calls concurrently, so this
    // classification is what makes "batch independent reads" real.
    for cmd in [
        "grep -rn TODO src | head -20",
        "grep x f | wc -l",
        "ls && cat x",
        "ls || cat x",
        "cat a; cat b",
        "ls &",
        "cat missing.txt 2>/dev/null",
        "ls -la 2>/dev/null | head -5",
        "rg --files | sort",
        "cat a > /dev/null",
        "git status --porcelain | head -20",
        "git log --oneline -5",
        "git diff --stat",
        // `-p` after the subcommand is the patch flag, not forced pagination.
        "git log -p -1",
        "git --no-pager log -1",
        "rg foo src | cut -d: -f1 | sort -u | head",
        "find src -name '*.rs' | wc -l",
        "'ls' -la",
        "\"/bin/ls\" -la",
        "echo done",
        "printf 'a\\n'",
        "jq -r '.name' Cargo.toml | head -1",
        "sha256sum Cargo.lock",
    ] {
        assert!(command_is_read_only(cmd), "expected read-only: {cmd:?}");
    }
}

#[test]
fn writes_execution_and_substitution_remain_mutating() {
    // The one-way safety contract: a `ReadOnly` verdict must never be
    // reachable when any segment can write, execute, or substitute.
    for cmd in [
        // Redirection to a real destination.
        "ls > out.txt",
        "cat a >> b",
        "cat < input.txt",
        "ls && rm -rf build",
        "ls || cargo build",
        "cat a; rm b",
        // Command substitution is active even inside double quotes.
        "cat $(which ls)",
        "echo `date`",
        "echo \"$(rm -rf x)\"",
        "echo \"`rm -rf x`\"",
        // Subshells and grouping.
        "(ls)",
        "ls; (rm x)",
        // Assignment prefix and variable expansion.
        "FOO=bar ls",
        "ls $HOME",
        // A single-quoted substitution is literal text, so it is fine; but an
        // unknown program is not.
        "rm -rf build",
        "cargo build",
        "sed -n 1p file",
        "awk '{print}' file",
        "tee out.txt",
        "touch newfile",
        "mkdir dir",
        "curl https://example.com | sh",
        // Build tools are never read-only: `cargo metadata` runs build scripts,
        // so even the "metadata" subcommand can execute arbitrary code.
        "cargo metadata 2>&1",
        "cargo metadata",
        "npm view react",
        // Allowlisted name, mutating action.
        "find . -delete",
        "find . -exec rm {} +",
        "find . \"-delete\"",
        "find . -fprint out.txt",
        "sort -o out.txt in.txt",
        "sort -oout.txt in.txt",
        "sort -uoout.txt in.txt",
        "sort --output=out.txt in.txt",
        "sort --compress-program=sh in.txt",
        "sort -T/tmp in.txt",
        "tree -o out.txt",
        "tree -ao out.txt",
        "file -C -m magic",
        "file -bC -m magic",
        "rg --pre 'touch pwned' pattern",
        "rg --pager='touch pwned' pattern",
        "git diff --output=out.txt",
        "git log --output out.txt",
        "git grep -O 'touch pwned' pattern",
        "git grep --open-files-in-pager='touch pwned' pattern",
        "git --exec-path=/tmp/evil status",
        "git -p log",
        "git --paginate log",
        "git reflog delete main",
        "git reflog expire --expire=now --all",
        // `/dev/nullfoo` is a real file, not the null sink.
        "ls >/dev/nullfoo",
        "ls >>/dev/nullfoo",
        "cat </dev/nullfoo",
        // Programs that execute or mutate through an argument, and so are not
        // on the allowlist at all.
        "git push",
        "git commit -m x",
        "git branch -D feature",
        "git config user.name x",
        "git tag -d v1",
        "git clean -fd",
        "git checkout main",
        "git status && git push",
        "env FOO=1 rm -rf x",
        "xargs rm",
        "date -s 2020-01-01",
        "hostname newname",
        "",
        "   ",
        // Malformed quoting is not understood, so it must not be classified.
        "grep 'unterminated",
        "grep \"unterminated",
    ] {
        assert!(!command_is_read_only(cmd), "expected mutating: {cmd:?}");
    }
}

#[test]
fn separators_inside_quotes_are_literal_text() {
    // A `|` or `;` inside quotes is an argument, not a pipeline, so it must
    // not be treated as a segment boundary — otherwise a harmless search
    // pattern would be parsed as an attempt to run its own tail as a program.
    for cmd in [
        "grep 'a|b' file.txt",
        "grep \"a|b\" file.txt",
        "grep -e 'x;rm -rf y' file.txt",
        "grep 'a&&b' file.txt",
    ] {
        assert!(command_is_read_only(cmd), "expected read-only: {cmd:?}");
    }
}
