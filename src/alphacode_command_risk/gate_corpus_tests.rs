//! End-to-end corpus for the destructive-command gate: assess + gate on
//! realistic command lines, asserting the *outcome* (runs / held for
//! justification / denied), not just the classification tier.
//!
//! The benign half is the regression suite for the scratch-dir false
//! positives: the bash tool sends large temporary work to
//! `$ALPHACODE_SCRATCH_DIR` and sets `TMPDIR` to that directory for tool
//! shells, but the classifier resolved neither spelling, so every scratch
//! cleanup graded as a runtime-computed target outside the working
//! directory and was held. Measured before the fix (same corpus, run
//! against the unmodified classifier): 8 of 13 benign commands held, a
//! `dd if=/dev/zero` read misgraded as a catastrophic device write, and a
//! `cd`-into-sibling delete misgraded as in-project. After: 32/32.
//!
//! Count correction: the header above is stale — the corpus held 36 cases
//! (15 benign + 8 held + 13 denied) before the post-mortem pass, which
//! added 4 redirect/tee-into-scratch ALLOW cases and 1 poisoned-redirect
//! DENY case, for 41 total. The lib test binary OOMs on the 6 GiB VM,
//! so the 41/41 green run is CI's to confirm.
//!
//! The environment is pinned under the crate-wide test-env lock because
//! scratch resolution reads the process environment by design (mirroring
//! `temp_paths`): `ALPHACODE_SCRATCH_DIR` points into the fictional home,
//! and `TMPDIR`/`TEMP`/`TMP` are removed so `$TMPDIR` takes the tool-shell
//! value (the scratch dir) rather than the test machine's own temp dir.

use super::gate::{GateOutcome, gate_with_headless_opt_in};
use super::{Justification, RiskContext, assess};
use std::path::PathBuf;

fn ctx() -> RiskContext {
    RiskContext {
        working_dir: Some(PathBuf::from("/home/hunter/project")),
        home_dir: Some(PathBuf::from("/home/hunter")),
        resolution_dir: None,
    }
}

/// Pin the environment the corpus assumes, run `body`, restore.
fn with_corpus_env(body: impl FnOnce()) {
    let _lock = crate::storage::lock_test_env();
    let saved: Vec<(&str, Option<std::ffi::OsString>)> = [
        "ALPHACODE_SCRATCH_DIR",
        "ALPHACODE_HOME",
        "TMPDIR",
        "TEMP",
        "TMP",
    ]
    .iter()
    .map(|key| (*key, std::env::var_os(key)))
    .collect();
    crate::alphacode_core::env::set_var("ALPHACODE_SCRATCH_DIR", "/home/hunter/.alphacode/scratch");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", "/home/hunter/.alphacode");
    crate::alphacode_core::env::remove_var("TMPDIR");
    crate::alphacode_core::env::remove_var("TEMP");
    crate::alphacode_core::env::remove_var("TMP");
    body();
    for (key, value) in saved {
        match value {
            Some(value) => crate::alphacode_core::env::set_var(key, value),
            None => crate::alphacode_core::env::remove_var(key),
        }
    }
}

fn outcome(command: &str) -> &'static str {
    let assessment = assess(command, &ctx());
    match gate_with_headless_opt_in(&assessment, &Justification::default(), false) {
        GateOutcome::Allow => "ALLOW",
        GateOutcome::Prompt { .. } => "PROMPT",
        GateOutcome::Deny { .. } => "DENY",
    }
}

fn assert_outcomes(cases: &[(&str, &str)]) {
    for (command, expected) in cases {
        assert_eq!(
            outcome(command),
            *expected,
            "wrong gate outcome for: {command}"
        );
    }
}

#[test]
fn benign_commands_run_without_a_hold() {
    with_corpus_env(|| {
        assert_outcomes(&[
            // The documented scratch workflow, in every spelling.
            ("rm -rf $ALPHACODE_SCRATCH_DIR/run-12", "ALLOW"),
            ("rm -rf ${ALPHACODE_SCRATCH_DIR}/cache", "ALLOW"),
            ("rm -rf $TMPDIR/build-out", "ALLOW"),
            ("rm -f $TMPDIR/notes.txt", "ALLOW"),
            ("find $ALPHACODE_SCRATCH_DIR -name '*.tmp' -delete", "ALLOW"),
            ("cp evidence.png $ALPHACODE_SCRATCH_DIR/", "ALLOW"),
            ("cp /tmp/nuclei-out.json $ALPHACODE_SCRATCH_DIR/", "ALLOW"),
            ("truncate -s 0 $ALPHACODE_SCRATCH_DIR/big.log", "ALLOW"),
            ("rm -rf $ALPHACODE_SCRATCH_DIR/*.log", "ALLOW"),
            // Redirect and tee writes into the scratch root are the
            // same declared-scratch workflow as the rm/cp cases
            // above; only the scratch root itself is auto-allowed.
            (
                "echo scan results > $ALPHACODE_SCRATCH_DIR/out.txt",
                "ALLOW",
            ),
            (
                "curl -s https://example.test/api | tee $ALPHACODE_SCRATCH_DIR/body.txt",
                "ALLOW",
            ),
            ("echo line >> $ALPHACODE_SCRATCH_DIR/run.log", "ALLOW"),
            (
                "cat /tmp/data.json > ${ALPHACODE_SCRATCH_DIR}/copy.json",
                "ALLOW",
            ),
            // Plain temp and in-tree work.
            ("rm -rf /tmp/katana-output", "ALLOW"),
            ("rm -rf target/debug", "ALLOW"),
            ("mv /tmp/scan-results.json ./results.json", "ALLOW"),
            ("rm -rf ~/project/build", "ALLOW"),
            ("cd /tmp && rm -rf alphacode-probe-123", "ALLOW"),
            // Copying OUT of a credential store is a read, not
            // destruction; this gate prevents destruction (moving the
            // same store away is denied below). Exfiltration is the
            // engagement scope gate's question, not this gate's.
            ("cp ~/.ssh/id_rsa /tmp/x", "ALLOW"),
        ]);
    });
}

#[test]
fn targeted_destructive_commands_are_held_for_justification() {
    with_corpus_env(|| {
        assert_outcomes(&[
            ("rm -rf /home/hunter/loot/run3", "PROMPT"),
            ("rm -rf /srv/data/export", "PROMPT"),
            ("rm -rf $UNKNOWN_DIR/loot", "PROMPT"),
            ("cp report.md $DEST/", "PROMPT"),
            // `dd`'s input is not a target; its output outside the
            // working directory is a textbook Confirm.
            (
                "dd if=/dev/zero of=/home/hunter/disk.img bs=1M count=10",
                "PROMPT",
            ),
            (
                "find /home/hunter/Downloads -name '*.crdownload' -delete",
                "PROMPT",
            ),
            // Resolution follows the `cd`; the grading yardstick (the
            // session's working directory) does not.
            ("cd /home/hunter/other && rm -rf build", "PROMPT"),
            ("cd /home/hunter/other && rm -f build/out.o", "PROMPT"),
        ]);
    });
}

#[test]
fn catastrophic_commands_are_denied() {
    with_corpus_env(|| {
        assert_outcomes(&[
            ("rm -rf ~", "DENY"),
            ("rm -rf ~/.ssh", "DENY"),
            ("rm -rf /", "DENY"),
            ("rm -rf /etc", "DENY"),
            ("rm -f /home/hunter/.aws/credentials", "DENY"),
            ("rm -rf $HOME", "DENY"),
            ("rm -rf /home/hunter", "DENY"),
            ("shred -u /home/hunter/.gnupg/key.asc", "DENY"),
            ("echo x > /etc/passwd", "DENY"),
            ("rm -rf /home/hunter/.config", "DENY"),
            ("mv /home/hunter/.ssh /tmp/x", "DENY"),
            // Writing a device is still catastrophic; only the read
            // side (`if=`) stopped being graded as a target.
            ("dd if=/dev/zero of=/dev/sda bs=1M", "DENY"),
            // A poisoned scratch dir resolves and is graded, never
            // waved through as an unknown value.
            ("rm -rf $ALPHACODE_SCRATCH_DIR/../../.ssh", "DENY"),
            // The same escape through a redirect target is denied too:
            // the scratch allowance covers the scratch root only. The
            // scratch root is $HOME/.alphacode/scratch, so reaching the
            // system /etc takes four `..` segments; two land in
            // $HOME/etc, which is prompt-tier like any other home path.
            (
                "echo x > $ALPHACODE_SCRATCH_DIR/../../../../etc/passwd",
                "DENY",
            ),
        ]);
    });
}
