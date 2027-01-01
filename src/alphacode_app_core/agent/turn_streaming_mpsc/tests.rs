use super::*;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Clone)]
struct FailOnceProvider {
    calls: Arc<AtomicUsize>,
    partial_text: Option<&'static str>,
}

#[async_trait::async_trait]
impl crate::alphacode_app_core::provider::Provider for FailOnceProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            if let Some(partial) = self.partial_text {
                return Ok(Box::pin(tokio_stream::iter([
                    Ok(StreamEvent::TextDelta(partial.to_owned())),
                    Err(anyhow::anyhow!(
                        "connection reset by peer\n\"retry_after_seconds\":1"
                    )),
                ])));
            }
            anyhow::bail!("status: 503 service unavailable\nRetry-After: 0");
        }

        if let Some(partial) = self.partial_text {
            assert_eq!(
                messages
                    .iter()
                    .flat_map(|message| &message.content)
                    .filter(
                        |block| matches!(block, ContentBlock::Text { text, .. } if text == partial)
                    )
                    .count(),
                1,
            );
        }
        Ok(Box::pin(tokio_stream::iter([
            Ok(StreamEvent::TextDelta("Recovered".to_string())),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("stop".to_string()),
            }),
        ])))
    }

    fn name(&self) -> &str {
        "retry-test"
    }

    fn model(&self) -> String {
        "retry-test-model".to_string()
    }

    fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
        Arc::new(self.clone())
    }
}

#[test]
fn ordinary_provider_rate_limit_uses_fixed_retry_delay() {
    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    let mut attempts = 0;
    for expected_attempt in 1..=5 {
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(
                    "status: 429 Too Many Requests \"retry_after_seconds\":2",
                    &mut attempts
                )
                .unwrap(),
            Some(3),
            "attempt {expected_attempt}"
        );
        assert_eq!(attempts, expected_attempt);
    }
}

#[test]
fn continuations_preserve_original_task_across_reload() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);
    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    agent.add_message(
        Role::User,
        Message::user("Complete the editor layout").content,
    );
    let mut attempts = 0;
    assert!(
        agent
            .maybe_continue_incomplete_response(Some("max_tokens"), &mut attempts)
            .unwrap()
    );
    assert!(
        agent
            .maybe_continue_stranded_tool_use(Some("tool_use"), &mut attempts)
            .unwrap()
    );
    let restored = crate::session::Session::load(&agent.session.id).unwrap();
    assert_eq!(
        super::super::prompting::latest_task_text(&restored.messages).as_deref(),
        Some("Complete the editor layout")
    );
    for item in restored.messages.iter().rev().take(2) {
        assert_eq!(item.display_role, Some(StoredDisplayRole::System));
    }
}

#[test]
fn empty_post_tool_recovery_is_a_system_reminder_and_only_retries_once() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);
    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    agent.add_message(Role::User, Message::user("Summarize the result").content);
    agent.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "fixture".into(),
            content: "Finished".into(),
            is_error: None,
        }],
    );

    let mut attempts = 0;
    assert!(
        agent
            .maybe_continue_empty_post_tool_response(true, true, None, &mut attempts)
            .unwrap()
    );
    assert_eq!(
        agent.session.messages.last().unwrap().display_role,
        Some(StoredDisplayRole::System)
    );
    // The budget allows more than one bounded attempt (one transient empty
    // reply was too eager to abandon a task whose tools had just succeeded),
    // and it still terminates. Evaluated at compile time so a budget of zero
    // fails the build instead of one runtime path.
    const {
        assert!(
            Agent::MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS >= 1,
            "the empty post-tool budget must allow at least one retry"
        )
    };
    assert_eq!(
        super::super::prompting::latest_task_text(&agent.session.messages).as_deref(),
        Some("Summarize the result")
    );
    let prompt = agent.provider_messages();
    assert!(!crate::message::ends_with_fresh_user_turn(&prompt));
    assert!(Agent::messages_end_with_tool_result(&prompt));
    // Spend whatever budget remains, then assert the loop terminates: the
    // property is that the budget is finite, not that it is exactly one.
    while attempts < Agent::MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS
        && agent
            .maybe_continue_empty_post_tool_response(true, true, None, &mut attempts)
            .unwrap()
    {}
    assert!(
        !agent
            .maybe_continue_empty_post_tool_response(true, true, None, &mut attempts)
            .unwrap(),
        "the empty post-tool recovery budget terminates"
    );
}

#[test]
fn exhausted_transport_does_not_restart_the_retry_budget() {
    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    let error = crate::alphacode_provider_core::retry::stream_retry_limit_reached(
        anyhow::anyhow!("status: 503 Service Unavailable"),
        5,
    );
    let message = super::super::response_recovery::provider_error_text_for_recovery(&error);
    let mut attempts = 0;
    assert!(!Agent::is_transient_provider_error(&message));
    assert_eq!(
        agent
            .maybe_continue_after_provider_error(&message, &mut attempts)
            .unwrap(),
        None
    );
    assert_eq!(attempts, 0);
}

#[test]
fn long_provider_retry_after_uses_fixed_delay() {
    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    let mut attempts = 0;
    assert_eq!(
        agent
            .maybe_continue_after_provider_error(
                "status: 429 Too Many Requests \"retry_after_seconds\":3541",
                &mut attempts
            )
            .unwrap(),
        Some(3)
    );
    assert_eq!(attempts, 1);
}

#[derive(Clone)]
struct RejectedFreeProvider {
    model: Arc<std::sync::Mutex<String>>,
}

#[async_trait::async_trait]
impl crate::alphacode_app_core::provider::Provider for RejectedFreeProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
        anyhow::bail!(
            "AlphaCloud request failed (status: 429 Too Many Requests).\nAlphaCloud is rate limited."
        );
    }

    fn name(&self) -> &str {
        "AlphaCloud"
    }

    fn model(&self) -> String {
        self.model.lock().unwrap().clone()
    }

    fn set_model(&self, model: &str) -> anyhow::Result<()> {
        let bare = model
            .strip_prefix("alphacloud:")
            .ok_or_else(|| anyhow::anyhow!("recovery left the free profile"))?;
        *self.model.lock().unwrap() = bare.to_string();
        Ok(())
    }

    fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
        Arc::new(self.clone())
    }
}

#[test]
fn alphacloud_rate_limit_retries_with_fixed_delay() {
    let provider = Arc::new(RejectedFreeProvider {
        model: Arc::new(std::sync::Mutex::new("synthetic/free".to_string())),
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    let error =
        "AlphaCloud request failed (status: 429 Too Many Requests).\nAlphaCloud is rate limited.";
    let mut attempts = 0;
    let short_wait = format!("{error}\n\"retry_after_seconds\":22");
    for retry in 1..=3 {
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(&short_wait, &mut attempts)
                .unwrap(),
            Some(3)
        );
        assert_eq!(attempts, retry);
    }
    let long_wait = format!("{error}\n\"retry_after_seconds\":3208");
    assert_eq!(
        agent
            .maybe_continue_after_provider_error(&long_wait, &mut attempts)
            .unwrap(),
        Some(3)
    );
    assert_eq!(attempts, 4);
}

#[test]
fn non_free_provider_rate_limit_retries_with_fixed_delay() {
    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    let error = "status: 429 Too Many Requests";
    let mut attempts = 0;
    for retry in 1..=6 {
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(error, &mut attempts)
                .unwrap(),
            Some(3),
            "attempt {retry} should be retried with fixed delay"
        );
        assert_eq!(attempts, retry);
    }
}

struct RestoreAlphacodeHome(Option<std::ffi::OsString>);

impl Drop for RestoreAlphacodeHome {
    fn drop(&mut self) {
        if let Some(previous) = &self.0 {
            crate::alphacode_core::env::set_var("ALPHACODE_HOME", previous);
        } else {
            crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
        }
    }
}

#[tokio::test]
async fn connection_reset_preserves_partial_output_for_continuation() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: Some("The first paragraph arrived."),
    });
    let mut agent = Agent::new(
        provider.clone(),
        crate::alphacode_app_core::tool::Registry::empty(),
    );
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::time::timeout(
        Duration::from_secs(15),
        agent.run_once_streaming_mpsc("Write a short note", Vec::new(), None, event_tx),
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    let mut saw_retry_status = false;
    while let Ok(event) = event_rx.try_recv() {
        if let ServerEvent::StatusDetail { detail } = event {
            saw_retry_status |= detail.contains("Continuing from saved context");
        }
    }
    assert!(saw_retry_status);
}

#[tokio::test]
async fn transient_request_error_restarts_the_outer_turn() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().expect("temporary AlphaCode home");
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(
        provider.clone(),
        crate::alphacode_app_core::tool::Registry::empty(),
    );
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();

    agent
        .run_once_streaming_mpsc("hello", Vec::new(), None, event_tx)
        .await
        .expect("provider retry should recover the turn");

    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn ctf_completion_retries_actionable_work_without_looping_on_unchanged_state() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);
    let provider = Arc::new(GreetingProvider {
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let mut agent = Agent::new(
        provider.clone(),
        crate::alphacode_app_core::tool::Registry::empty(),
    );
    crate::todo::save_todos(
        &agent.session.id,
        &[crate::alphacode_task_types::TodoItem {
            id: "verify".into(),
            content: "Verify the challenge objective from local evidence".into(),
            status: "pending".into(),
            ..Default::default()
        }],
    )
    .unwrap();
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run_once_streaming_mpsc(
            "Continue the authorized CTF challenge",
            Vec::new(),
            None,
            event_tx,
        )
        .await
        .unwrap();
    // Initial call + the deferred-work continuation budget + the one bounded
    // mission nudge. The todo state never changes, so every budget is spent,
    // but each is hard-bounded: the loop terminates instead of spinning.
    //
    // Asserted against the live bound rather than a literal, so raising a
    // recovery budget cannot silently turn this into a wrong expectation while
    // leaving the property (finite, exactly-consumed) untested.
    let budget = Agent::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS as usize;
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        1 + budget * 2 + 1,
        "expected the initial call plus one bounded continuation budget plus one mission nudge"
    );
}

/// Regression for the reported behaviour: a bug-bounty request whose model
/// reply only restates the scope and asks setup questions used to end the
/// turn - no tests, no recon, nothing executed. The security mission gate
/// must re-prompt once so the model is told to keep executing permitted
/// work instead of waiting on the operator.
#[tokio::test]
async fn security_mission_with_open_todos_is_continued_instead_of_stalling_on_questions() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    let provider = Arc::new(GreetingProvider {
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let mut agent = Agent::new(
        provider.clone(),
        crate::alphacode_app_core::tool::Registry::empty(),
    );
    // A named bug bounty program selects the security skill, which is what
    // marks this session as an active security mission.
    agent.active_skill = Some("bugbounty".to_string());
    crate::todo::save_todos(
        &agent.session.id,
        &[crate::alphacode_task_types::TodoItem {
            id: "recon".into(),
            content: "Map the in-scope surface and record the behaviour baseline".into(),
            status: "pending".into(),
            ..Default::default()
        }],
    )
    .unwrap();

    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run_once_streaming_mpsc(
            "start bugbounty hunting on this program",
            Vec::new(),
            None,
            event_tx,
        )
        .await
        .unwrap();

    // One call for the stalling reply, then every hard-bounded continuation
    // budget is spent on the unchanged state: announced-tool-call + deferred
    // work + the one mission reminder. The loop must terminate at that bound,
    // not keep going. The totals come from the live constants so the assertion
    // tracks the real bound instead of a stale literal.
    let announced = Agent::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS as usize;
    let deferred = Agent::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS as usize;
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        1 + announced + deferred + 1,
        "an authorized security mission with actionable todos must not end on a setup question"
    );
    let continuation = agent
        .session
        .messages
        .iter()
        .filter_map(|message| {
            message.content.iter().find_map(|block| match block {
                crate::alphacode_app_core::message::ContentBlock::Text { text, .. }
                    if text.contains("authorized security engagement") =>
                {
                    Some(text.clone())
                }
                _ => None,
            })
        })
        .count();
    assert!(
        continuation >= 1,
        "the continuation must carry the security mission reminder"
    );
}

/// A provider that answers every turn with a greeting-shaped reply: a
/// short intro, a bulleted capability list, and a closing question. That
/// shape used to be misread as a stalled "menu of options" and forced into
/// a second, unrequested turn; it must NOT be.
#[derive(Clone)]
struct GreetingProvider {
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl crate::alphacode_app_core::provider::Provider for GreetingProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = "Hey! I'm ready to help.\n\nI can help with:\n\n\
• Reading and editing code\n\
• Running builds and tests\n\
• Web research\n\n\
What would you like to work on today?";
        Ok(Box::pin(tokio_stream::iter([
            Ok(StreamEvent::TextDelta(reply.to_string())),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("stop".to_string()),
            }),
        ])))
    }

    fn name(&self) -> &str {
        "greeting-test"
    }

    fn model(&self) -> String {
        "greeting-test-model".to_string()
    }

    fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
        Arc::new(self.clone())
    }
}

/// Regression: a fresh conversational turn ("hi") whose reply happens to
/// contain a bulleted list and a closing question must end after exactly
/// one provider call. The menu-of-options continuation is a *mid-task*
/// recovery and must not fire when no tool has run.
#[tokio::test]
async fn fresh_turn_with_bulleted_question_is_not_force_continued() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().expect("temporary AlphaCode home");
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    let provider = Arc::new(GreetingProvider {
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let mut agent = Agent::new(
        provider.clone(),
        crate::alphacode_app_core::tool::Registry::empty(),
    );
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();

    agent
        .run_once_streaming_mpsc("hi", Vec::new(), None, event_tx)
        .await
        .expect("greeting turn should complete");

    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        1,
        "a fresh greeting turn must not be force-continued into a second model call"
    );
}

fn todo_item(id: &str, status: &str) -> crate::alphacode_task_types::TodoItem {
    crate::alphacode_task_types::TodoItem {
        id: id.to_string(),
        content: format!("todo {id}"),
        status: status.to_string(),
        priority: "medium".to_string(),
        ..Default::default()
    }
}

/// Rewind must roll the persisted todo state back with the transcript:
/// work recorded by rewound-away turns must not survive for auto-poke to
/// resurrect, and undo must restore the pre-rewind state exactly.
#[tokio::test]
async fn rewind_rolls_back_todo_state_and_undo_restores_it() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().expect("temporary AlphaCode home");
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    let provider = Arc::new(GreetingProvider {
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let mut agent = Agent::new(
        provider.clone(),
        crate::alphacode_app_core::tool::Registry::empty(),
    );
    let session_id = agent.session.id.clone();

    // Turn 1 starts from a single pending todo.
    crate::todo::save_todos(&session_id, &[todo_item("first", "pending")]).expect("seed todos");
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run_once_streaming_mpsc("start", Vec::new(), None, event_tx.clone())
        .await
        .expect("first turn");

    // The first turn's work completes "first" and plans "second"; the
    // second turn runs from that state, then completes "second" and
    // plans "third".
    crate::todo::save_todos(
        &session_id,
        &[
            todo_item("first", "completed"),
            todo_item("second", "pending"),
        ],
    )
    .expect("save turn 1 outcome");
    agent
        .run_once_streaming_mpsc("continue", Vec::new(), None, event_tx)
        .await
        .expect("second turn");
    crate::todo::save_todos(
        &session_id,
        &[
            todo_item("first", "completed"),
            todo_item("second", "completed"),
            todo_item("third", "pending"),
        ],
    )
    .expect("save turn 2 outcome");

    // Rewind to the very first message: the todo state must return to
    // what it was when the transcript held one visible message — the
    // single pending "first" — not keep the later turns' leftovers.
    agent.rewind_to_message(1).expect("rewind");
    let rolled_back = crate::todo::load_todos(&session_id).expect("load rolled back");
    assert_eq!(rolled_back.len(), 1);
    assert_eq!(rolled_back[0].id, "first");
    assert_eq!(rolled_back[0].status, "pending");

    // Undo restores the pre-rewind todo state exactly.
    agent.undo_rewind().expect("undo rewind");
    let restored = crate::todo::load_todos(&session_id).expect("load restored");
    assert_eq!(restored.len(), 3);
    assert_eq!(restored[2].id, "third");
    assert_eq!(restored[2].status, "pending");
}

fn tool_call(name: &str, input: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "toolu_test".to_string(),
        name: name.to_string(),
        input,
        intent: None,
        thought_signature: None,
    }
}

#[tokio::test]
async fn streamed_recorder_preserves_execution_time_and_enforces_verified_completion() {
    use crate::alphacode_task_types::goal_contract::{
        CriterionCheck, EvidenceTier, GoalContract, SuccessCriterion,
    };
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);
    let provider = Arc::new(FailOnceProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        partial_text: None,
    });
    let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
    crate::mission::set(&agent.session.id, "verify").unwrap();
    let mut call = tool_call("bash", json!({"command": "verify"}));
    let mut contract = GoalContract::new("verify", vec![]);
    contract.success_criteria.push(SuccessCriterion {
        statement: "verification succeeded".into(),
        tier: EvidenceTier::Authoritative,
        check: CriterionCheck::ToolMetadata {
            tool_name: "bash".into(),
            input: call.input.clone(),
            metadata_pointer: "/process_exit_code".into(),
            expected: json!(0),
        },
    });
    let previous_metadata = json!({"process_exit_code": 0});
    contract.observe(
        &crate::alphacode_task_types::goal_contract::ToolObservation {
            tool_call_id: "earlier-check",
            tool_name: "bash",
            input: &call.input,
            metadata: Some(&previous_metadata),
            succeeded: true,
        },
    );
    assert!(contract.criterion_verified(0));
    agent.goal_contract = Some(contract);
    // UI labels may change between verification and a handoff/retry.
    // They must neither preserve stale evidence nor prevent a real pass.
    call.input["intent"] = json!("Retry verification");
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    agent
        .record_streamed_tool_outcome(
            &call,
            StreamedToolOutcome::Notice {
                content: "Background handoff: process_exit_code=0".into(),
                is_error: false,
            },
            0,
            None,
            &event_tx,
        )
        .await;
    assert!(!agent.goal_contract.as_ref().unwrap().is_terminal());
    assert!(!agent.goal_contract.as_ref().unwrap().criterion_verified(0));
    let _notice = event_rx.try_recv().unwrap();
    call.id = "actual-verification".into();
    agent
        .record_streamed_tool_result(
            &call,
            Ok(
                crate::alphacode_tool_types::ToolOutput::new("unrelated stdout")
                    .with_metadata(json!({"process_exit_code": 0})),
            ),
            0,
            Some(Duration::from_millis(1234)),
            &event_tx,
        )
        .await;
    assert!(agent.goal_contract.as_ref().unwrap().is_terminal());
    assert!(
        agent
            .session
            .messages
            .iter()
            .any(|message| message.tool_duration_ms == Some(1234))
    );
    assert!(matches!(
        event_rx.try_recv().unwrap(),
        ServerEvent::ToolDone { error: None, .. }
    ));
    assert!(agent.terminal_goal_rejection("functions.bash").is_some());
    assert!(agent.terminal_goal_rejection("read").is_none());
    assert_eq!(
        agent.goal_contract.as_ref().unwrap().criterion_evidence[0].tool_call_id,
        call.id
    );
}

#[test]
fn reload_interrupted_bg_wait_is_non_error_and_resumable() {
    let tc = tool_call(
        "bg",
        json!({"action": "wait", "task_id": "bg-123", "max_wait_seconds": 300}),
    );

    let (message, is_error) = reload_interrupted_tool_result(&tc, 1.2);

    assert!(!is_error);
    assert!(message.contains("Resume the wait"));
    assert!(message.contains("\"task_id\":\"bg-123\""));
}

#[test]
fn reload_interrupted_non_wait_tool_remains_error() {
    let tc = tool_call("bash", json!({"command": "sleep 10"}));

    let (message, is_error) = reload_interrupted_tool_result(&tc, 1.2);

    assert!(is_error);
    assert!(message.contains("interrupted by server reload"));
}

/// Reference O(n) full scan, preserving the original precedence: the
/// `to=functions.` marker is checked before `+#+#`.
fn find_wrap_marker_full(text: &str) -> Option<usize> {
    text.find("to=functions.").or_else(|| text.find("+#+#"))
}

/// Simulate streaming `full` in arbitrary deltas and assert the incremental
/// scan finds the first marker position, matching a full rescan each step.
fn assert_incremental_matches(full: &str, chunk: usize) {
    let mut acc = String::new();
    let mut incremental_hit: Option<usize> = None;
    let bytes = full.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let mut end = (i + chunk).min(bytes.len());
        while end < bytes.len() && !full.is_char_boundary(end) {
            end += 1;
        }
        let delta = &full[i..end];
        acc.push_str(delta);
        if incremental_hit.is_none() {
            incremental_hit = find_wrap_marker_incremental(&acc, delta.len());
        }
        i = end;
    }
    // The earliest of either marker in the full text.
    let fn_pos = full.find("to=functions.");
    let plus_pos = full.find("+#+#");
    let expected = match (fn_pos, plus_pos) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    assert_eq!(
        incremental_hit, expected,
        "incremental scan mismatch for {full:?} chunk={chunk}"
    );
}

#[test]
fn wrap_marker_incremental_detects_markers_across_chunk_sizes() {
    let cases = [
        "plain answer with no marker at all",
        "answer then to=functions.foo({})",
        "answer then +#+# wrapped",
        "prefix +#+# and later to=functions.bar",
        "unicode 🔄 résumé then to=functions.baz",
        "",
        "to=functions.first",
        "+#+#",
    ];
    for case in cases {
        for chunk in [1usize, 2, 3, 5, 7, 100] {
            assert_incremental_matches(case, chunk);
        }
    }
}

#[test]
fn wrap_marker_incremental_finds_marker_straddling_delta_boundary() {
    // Feed "to=functions." split right in the middle so the marker only
    // exists once both halves are appended; the overlap window must catch it.
    let mut acc = String::new();
    acc.push_str("answer to=fun");
    assert_eq!(
        find_wrap_marker_incremental(&acc, "answer to=fun".len()),
        None
    );
    acc.push_str("ctions.tool");
    let hit = find_wrap_marker_incremental(&acc, "ctions.tool".len());
    assert_eq!(hit, find_wrap_marker_full(&acc));
    assert_eq!(hit, Some("answer ".len()));
}

#[tokio::test]
async fn recorded_interruption_fixtures_complete_in_agent_loop() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);
    for case in super::super::recovery_fixtures::fixtures() {
        let provider = Arc::new(super::super::recovery_fixtures::FixtureProvider::new(&case));
        let mut agent = Agent::new(provider.clone(), crate::tool::Registry::empty());
        if case["name"] == "reset_after_tools" {
            agent.add_message(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "completed-fixture-call".into(),
                    name: "read".into(),
                    input: json!({"path":"fixture.txt"}),
                    thought_signature: None,
                }],
            );
            agent.add_message(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "completed-fixture-call".into(),
                    content: "completed fixture output".into(),
                    is_error: None,
                }],
            );
        }
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            agent.run_once_streaming_mpsc(
                "Write a brief fixture response",
                Vec::new(),
                None,
                sender,
            ),
        )
        .await
        .unwrap();
        if case["expected_retries"].as_u64().unwrap() == 0 {
            assert!(result.is_err(), "{}", case["name"]);
            assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        } else {
            result.unwrap();
            assert_eq!(provider.calls.load(Ordering::SeqCst), 2, "{}", case["name"]);
        }
        assert_eq!(agent.repair_missing_tool_outputs(), 0);
    }
}

#[tokio::test]
async fn provider_retry_delay_preserves_turn_and_remains_cancellable() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);
    let provider = Arc::new(super::super::recovery_fixtures::FixtureProvider::new(
        &json!({
            "partial": "",
            "error": "HTTP 429 rate limit exceeded\n\"retry_after_seconds\":3600"
        }),
    ));
    let mut agent = Agent::new(provider.clone(), crate::tool::Registry::empty());
    let cancel = agent.graceful_shutdown.clone();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut turn = Box::pin(agent.run_once_streaming_mpsc(
        "Continue the existing task",
        Vec::new(),
        None,
        sender,
    ));
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                _ = &mut turn => panic!("turn ended instead of waiting for the provider retry delay"),
                event = receiver.recv() => {
                    if let Some(ServerEvent::StatusDetail { detail }) = &event
                        && detail.contains("waiting 3s before automatically resuming")
                    {
                        cancel.fire();
                        break turn.await;
                    }
                }
            }
        }
    })
    .await
    .expect("retry delay must be announced and cancellation must stay responsive");
    assert!(result.unwrap_err().is::<super::super::TurnInterrupted>());
}

#[test]
fn stream_open_deadline_outlasts_single_provider_waits() {
    // Defaults: header 600s, effort-scaled idle up to 1200s. The open
    // budget must exceed either single wait by a wide margin so queued
    // admission-gate work is not killed, while still bounding a wedge.
    let deadline =
        compute_stream_open_deadline(Duration::from_secs(600), Duration::from_secs(1200));
    assert_eq!(deadline, Duration::from_secs(5400));
    assert!(deadline > Duration::from_secs(1200));
}

#[derive(Clone)]
struct SignedToolProvider {
    calls: Arc<AtomicUsize>,
    batch: &'static [(&'static str, Option<&'static str>)],
}

fn tool_signatures(blocks: &[ContentBlock]) -> impl Iterator<Item = (&str, Option<&str>)> {
    blocks.iter().filter_map(|block| match block {
        ContentBlock::ToolUse {
            id,
            thought_signature,
            ..
        } => Some((id.as_str(), thought_signature.as_deref())),
        _ => None,
    })
}

#[async_trait::async_trait]
impl crate::alphacode_app_core::provider::Provider for SignedToolProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
        if self.calls.fetch_add(1, Ordering::SeqCst) > 0 {
            let replayed: Vec<_> = messages
                .iter()
                .filter(|message| message.role == Role::Assistant)
                .flat_map(|message| tool_signatures(&message.content))
                .collect();
            assert_eq!(replayed, self.batch, "follow-up request");
            return Ok(Box::pin(tokio_stream::iter([
                Ok(StreamEvent::TextDelta("Fixture data.".into())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("stop".into()),
                }),
            ])));
        }

        let mut events = Vec::new();
        for &(id, signature) in self.batch {
            events.push(StreamEvent::ToolUseStart {
                id: id.into(),
                name: "read".into(),
            });
            events.push(StreamEvent::ToolInputDelta(json!({"path": id}).to_string()));
            events.push(StreamEvent::ToolUseEnd);
            if let Some(signature) = signature {
                events.push(StreamEvent::ToolUseSignature(signature.into()));
            }
        }
        // Parallel calls can finish out of order. Results must not move signatures.
        for &(id, _) in self.batch.iter().rev() {
            events.push(StreamEvent::ToolResult {
                tool_use_id: id.into(),
                content: "fixture data".into(),
                is_error: false,
            });
        }
        events.push(StreamEvent::MessageEnd {
            stop_reason: Some("tool_use".into()),
        });
        Ok(Box::pin(tokio_stream::iter(events.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "signed-tool-test"
    }

    fn model(&self) -> String {
        "signed-tool-test-model".into()
    }

    fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
        Arc::new(self.clone())
    }
}

#[tokio::test]
async fn streaming_preserves_tool_signatures_in_history_and_follow_up() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    const BATCHES: &[&[(&str, Option<&str>)]] = &[
        &[("a", Some("sig-a"))],
        &[("a", None)],
        &[("a", Some("sig-a")), ("b", Some("sig-b"))],
        &[("a", Some("sig-a")), ("b", None)],
    ];
    for &batch in BATCHES {
        let provider = Arc::new(SignedToolProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            batch,
        });
        let mut agent = Agent::new(provider.clone(), crate::tool::Registry::empty());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        agent
            .run_once_streaming_mpsc("Summarize the files.", Vec::new(), None, sender)
            .await
            .unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
        let stored: Vec<_> = agent
            .messages()
            .iter()
            .filter(|message| message.role == Role::Assistant)
            .flat_map(|message| tool_signatures(&message.content))
            .collect();
        assert_eq!(stored, batch, "stored assistant history");
    }
}

#[tokio::test]
async fn headless_capture_replays_signed_and_unsigned_tool_calls() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().unwrap();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    let provider = Arc::new(SignedToolProvider {
        calls: Arc::new(AtomicUsize::new(0)),
        batch: &[("a", Some("sig-a")), ("b", None), ("c", Some("sig-c"))],
    });
    let mut agent = Agent::new(provider.clone(), crate::tool::Registry::empty());
    agent
        .run_once_capture("Summarize the files.")
        .await
        .unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
}

/// A provider that emits one (invalid, against the empty registry) tool
/// call on every iteration and never stops on its own.
#[derive(Clone)]
struct EndlessToolCallProvider {
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl crate::alphacode_app_core::provider::Provider for EndlessToolCallProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::pin(tokio_stream::iter([
            Ok(StreamEvent::ToolUseStart {
                id: format!("call-{call}"),
                name: "read".to_string(),
            }),
            Ok(StreamEvent::ToolInputDelta("{}".to_string())),
            Ok(StreamEvent::ToolUseEnd),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("tool_use".to_string()),
            }),
        ])))
    }

    fn name(&self) -> &str {
        "endless-tool-test"
    }

    fn model(&self) -> String {
        "endless-tool-test-model".to_string()
    }

    fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
        Arc::new(self.clone())
    }
}

/// Parity gate for the shared termination bounds: the streaming loop
/// must stop at the same iteration cap as the headless loop and label
/// the stop PARTIAL, instead of counting iterations only for auto-save
/// while a tool-emitting task runs without an internal stop.
#[tokio::test]
async fn streaming_turn_stops_at_shared_iteration_cap_with_partial_label() {
    let _env_lock = crate::storage::lock_test_env();
    let temp_home = tempfile::tempdir().expect("temporary AlphaCode home");
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
    let _restore_home = RestoreAlphacodeHome(previous_home);

    let provider = Arc::new(EndlessToolCallProvider {
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let mut agent = Agent::new(
        provider.clone(),
        crate::alphacode_app_core::tool::Registry::empty(),
    );
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();

    agent
        .run_once_streaming_mpsc("keep going", Vec::new(), None, event_tx)
        .await
        .expect("capped turn should end cleanly, not error");

    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        super::super::turn_loops::termination::MAX_TURN_ITERATIONS as usize,
        "streaming loop must make exactly the shared cap of provider calls"
    );
    let partial = agent.session.messages.iter().rev().find_map(|message| {
        message.content.iter().find_map(|block| match block {
            ContentBlock::Text { text, .. } if text.starts_with("PARTIAL —") => {
                Some(text.clone())
            }
            _ => None,
        })
    });
    let partial = partial.expect("cap stop must be labelled PARTIAL in history");
    assert!(
        partial.contains("iteration limit"),
        "partial label must name the cap: {partial}"
    );
}
