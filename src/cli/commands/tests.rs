use super::*;

fn todo(id: &str, status: &str) -> crate::todo::TodoItem {
    crate::todo::TodoItem {
        id: id.to_string(),
        content: format!("todo {id}"),
        status: status.to_string(),
        priority: "medium".to_string(),
        ..Default::default()
    }
}

/// The completion-validation pushback must name the unvalidated todos.
///
/// Regression (v1.1.36 Juice Shop benchmark): the hunt declared
/// COMPLETED with completed todos carrying completion_confidence 80 —
/// below the validation threshold — and the gate's only response was a
/// generic "validate more thoroughly" message that named nothing, so
/// the agent re-asserted confidence instead of checking evidence. The
/// message now lists each unvalidated completion with its score and
/// requires unfiled observations to be filed or dispositioned.
#[test]
fn validation_message_names_the_unvalidated_todos() {
    let mut weak = todo("weak", "completed");
    weak.content = "Test for sensitive data exposure".to_string();
    weak.completion_confidence = Some(80);
    let mut strong = todo("strong", "completed");
    strong.content = "Map the application".to_string();
    strong.completion_confidence = Some(100);
    let (message, spike) =
        build_run_todo_validation_message(&[weak, strong], true).expect("validation must fire");
    assert!(!spike);
    assert!(
        message.contains("Test for sensitive data exposure"),
        "the unvalidated todo must be named: {message}"
    );
    assert!(message.contains("completion_confidence 80"));
    assert!(
        !message.contains("Map the application\" ("),
        "validated todos must not be listed as unvalidated: {message}"
    );
    assert!(
        message.contains("dispositioned"),
        "unfiled observations must be called out: {message}"
    );
}

/// The headless run auto-poke budget must be finite by default: an unset
/// env var used to mean "poke forever" while any todo stayed incomplete.
#[test]
fn run_auto_poke_default_budget_is_finite() {
    assert_eq!(
        parse_run_auto_poke_max_turns(None),
        Some(DEFAULT_RUN_AUTO_POKE_MAX_TURNS)
    );
    assert!(parse_run_auto_poke_max_turns(None).is_some());
    // Unparseable values fall back to the finite default, not to
    // unbounded.
    assert_eq!(
        parse_run_auto_poke_max_turns(Some("not-a-number")),
        Some(DEFAULT_RUN_AUTO_POKE_MAX_TURNS)
    );
}

#[test]
fn run_auto_poke_env_override_wins() {
    assert_eq!(parse_run_auto_poke_max_turns(Some("7")), Some(7));
    assert_eq!(parse_run_auto_poke_max_turns(Some(" 12 ")), Some(12));
    // An explicit 0 is the deliberate opt-out: no turn cap.
    assert_eq!(parse_run_auto_poke_max_turns(Some("0")), None);
}

#[test]
fn run_auto_poke_limit_reached_only_with_a_cap() {
    assert!(!run_command_auto_poke_limit_reached(100, None));
    assert!(!run_command_auto_poke_limit_reached(3, Some(25)));
    assert!(run_command_auto_poke_limit_reached(25, Some(25)));
}

/// The no-progress tracker rotates a run whose incomplete set never
/// changes — instead of stopping it — and only gives up after the
/// rotation also fails to move anything.
#[test]
fn run_poke_progress_tracker_stops_on_unchanged_incomplete_set() {
    let stuck = vec![todo("a", "pending"), todo("b", "in_progress")];
    let mut tracker = RunPokeProgressTracker::default();
    // The first poke records the set; the next
    // MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES - 1 unchanged pokes are young.
    for _ in 0..MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES {
        assert_eq!(
            tracker.record_incomplete_poke(&stuck, 0),
            RunPokeVerdict::KeepPoking
        );
    }
    // The budget is exhausted: rotate once rather than stopping.
    assert_eq!(
        tracker.record_incomplete_poke(&stuck, 0),
        RunPokeVerdict::Rotate
    );
    // A second full budget of unchanged pokes after the rotation is
    // futile — the run stops.
    for _ in 0..MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES - 1 {
        assert_eq!(
            tracker.record_incomplete_poke(&stuck, 0),
            RunPokeVerdict::KeepPoking
        );
    }
    assert_eq!(
        tracker.record_incomplete_poke(&stuck, 0),
        RunPokeVerdict::Futile
    );

    // A changed set (one item completed) resets the streak.
    let mut tracker = RunPokeProgressTracker::default();
    assert_eq!(
        tracker.record_incomplete_poke(&stuck, 0),
        RunPokeVerdict::KeepPoking
    );
    assert_eq!(
        tracker.record_incomplete_poke(&stuck, 0),
        RunPokeVerdict::KeepPoking
    );
    let progressed = vec![todo("a", "completed"), todo("b", "in_progress")];
    assert_eq!(
        tracker.record_incomplete_poke(&progressed, 0),
        RunPokeVerdict::KeepPoking
    );
    assert_eq!(
        tracker.record_incomplete_poke(&progressed, 0),
        RunPokeVerdict::KeepPoking
    );

    // Completed/cancelled items are not part of the tracked set.
    let mut tracker = RunPokeProgressTracker::default();
    let with_done = vec![
        todo("a", "pending"),
        todo("x", "completed"),
        todo("y", "cancelled"),
    ];
    let without_done = vec![todo("a", "pending")];
    assert_eq!(
        tracker.record_incomplete_poke(&with_done, 0),
        RunPokeVerdict::KeepPoking
    );
    assert_eq!(
        tracker.record_incomplete_poke(&without_done, 0),
        RunPokeVerdict::KeepPoking
    );
}

/// Session movement counts as progress even when the todo set has not
/// changed yet: an agent mid-probe is working, not idle, and must not
/// accumulate no-progress pokes toward rotation or termination.
#[test]
fn run_poke_progress_tracker_counts_session_movement_as_progress() {
    let stuck = vec![todo("a", "pending"), todo("b", "in_progress")];
    let mut tracker = RunPokeProgressTracker::default();
    assert_eq!(
        tracker.record_incomplete_poke(&stuck, 100),
        RunPokeVerdict::KeepPoking
    );
    // Same set every time, but the session's token count keeps growing.
    for tokens in [250u64, 400, 900, 2000, 5000] {
        assert_eq!(
            tracker.record_incomplete_poke(&stuck, tokens),
            RunPokeVerdict::KeepPoking,
            "token growth to {tokens} must reset the no-progress streak"
        );
    }
    // Once the session also stops moving, the budget runs down. The number of
    // pokes is the tracker's own threshold, not a literal: raising the budget
    // must not leave this test asserting a number the tracker no longer uses.
    for poke in 1..super::MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES {
        assert_eq!(
            tracker.record_incomplete_poke(&stuck, 5000),
            RunPokeVerdict::KeepPoking,
            "poke {poke} is still inside the no-progress budget"
        );
    }
    assert_eq!(
        tracker.record_incomplete_poke(&stuck, 5000),
        RunPokeVerdict::Rotate,
        "the final poke in the budget rotates"
    );
}

/// The rotation message names the unfinished items, orders the switch
/// to the next one, and is recognised as a synthetic continuation.
#[test]
fn rotation_poke_message_names_items_and_registers_as_auto_poke() {
    let todos = vec![
        todo("a", "pending"),
        todo("b", "in_progress"),
        todo("x", "completed"),
    ];
    let message = crate::todo::build_run_rotation_poke_message(&todos);
    assert!(message.contains("todo a"), "{message}");
    assert!(message.contains("todo b"), "{message}");
    assert!(!message.contains("todo x"), "{message}");
    assert!(message.contains("NEXT unfinished todo"), "{message}");
    assert!(crate::todo::is_auto_poke_message(&message));
    assert!(crate::todo::auto_poke_display_summary(&message).is_some());
}
