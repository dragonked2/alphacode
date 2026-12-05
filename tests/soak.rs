//! Accelerated long-session soak test (v1.1.36 R-2).
//!
//! The field reports behind R-2 are multi-hour sessions that degrade:
//! memory climbs, reloads get slower, state drifts. This test compresses
//! that shape into CI time: a session of [`TURNS`] turns with large tool
//! outputs is built, saved, and reloaded [`RELOADS`] times, asserting at
//! every step that
//!
//! - the reloaded transcript is byte-identical to what was saved
//!   (no silent truncation, duplication, or reordering under load), and
//! - the process stays under the documented memory ceiling:
//!   total RSS growth for the whole soak < [`TOTAL_RSS_CEILING_KB`]
//!   (512 MiB), and growth across the reload loop itself <
//!   [`RELOAD_RSS_CEILING_KB`] (64 MiB) — a leak-per-reload regression
//!   trips the second bound long before the first.
//!
//! RSS is read from `/proc/self/status` on Linux; on other platforms the
//! integrity assertions still run and the memory assertions are skipped.
//! Run with `--test-threads=1`: RSS is process-global.

#![cfg(test)]

use alphacode::alphacode_message_types::{ContentBlock, Role};
use alphacode::session::Session;

/// Simulated long session: 200 turns, each ending in a large tool output.
const TURNS: usize = 200;
/// Size of each simulated tool output (bytes of text).
const TOOL_OUTPUT_BYTES: usize = 16 * 1024;
/// Save/load cycles over the same session.
const RELOADS: usize = 10;

/// Documented memory ceiling for the whole soak (512 MiB RSS growth).
const TOTAL_RSS_CEILING_KB: u64 = 512 * 1024;
/// Documented ceiling for growth across the reload loop (64 MiB): reloads
/// must be allocation-neutral once the session is resident.
const RELOAD_RSS_CEILING_KB: u64 = 64 * 1024;

fn rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.trim().trim_end_matches(" kB").trim().parse().ok();
        }
    }
    None
}

fn build_long_session(id: &str) -> Session {
    let mut session = Session::create_with_id(id.to_string(), None, Some("soak".to_string()));
    let big_output = "x".repeat(TOOL_OUTPUT_BYTES);
    for turn in 0..TURNS {
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: format!("turn {turn}: inspect the workspace"),
                cache_control: None,
            }],
        );
        session.add_message(
            Role::Assistant,
            vec![ContentBlock::ToolUse {
                id: format!("call-{turn}"),
                name: "bash".to_string(),
                input: serde_json::json!({"command": "ls -la"}),
                thought_signature: None,
            }],
        );
        session.add_message(
            Role::User,
            vec![ContentBlock::ToolResult {
                tool_use_id: format!("call-{turn}"),
                content: big_output.clone(),
                is_error: None,
            }],
        );
        session.add_message(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: format!("turn {turn} done"),
                cache_control: None,
            }],
        );
    }
    session
}

#[test]
fn long_session_soak_stays_intact_and_under_the_memory_ceiling() {
    // Sandbox the profile so save/load hit a throwaway home:
    // ALPHACODE_HOME is the storage layer's own isolation override.
    let home = tempfile::tempdir().expect("temp home");
    // SAFETY: this test binary runs this single test; the perf/soak
    // convention is --test-threads=1, and no other test here reads it.
    unsafe {
        std::env::set_var("ALPHACODE_HOME", home.path());
    }

    let rss_start = rss_kb();
    let mut session = build_long_session("soak-session");
    assert_eq!(session.messages.len(), TURNS * 4);
    session.save().expect("save long session");

    let expected = serde_json::to_vec(&session.messages).expect("serialize transcript");
    let mut rss_after_first_load = None;
    for reload in 0..RELOADS {
        let loaded = Session::load("soak-session").expect("reload long session");
        assert_eq!(
            serde_json::to_vec(&loaded.messages).expect("serialize reloaded"),
            expected,
            "reload {reload} must reproduce the saved transcript byte-for-byte"
        );
        if reload == 0 {
            rss_after_first_load = rss_kb();
        }
    }

    if let (Some(start), Some(after_first), Some(end)) = (rss_start, rss_after_first_load, rss_kb())
    {
        let total_growth = end.saturating_sub(start);
        let reload_growth = end.saturating_sub(after_first);
        println!(
            "[soak] rss start {start} kB, after first load {after_first} kB, end {end} kB \
             (total growth {total_growth} kB, reload-loop growth {reload_growth} kB)"
        );
        assert!(
            total_growth < TOTAL_RSS_CEILING_KB,
            "soak grew RSS by {total_growth} kB, over the documented 512 MiB ceiling"
        );
        assert!(
            reload_growth < RELOAD_RSS_CEILING_KB,
            "reload loop grew RSS by {reload_growth} kB over {RELOADS} reloads, over the \
             documented 64 MiB ceiling — a per-reload leak"
        );
    }
}
