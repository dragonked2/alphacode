use std::hint::black_box;
use std::time::{Duration, Instant};

use alphacode::compaction::CompactionManager;
use alphacode::message::{ContentBlock, Message, Role};
use alphacode::session::{Session, StoredMessage};

const MESSAGE_TEXT: &str =
    "A representative transcript message with code, paths, and tool context. ";
const WARMUP_ITERATIONS: usize = 8;
const MEASURED_ITERATIONS: usize = 40;

fn session_with_messages(count: usize) -> Session {
    let mut session = Session::create_with_id(
        "provider-message-snapshot-bench".to_string(),
        None,
        Some("provider snapshot benchmark".to_string()),
    );
    let content = MESSAGE_TEXT.repeat(4);
    session.messages.reserve(count);
    for index in 0..count {
        session.messages.push(StoredMessage {
            id: format!("bench-{index}"),
            role: if index % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            },
            content: vec![ContentBlock::Text {
                text: content.clone(),
                cache_control: None,
            }],
            display_role: None,
            timestamp: None,
            tool_duration_ms: None,
            token_usage: None,
        });
    }
    session
}

fn time_path(mut operation: impl FnMut(), iterations: usize) -> Duration {
    let started = Instant::now();
    for _ in 0..iterations {
        operation();
    }
    started.elapsed()
}

fn report(message_count: usize) {
    let mut legacy = session_with_messages(message_count);
    let mut cached = session_with_messages(message_count);

    for _ in 0..WARMUP_ITERATIONS {
        let snapshot = legacy.provider_messages().to_vec();
        black_box(snapshot);
        legacy.release_provider_messages_cache();
        black_box(cached.take_messages_for_provider_untracked());
    }

    let baseline = time_path(
        || {
            let snapshot = legacy.provider_messages().to_vec();
            black_box(snapshot);
            legacy.release_provider_messages_cache();
        },
        MEASURED_ITERATIONS,
    );
    let request_snapshot = time_path(
        || {
            black_box(cached.take_messages_for_provider_untracked());
        },
        MEASURED_ITERATIONS,
    );

    let baseline_us = baseline.as_secs_f64() * 1_000_000.0 / MEASURED_ITERATIONS as f64;
    let snapshot_us = request_snapshot.as_secs_f64() * 1_000_000.0 / MEASURED_ITERATIONS as f64;
    println!(
        "messages={message_count:>5} legacy-clone={baseline_us:>10.1} us/request untracked-snapshot={snapshot_us:>10.1} us/request speedup={:>5.2}x",
        baseline_us / snapshot_us.max(f64::MIN_POSITIVE),
    );
}

fn report_local_compaction(message_count: usize) {
    const ITERATIONS: usize = 10;
    const COMPACTION_TRIGGER_TOKENS: usize = 200_000;
    const TOKEN_BUDGET: usize = 2_000_000;

    let text = MESSAGE_TEXT.repeat(8);
    let messages = (0..message_count)
        .map(|index| Message {
            role: if index % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            },
            content: vec![ContentBlock::Text {
                text: text.clone(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        })
        .collect::<Vec<_>>();

    let mut managers = Vec::with_capacity(ITERATIONS);
    for _ in 0..ITERATIONS {
        let mut manager = CompactionManager::new().with_budget(TOKEN_BUDGET);
        for message in &messages {
            manager.notify_message_added_blocks(&message.content);
        }
        managers.push(manager);
    }

    let before_tokens = managers[0].effective_token_count_with(&messages);
    let started = Instant::now();
    let mut after_tokens = 0usize;
    let mut dropped_messages = 0usize;
    for mut manager in managers {
        dropped_messages = black_box(
            manager
                .force_proactive_compact_locally_with(
                    black_box(&messages),
                    COMPACTION_TRIGGER_TOKENS,
                )
                .expect("synthetic long history should compact"),
        );
        after_tokens = manager.effective_token_count_with(&messages);
        black_box(manager);
    }
    let elapsed_us = started.elapsed().as_secs_f64() * 1_000_000.0 / ITERATIONS as f64;
    println!(
        "local-compaction messages={message_count:>5} mean={elapsed_us:>10.1} us/compaction tokens={before_tokens}->{after_tokens} dropped={dropped_messages} provider_requests=0"
    );
}

fn main() {
    println!("Provider transcript preparation benchmark (no provider requests)");
    println!(
        "{} warmup and {} measured iterations per path",
        WARMUP_ITERATIONS, MEASURED_ITERATIONS
    );
    for message_count in [100, 1_000, 5_000] {
        report(message_count);
    }
    println!("\nLocal checkpoint compaction benchmark (no provider requests)");
    for message_count in [2_000, 5_000] {
        report_local_compaction(message_count);
    }
}
