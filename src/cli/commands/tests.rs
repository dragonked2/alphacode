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
/// COMPLETED with completed todos carrying low completion_confidence
/// and the gate's only response was a
/// generic "validate more thoroughly" message that named nothing, so
/// the agent re-asserted confidence instead of checking evidence. The
/// message now lists each unvalidated completion with its score and
/// requires unfiled observations to be filed or dispositioned.
#[test]
fn validation_message_names_the_unvalidated_todos() {
    let mut weak = todo("weak", "completed");
    weak.content = "Test for sensitive data exposure".to_string();
    weak.completion_confidence = Some(60);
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
    assert!(message.contains("completion_confidence 60"));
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
            tracker.record_incomplete_poke(&stuck),
            RunPokeVerdict::KeepPoking
        );
    }
    // The budget is exhausted: rotate once rather than stopping.
    assert_eq!(
        tracker.record_incomplete_poke(&stuck),
        RunPokeVerdict::Rotate
    );
    // A second full budget of unchanged pokes after the rotation is
    // futile — the run stops.
    for _ in 0..MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES - 1 {
        assert_eq!(
            tracker.record_incomplete_poke(&stuck),
            RunPokeVerdict::KeepPoking
        );
    }
    assert_eq!(
        tracker.record_incomplete_poke(&stuck),
        RunPokeVerdict::Futile
    );

    // A changed set (one item completed) resets the streak.
    let mut tracker = RunPokeProgressTracker::default();
    assert_eq!(
        tracker.record_incomplete_poke(&stuck),
        RunPokeVerdict::KeepPoking
    );
    assert_eq!(
        tracker.record_incomplete_poke(&stuck),
        RunPokeVerdict::KeepPoking
    );
    let progressed = vec![todo("a", "completed"), todo("b", "in_progress")];
    assert_eq!(
        tracker.record_incomplete_poke(&progressed),
        RunPokeVerdict::KeepPoking
    );
    assert_eq!(
        tracker.record_incomplete_poke(&progressed),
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
        tracker.record_incomplete_poke(&with_done),
        RunPokeVerdict::KeepPoking
    );
    assert_eq!(
        tracker.record_incomplete_poke(&without_done),
        RunPokeVerdict::KeepPoking
    );
}

/// Token growth is not progress: every poke turn burns tokens, so the
/// old session-movement test made futility unreachable and a stuck run
/// poked until the turn ceiling. The tracker no longer takes a token
/// count at all; an unchanged incomplete set exhausts the budget,
/// rotates once, then stops as futile. Adding new incomplete items
/// (goalposts moving) is not progress either, while a strict shrink
/// of the incomplete set is.
#[test]
fn run_poke_progress_tracker_ignores_everything_but_todo_progress() {
    let stuck = vec![todo("a", "pending"), todo("b", "in_progress")];
    let mut tracker = RunPokeProgressTracker::default();
    assert_eq!(
        tracker.record_incomplete_poke(&stuck),
        RunPokeVerdict::KeepPoking
    );
    // Goalposts move: a new incomplete item appears, nothing completes.
    let grown = vec![
        todo("a", "pending"),
        todo("b", "in_progress"),
        todo("c", "pending"),
    ];
    for _ in 1..MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES {
        assert_eq!(
            tracker.record_incomplete_poke(&grown),
            RunPokeVerdict::KeepPoking
        );
    }
    assert_eq!(
        tracker.record_incomplete_poke(&grown),
        RunPokeVerdict::Rotate,
        "unchanged work exhausts the budget however busy the session looks"
    );
    // A strict shrink (one item cancelled) is progress and re-arms.
    let shrunk = vec![todo("a", "pending"), todo("b", "cancelled")];
    assert_eq!(
        tracker.record_incomplete_poke(&shrunk),
        RunPokeVerdict::KeepPoking
    );
    for _ in 1..MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES {
        assert_eq!(
            tracker.record_incomplete_poke(&shrunk),
            RunPokeVerdict::KeepPoking
        );
    }
    assert_eq!(
        tracker.record_incomplete_poke(&shrunk),
        RunPokeVerdict::Futile,
        "rotation was already spent for this request"
    );
}

/// An honest mid-range score is a finished task with stated limits,
/// not a trap: at or above the disclosed run threshold no confidence
/// poke fires, and a confidence spike alone (advisory colour, not
/// evidence of error) does not force a continuation either.
#[test]
fn validation_message_lets_honest_scores_and_spikes_stop() {
    let mut honest = todo("honest", "completed");
    honest.completion_confidence = Some(80);
    assert!(
        build_run_todo_validation_message(&[honest], true).is_none(),
        "80 is at/above the disclosed run threshold and must stop"
    );
    let mut spiked = todo("spiked", "completed");
    spiked.confidence = Some(40);
    spiked.completion_confidence = Some(100);
    spiked.confidence_history = vec![40, 100];
    assert!(
        build_run_todo_validation_message(&[spiked], true).is_none(),
        "a spike alone is advisory and must not force a poke"
    );
    // The poke that does fire discloses the bar and the cap.
    let mut weak = todo("weak", "completed");
    weak.completion_confidence = Some(10);
    let (message, _) = build_run_todo_validation_message(&[weak], true).expect("low score pokes");
    assert!(
        message.contains(&RUN_TODO_CONFIDENCE_THRESHOLD.to_string()),
        "threshold disclosed: {message}"
    );
    assert!(
        message.contains(&format!("at most {MAX_RUN_CONFIDENCE_POKES} times")),
        "cap disclosed: {message}"
    );
}

/// One shared budget bounds every synthetic continuation of a request,
/// and the confidence cap is harder still. State is threaded across
/// stall resumes by the caller, so these counters cannot reset
/// mid-request.
#[test]
fn run_poke_state_bounds_all_synthetic_continuations() {
    let mut state = RunPokeState::new(Some(DEFAULT_RUN_AUTO_POKE_MAX_TURNS));
    for _ in 0..MAX_RUN_SYNTHETIC_CONTINUATIONS {
        assert!(state.spend_synthetic());
    }
    assert!(!state.spend_synthetic(), "shared budget is finite");
    assert!(!state.spend_confidence_poke());

    let mut state = RunPokeState::new(Some(DEFAULT_RUN_AUTO_POKE_MAX_TURNS));
    for _ in 0..MAX_RUN_CONFIDENCE_POKES {
        assert!(state.spend_confidence_poke());
    }
    assert!(
        !state.spend_confidence_poke(),
        "confidence pokes cap at {MAX_RUN_CONFIDENCE_POKES} per request"
    );
    // Confidence pokes also draw from the shared budget.
    assert_eq!(state.synthetic_spent, MAX_RUN_CONFIDENCE_POKES);

    // A tighter operator turn ceiling tightens the shared budget.
    let mut state = RunPokeState::new(Some(3));
    assert!(state.spend_synthetic());
    assert!(state.spend_synthetic());
    assert!(!state.spend_synthetic());
    // The explicit operator opt-out lifts the shared bound, but not
    // the confidence cap.
    let mut state = RunPokeState::new(None);
    for _ in 0..MAX_RUN_SYNTHETIC_CONTINUATIONS + 5 {
        assert!(state.spend_synthetic());
    }
    for _ in 0..MAX_RUN_CONFIDENCE_POKES {
        assert!(state.spend_confidence_poke());
    }
    assert!(!state.spend_confidence_poke());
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
