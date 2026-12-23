use super::*;

#[test]
fn tool_is_named_todo() {
    assert_eq!(TodoTool::new().name(), "todo");
}

#[test]
fn schema_advertises_intent_and_todos() {
    let schema = TodoTool::new().parameters_schema();
    let props = schema
        .get("properties")
        .and_then(|v| v.as_object())
        .expect("todo schema should have properties");
    assert_eq!(props.len(), 4);
    assert!(props.contains_key("intent"));
    assert!(props.contains_key("todos"));
    assert!(props.contains_key("plan"));
    assert!(props.contains_key("goals"));
    assert!(
        props["todos"]["description"]
            .as_str()
            .unwrap_or_default()
            .contains("id, content, status, priority, and confidence")
    );

    let item = props["todos"]
        .get("items")
        .and_then(|v| v.as_object())
        .expect("todos should describe item objects");
    let required = item
        .get("required")
        .and_then(|v| v.as_array())
        .expect("todo item should advertise required fields");
    assert!(required.iter().any(|v| v == "confidence"));
    assert!(
        !required.iter().any(|v| v == "completion_confidence"),
        "completion_confidence must be optional in schema preflight and validated conditionally after status is known"
    );
    let item_props = item
        .get("properties")
        .and_then(|v| v.as_object())
        .expect("todo item should advertise properties");
    assert!(item_props.contains_key("confidence"));
    assert!(item_props.contains_key("completion_confidence"));
    assert_eq!(
        item_props["completion_confidence"]["type"],
        json!(["integer", "null"]),
        "completion_confidence must be nullable for non-completed items and an integer for completed items"
    );
    assert!(
        item_props["completion_confidence"]["description"]
            .as_str()
            .unwrap_or_default()
            .contains("Required on every completed item"),
        "the schema should state the completion-score requirement explicitly"
    );
    assert!(!item_props.contains_key("closed_feedback_loop"));
    // The description must define what the number means and forbid a stale
    // mid-range value; it must not leak the private pass threshold.
    let confidence = item_props["confidence"]["description"]
        .as_str()
        .expect("confidence description");
    assert!(confidence.contains("Probability"), "{confidence}");
    assert!(confidence.contains("evidence"), "{confidence}");
    assert!(
        !confidence.contains("96") && !confidence.contains("threshold"),
        "{confidence}"
    );

    let plan_props = props["plan"]
        .get("properties")
        .and_then(|v| v.as_object())
        .expect("plan should describe properties");
    assert!(plan_props.contains_key("user_intention"));
    assert!(plan_props.contains_key("understands_user_intent"));
    assert!(!plan_props.contains_key("alignment_score"));
    assert!(!plan_props.contains_key("user_intention_alignment"));
    assert_eq!(plan_props.len(), 2);
    assert!(
        props["plan"].get("required").is_none(),
        "partial plan updates retain omitted fields"
    );

    let goal_props = props["goals"]
        .get("items")
        .and_then(|v| v.get("properties"))
        .and_then(|v| v.as_object())
        .expect("goals should describe item objects");
    assert!(goal_props.contains_key("group"));
    assert!(goal_props.contains_key("closed_feedback_loop"));
    assert!(goal_props.contains_key("feedback_loop"));
    assert!(goal_props.contains_key("end_to_end_ownership"));
    // Intent lives on the plan, not per goal.
    assert!(!goal_props.contains_key("user_intention"));
    assert!(!goal_props.contains_key("alignment_score"));
    assert!(!goal_props.contains_key("objective"));
    assert_eq!(goal_props.len(), 4);

    let goal_required = props["goals"]["items"]["required"]
        .as_array()
        .expect("goals should advertise required fields");
    assert!(
        goal_required
            .iter()
            .any(|value| value == "closed_feedback_loop")
    );
    assert!(goal_required.iter().any(|value| value == "feedback_loop"));

    let alignment_description = plan_props["understands_user_intent"]
        .get("description")
        .and_then(Value::as_str)
        .expect("alignment score should describe representation coverage");
    assert!(alignment_description.contains("what the user actually wants"));
    assert!(alignment_description.contains("Score low when guessing"));
    // The detailed calibration rubric moved out of the always-on schema
    // into the gate continuation messages, which are paid only when a
    // write is rejected.
    // The gate message was rewritten to be shorter and to allow asking when
    // a consequential decision cannot be inferred, so this asserts the
    // concepts the *current* text must carry rather than its old wording.
    // A message that drops the requirement mapping entirely would still
    // fail here.
    for required_concept in [
        "Map required outcomes, constraints, scope, and success checks",
        "Resolve minor ambiguity from evidence",
        "ask only if a material decision cannot safely be inferred",
        "do not inflate assessments",
    ] {
        assert!(
            crate::todo::TODO_INTENT_UNDERSTANDING_CONTINUATION_MESSAGE.contains(required_concept),
            "intent gate message omitted {required_concept}"
        );
    }
    let feedback_description = goal_props["feedback_loop"]
        .get("description")
        .and_then(Value::as_str)
        .expect("feedback loop should describe requirement-to-check coverage");
    assert!(feedback_description.contains("requirement-to-check"));
    assert!(feedback_description.contains("explicit observation or check"));
    for required_concept in [
        "Map each material requirement to an observable check",
        "including non-testable requirements",
        "Do not treat a planned check as a passing result",
    ] {
        assert!(
            crate::todo::TODO_CLOSED_FEEDBACK_LOOP_CONTINUATION_MESSAGE.contains(required_concept),
            "feedback gate message omitted {required_concept}"
        );
    }
    assert!(
        !alignment_description
            .to_ascii_lowercase()
            .contains("threshold")
    );

    let ownership_description = goal_props["end_to_end_ownership"]
        .get("description")
        .and_then(Value::as_str)
        .expect("ownership should have a neutral description");
    assert!(ownership_description.contains("full intended user outcome"));
    assert!(ownership_description.contains("follow-through"));
    assert!(!ownership_description.contains("90"));
    assert!(
        !ownership_description
            .to_ascii_lowercase()
            .contains("threshold")
    );

    let loop_description = goal_props["closed_feedback_loop"]
        .get("description")
        .and_then(Value::as_str)
        .expect("closed feedback loop should describe the assessment neutrally");
    assert!(!loop_description.contains(&LOW_CLOSED_FEEDBACK_LOOP.to_string()));
    assert!(!loop_description.to_ascii_lowercase().contains("threshold"));

    let model_visible_schema = serde_json::to_string(&schema)
        .expect("todo schema should serialize")
        .to_ascii_lowercase();
    for disclosure in [
        "threshold",
        "quality gate",
        "internal quality check",
        "not jump",
        "test that passes",
        "isn't high enough",
    ] {
        assert!(
            !model_visible_schema.contains(disclosure),
            "model-visible todo schema disclosed calibration wording: {disclosure}"
        );
    }
    for domain_hint in [
        "visual quality",
        "screenshot",
        "browser",
        "viewport",
        "console error",
    ] {
        assert!(
            !model_visible_schema.contains(domain_hint),
            "model-visible todo schema biased visual-work feedback: {domain_hint}"
        );
    }
}

fn parse(input: Value) -> Result<TodoInput, serde_json::Error> {
    serde_json::from_value(normalize_todo_input(input))
}

#[test]
fn scores_above_one_hundred_cannot_bypass_quality_gates() {
    for input in [
        json!({"plan":{"understands_user_intent":101}}),
        json!({"goals":[{"closed_feedback_loop":255}]}),
        json!({"goals":[{"end_to_end_ownership":101}]}),
    ] {
        assert!(validate_input_scores(&parse(input).unwrap()).is_err());
    }
    let mut todos = parse(json!({"todos":[{"content":"task","confidence":101}]}))
        .unwrap()
        .todos
        .unwrap();
    assert!(validate_todo_items(&mut todos, true).is_err());
    todos[0].confidence = Some(100);
    validate_todo_items(&mut todos, true).unwrap();
}

#[test]
fn provider_active_status_aliases_are_canonicalized() {
    for status in [
        "active",
        " ACTIVE ",
        "in-progress",
        "in progress",
        "running",
        "started",
    ] {
        let mut todos =
            parse(json!({"todos":[{"id":"H1","content":"Investigate","status":status}]}))
                .unwrap()
                .todos
                .unwrap();
        validate_todo_items(&mut todos, true).unwrap();
        assert_eq!(todos[0].status, "in_progress");
    }
}

#[test]
fn unstarted_todo_status_aliases_are_pending() {
    for status in [
        "not_tried",
        "not_started",
        " NOT_STARTED ",
        "not-started",
        "not-tried",
        "not started",
        "not tried",
    ] {
        let mut todos =
            parse(json!({"todos":[{"id":"7","content":"Investigate","status":status}]}))
                .unwrap()
                .todos
                .unwrap();
        validate_todo_items(&mut todos, true).unwrap();
        assert_eq!(todos[0].status, "pending");
    }
}

#[test]
fn invalid_todo_identities_are_rejected_before_persistence() {
    let mut todos =
        parse(json!({"todos":[{"id":"same","content":"one"},{"id":" same ","content":"two"}]}))
            .unwrap()
            .todos
            .unwrap();
    assert!(validate_todo_items(&mut todos, true).is_err());
    todos.truncate(1);
    todos[0].status = " DONE ".to_string();
    todos[0].completion_confidence = Some(100);
    validate_todo_items(&mut todos, true).unwrap();
    assert_eq!(todos[0].status, "completed");
    todos[0].status = "made_up".to_string();
    assert!(validate_todo_items(&mut todos, true).is_err());
    todos[0].id.clear();
    assert!(validate_todo_items(&mut todos, true).is_err());
}

#[test]
fn completed_todos_require_completion_confidence() {
    let mut missing = parse(json!({"todos":[{
        "id":"done",
        "content":"ship",
        "status":"completed",
        "priority":"high",
        "confidence":80
    }]}))
    .unwrap()
    .todos
    .unwrap();
    let error = validate_todo_items(&mut missing, true)
        .expect_err("completed todo without completion_confidence must be rejected")
        .to_string();
    assert!(
        error.contains("done") && error.contains("completion_confidence"),
        "error should name the item and missing score: {error}"
    );

    // Empty/null completion scores deserialize to None and are rejected too.
    let mut null_score = parse(json!({"todos":[{
        "id":"done",
        "content":"ship",
        "status":"completed",
        "priority":"high",
        "confidence":80,
        "completion_confidence": null
    }]}))
    .unwrap()
    .todos
    .unwrap();
    assert!(validate_todo_items(&mut null_score, true).is_err());

    // Plan/goal-only callers inherit legacy stored completed items: they do
    // not enforce the requirement unless this write actually includes todos.
    validate_todo_items(&mut missing, false)
        .expect("stored completed items should not block plan/goal-only updates");

    missing[0].completion_confidence = Some(96);
    validate_todo_items(&mut missing, true).expect("completed item with a score is accepted");

    // Reopening clears a stale completion score.
    let mut reopened = parse(json!({"todos":[{
        "id":"p",
        "content":"work",
        "status":"in_progress",
        "priority":"high",
        "confidence":50,
        "completion_confidence":99
    }]}))
    .unwrap()
    .todos
    .unwrap();
    validate_todo_items(&mut reopened, true).unwrap();
    assert_eq!(reopened[0].completion_confidence, None);
}

#[test]
fn missing_completion_confidence_error_shows_exact_shape_and_example() {
    let mut todos = parse(json!({"todos":[{
        "id":"done","content":"ship it","status":"completed",
        "priority":"high","confidence":80
    }]}))
    .unwrap()
    .todos
    .unwrap();
    let error = validate_todo_items(&mut todos, true)
        .expect_err("missing completion_confidence must be rejected")
        .to_string();
    assert!(error.contains("Exact item shape"), "{error}");
    assert!(error.contains("\"id\":\"done\""), "{error}");
    assert!(error.contains("\"status\":\"completed\""), "{error}");
    assert!(error.contains("\"completion_confidence\":90"), "{error}");
    assert!(error.contains("replace 90"), "{error}");
}

#[test]
fn free_text_blocked_by_suggests_nearest_valid_id_with_shape() {
    let mut todos = parse(json!({"todos":[
        {"id":"recon-scan","content":"Run recon scan","status":"pending","priority":"high","confidence":50,"completion_confidence":null},
        {"id":"report","content":"Write report","status":"pending","priority":"medium","confidence":50,"completion_confidence":null,"blocked_by":["finish the recon scan first"]}
    ]}))
    .unwrap()
    .todos
    .unwrap();
    let error = validate_todo_items(&mut todos, true)
        .expect_err("free-text blocked_by must be rejected")
        .to_string();
    assert!(error.contains("Did you mean 'recon-scan'?"), "{error}");
    assert!(error.contains("not free text"), "{error}");
    assert!(
        error.contains("{\"blocked_by\": [\"recon-scan\"]}"),
        "{error}"
    );
    assert!(error.contains("Valid ids: [recon-scan, report]"), "{error}");
}

#[test]
fn nearest_todo_id_handles_typos_and_rejects_unrelated_text() {
    let candidates = vec![
        ("recon-scan".to_string(), "Run recon scan".to_string()),
        ("write-report".to_string(), "Write the report".to_string()),
    ];
    assert_eq!(
        nearest_todo_id("recon_scann", &candidates).as_deref(),
        Some("recon-scan")
    );
    assert_eq!(
        nearest_todo_id("the report writing", &candidates).as_deref(),
        Some("write-report")
    );
    assert_eq!(nearest_todo_id("deploy to production", &candidates), None);
    assert_eq!(nearest_todo_id("", &candidates), None);
}

#[test]
fn invalid_status_error_lists_valid_statuses_and_shape() {
    let mut todos = parse(json!({"todos":[{
        "id":"x","content":"work","status":"made_up","priority":"low","confidence":10
    }]}))
    .unwrap()
    .todos
    .unwrap();
    let error = validate_todo_items(&mut todos, true)
        .expect_err("invalid status must be rejected")
        .to_string();
    assert!(
        error.contains("pending, in_progress, completed, blocked, cancelled"),
        "{error}"
    );
    assert!(error.contains("Exact item shape"), "{error}");
}

#[test]
fn generated_ids_do_not_collide_with_titles_or_explicit_ids() {
    let input = json!({"todos": [
        {"content":"same"}, {"content":"same"},
        {"content":"explicit", "id":"same-2"},
        "مرحلة أولى", "مرحلة ثانية"
    ]});
    let todos = parse(input.clone()).unwrap().todos.unwrap();
    let ids: std::collections::HashSet<_> = todos.iter().map(|todo| &todo.id).collect();
    assert_eq!(ids.len(), todos.len());
    assert_eq!(todos[2].id, "same-2");
    assert_eq!(todos, parse(input).unwrap().todos.unwrap());
}

#[test]
fn accepts_stringified_todos_array() {
    let input = json!({
        "todos": "[{\"content\":\"a\",\"status\":\"pending\",\"priority\":\"high\",\"id\":\"1\",\"confidence\":90}]"
    });
    let parsed = parse(input).expect("stringified todos array should parse");
    let todos = parsed.todos.expect("todos present");
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].content, "a");
    assert_eq!(todos[0].confidence, Some(90));
}

#[test]
fn accepts_stringified_todo_items_and_string_confidence() {
    let input = json!({
        "todos": [
            "{\"content\":\"b\",\"status\":\"completed\",\"priority\":\"low\",\"id\":\"2\",\"confidence\":\"85\",\"completion_confidence\":\"95\"}",
            {"content": "c", "status": "pending", "priority": "high", "id": "3", "confidence": "70"}
        ]
    });
    let parsed = parse(input).expect("string-coerced items should parse");
    let todos = parsed.todos.expect("todos present");
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0].confidence, Some(85));
    assert_eq!(todos[0].completion_confidence, Some(95));
    assert_eq!(todos[1].confidence, Some(70));
}

#[test]
fn accepts_float_confidence_and_empty_string_as_none() {
    let input = json!({
        "todos": [
            {"content": "d", "status": "pending", "priority": "high", "id": "4", "confidence": 90.0, "completion_confidence": ""}
        ]
    });
    let parsed = parse(input).expect("float confidence should parse");
    let todos = parsed.todos.expect("todos present");
    assert_eq!(todos[0].confidence, Some(90));
    assert_eq!(todos[0].completion_confidence, None);
}

#[test]
fn empty_string_todos_means_read() {
    let parsed = parse(json!({"todos": ""})).expect("empty string should parse");
    assert!(parsed.todos.is_none());
}

#[test]
fn native_input_still_parses() {
    let input = json!({
        "todos": [
            {"content": "e", "status": "pending", "priority": "high", "id": "5", "confidence": 80}
        ]
    });
    let parsed = parse(input).expect("native input should parse");
    assert_eq!(parsed.todos.expect("todos present")[0].confidence, Some(80));
}

#[test]
fn accepts_goals_and_plan_including_string_coercion() {
    let input = json!({
        "plan": {"user_intention": "make repository search feel instant", "understands_user_intent": "97"},
        "goals": [
            {"group": "optimize grep", "closed_feedback_loop": "95", "feedback_loop": "run the grep benchmark and compare p50"},
            {"closed_feedback_loop": 20}
        ]
    });
    let parsed = parse(input).expect("goals and plan should parse");
    let plan = parsed.plan.expect("plan present");
    assert_eq!(plan.understands_user_intent, Some(97));
    assert_eq!(
        plan.user_intention.as_deref(),
        Some("make repository search feel instant")
    );
    let goals = parsed.goals.expect("goals present");
    assert_eq!(goals[0].closed_feedback_loop, Some(95));
    assert_eq!(
        goals[0].feedback_loop.as_deref(),
        Some("run the grep benchmark and compare p50")
    );
    // Runtime parsing remains backward-compatible with stored or older
    // provider payloads even though the advertised schema requires the field.
    assert_eq!(goals[1].feedback_loop, None);
    assert_eq!(goals[1].group, None);
}

#[test]
fn stringified_plan_object_is_accepted() {
    let parsed = parse(json!({
        "plan": "{\"user_intention\":\"ship it\",\"understands_user_intent\":\"96\"}"
    }))
    .expect("stringified plan should parse");
    let plan = parsed.plan.expect("plan present");
    assert_eq!(plan.user_intention.as_deref(), Some("ship it"));
    assert_eq!(plan.understands_user_intent, Some(96));
}

#[test]
fn plain_text_plan_is_treated_as_user_intention() {
    let parsed = parse(json!({
        "plan": "Set up hunt plan for Rootstock critical vulnerability hunt"
    }))
    .expect("plain text plan should parse");
    let plan = parsed.plan.expect("plan present");
    assert_eq!(
        plan.user_intention.as_deref(),
        Some("Set up hunt plan for Rootstock critical vulnerability hunt")
    );
    assert!(plan.understands_user_intent.is_none());
}

#[test]
fn stringified_json_string_plan_is_unwrapped_as_user_intention() {
    let parsed = parse(json!({
        "plan": "\"reference live behavior of the protocol\""
    }))
    .expect("stringified JSON string plan should parse");
    let plan = parsed.plan.expect("plan present");
    assert_eq!(
        plan.user_intention.as_deref(),
        Some("reference live behavior of the protocol")
    );
}

#[test]
fn stringified_number_plan_is_treated_as_intent_score() {
    let parsed = parse(json!({
        "plan": "42"
    }))
    .expect("stringified number plan should parse");
    let plan = parsed.plan.expect("plan present");
    assert_eq!(plan.understands_user_intent, Some(42));
    assert!(plan.user_intention.is_none());
}

#[test]
fn entire_input_as_stringified_json_is_unwrapped() {
    let input_str = serde_json::to_string(&json!({
        "todos": [
            {"content": "f", "status": "pending", "priority": "high", "id": "6", "confidence": 75}
        ]
    }))
    .expect("serialize");
    let parsed = parse(json!(input_str)).expect("stringified entire input should parse");
    let todos = parsed.todos.expect("todos present");
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].confidence, Some(75));
}

#[test]
fn accepts_legacy_plan_alignment_key_but_serializes_the_new_name() {
    let parsed = parse(json!({
        "plan": {"user_intention_alignment": "97"}
    }))
    .expect("legacy alignment key should remain readable");
    let plan = parsed.plan.expect("plan present");
    assert_eq!(plan.understands_user_intent, Some(97));

    let serialized = serde_json::to_value(plan).expect("plan should serialize");
    assert_eq!(serialized["understands_user_intent"], 97);
    assert!(serialized.get("user_intention_alignment").is_none());

    let legacy_field: TodoPlanField = serde_json::from_str("\"user_intention_alignment\"")
        .expect("legacy plan-change field should deserialize");
    assert_eq!(legacy_field, TodoPlanField::UnderstandsUserIntent);
    assert_eq!(
        serde_json::to_string(&legacy_field).expect("plan field should serialize"),
        "\"understands_user_intent\""
    );
}

fn goal(group: Option<&str>, score: u8) -> TodoGoal {
    TodoGoal {
        group: group.map(str::to_string),
        closed_feedback_loop: Some(score),
        ..Default::default()
    }
}

/// A plan whose intent assessment clears the private gate, so goal-level
/// tests observe only closed feedback loop behavior.
fn aligned_plan() -> TodoPlan {
    TodoPlan {
        user_intention: Some("understood".to_string()),
        understands_user_intent: Some(100),
        understands_user_intent_history: vec![100],
    }
}

#[test]
fn merge_goals_retains_unmentioned_goals() {
    let stored = vec![goal(Some("a"), 20), goal(Some("b"), 90)];
    // Rewrite goal 'a', leave 'b' alone.
    let merged = merge_goals(&stored, Some(vec![goal(Some(" a "), 30)]));
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].group.as_deref(), Some("a"));
    assert_eq!(merged[0].closed_feedback_loop, Some(30));
    assert_eq!(merged[1].group.as_deref(), Some("b"));
    // No incoming goals: stored goals unchanged.
    assert_eq!(merge_goals(&stored, None).len(), 2);
}

#[test]
fn merge_plan_retains_stored_intent_when_update_omits_fields() {
    let stored = TodoPlan {
        user_intention: Some("make search feel instant".to_string()),
        understands_user_intent: Some(60),
        understands_user_intent_history: vec![60],
    };

    let merged = merge_plan(
        &stored,
        Some(TodoPlan {
            user_intention: None,
            understands_user_intent: Some(95),
            ..Default::default()
        }),
    );
    assert_eq!(
        merged.user_intention.as_deref(),
        Some("make search feel instant")
    );
    assert_eq!(merged.understands_user_intent, Some(95));

    // An omitted plan leaves the stored assessment untouched.
    assert_eq!(merge_plan(&stored, None), stored);
}

#[test]
fn plan_change_reports_only_updated_intent_fields() {
    let before = aligned_plan();
    let after = TodoPlan {
        user_intention: Some("understood better".to_string()),
        ..before.clone()
    };

    let change = plan_change(&before, &after).expect("intent change should be reported");
    assert_eq!(change.fields, vec![TodoPlanField::UserIntention]);
    assert_eq!(change.before.as_ref(), Some(&before));
    assert_eq!(change.after.as_ref(), Some(&after));
    assert!(plan_change(&before, &before).is_none());
}

fn open_todo(group: Option<&str>) -> TodoItem {
    TodoItem {
        id: "t1".to_string(),
        content: "work".to_string(),
        status: "in_progress".to_string(),
        priority: "high".to_string(),
        group: group.map(str::to_string),
        ..Default::default()
    }
}

#[test]
fn ownership_gate_output_preserves_the_saved_todo_card() {
    let todos = vec![open_todo(Some("ship"))];
    let plan = aligned_plan();
    let goals = vec![goal(Some("ship"), 96)];
    let output = build_todo_output(
        todos.clone(),
        plan.clone(),
        goals.clone(),
        None,
        None,
        [TODO_OWNERSHIP_CONTINUATION_MESSAGE.to_string()],
    )
    .expect("ownership gate should produce a structured todo result");

    assert_eq!(output.title.as_deref(), Some("1 todos"));
    assert!(output.output.starts_with('['));
    assert!(output.output.contains("\"status\":\"in_progress\""));
    assert!(output.output.contains(TODO_OWNERSHIP_CONTINUATION_MESSAGE));
    assert_eq!(
        output.metadata,
        Some(json!({"todos": todos, "plan": plan, "goals": goals, "todo_list_written": false}))
    );
}

fn test_ctx(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: session_id.to_string(),
        tool_call_id: "call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    }
}

/// A todo-only write that completes a group must not be rejected by stale
/// stored goals with low ownership. The ownership gate should only apply
/// when the model is explicitly sending goals in the same write.
#[tokio::test]
async fn todo_only_write_with_stale_low_ownership_goals_is_not_rejected() {
    let _guard = crate::storage::lock_test_env();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", dir.path());
    let session = "ownership-gate-stale";

    // First write: set up a group with low ownership.
    let output = TodoTool::new()
        .execute(
            json!({
                "todos": [{
                    "content": "implement feature",
                    "status": "in_progress",
                    "priority": "high",
                    "id": "feat",
                    "group": "ship",
                    "confidence": 80,
                }],
                "goals": [{
                    "group": "ship",
                    "closed_feedback_loop": 70,
                    "feedback_loop": "run tests",
                    "end_to_end_ownership": 50,
                }],
            }),
            test_ctx(session),
        )
        .await
        .expect("first write should succeed");
    assert!(
        !output.output.contains(TODO_OWNERSHIP_CONTINUATION_MESSAGE),
        "first write with in_progress todo must not be gated: {}",
        output.output
    );

    // Second write: complete the todo WITHOUT sending goals.
    // The stored goal has low ownership (50), but since goals are not
    // being updated, the ownership gate must not reject the write.
    let output = TodoTool::new()
        .execute(
            json!({
                "todos": [{
                    "content": "implement feature",
                    "status": "completed",
                    "priority": "high",
                    "id": "feat",
                    "group": "ship",
                    "confidence": 80,
                    "completion_confidence": 95,
                }],
            }),
            test_ctx(session),
        )
        .await
        .expect("todo-only write should succeed");
    assert!(
        !output.output.contains(TODO_OWNERSHIP_CONTINUATION_MESSAGE),
        "todo-only write must not be rejected by stale stored goals: {}",
        output.output
    );
    assert!(
        output.output.contains("\"status\":\"completed\""),
        "the completed todo should be in the output: {}",
        output.output
    );

    assert_eq!(output.metadata.as_ref().unwrap()["todo_list_written"], true);
    let read = TodoTool
        .execute(json!({}), test_ctx(session))
        .await
        .unwrap();
    assert_eq!(read.metadata.as_ref().unwrap()["todo_list_written"], false);

    // Verify the todo was actually saved as completed.
    let todos = load_todos(session).expect("load todos");
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].status, "completed");

    match previous_home {
        Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
        None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
    }
}

/// When goals ARE sent with a todo write, the ownership gate must still
/// enforce the threshold.
#[tokio::test]
async fn ownership_gate_still_blocks_when_goals_are_sent() {
    let _guard = crate::storage::lock_test_env();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", dir.path());
    let session = "ownership-gate-active";

    // Complete a todo AND send a goal with low ownership.
    let output = TodoTool::new()
        .execute(
            json!({
                "todos": [{
                    "content": "implement feature",
                    "status": "completed",
                    "priority": "high",
                    "id": "feat",
                    "group": "ship",
                    "confidence": 80,
                    "completion_confidence": 95,
                }],
                "goals": [{
                    "group": "ship",
                    "closed_feedback_loop": 70,
                    "feedback_loop": "run tests",
                    "end_to_end_ownership": 50,
                }],
            }),
            test_ctx(session),
        )
        .await
        .expect("write should succeed");
    assert!(
        output.output.contains(TODO_OWNERSHIP_CONTINUATION_MESSAGE),
        "ownership gate must reject when goals are sent with low ownership: {}",
        output.output
    );

    assert_eq!(
        output.metadata.as_ref().unwrap()["todo_list_written"],
        false
    );
    // The todo should NOT have been saved (write was rejected).
    let todos = load_todos(session).expect("load todos");
    assert!(
        todos.is_empty() || todos.iter().all(|t| t.status != "completed"),
        "rejected write must not persist completed todos"
    );

    match previous_home {
        Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
        None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
    }
}

/// End-to-end through the real tool, which is what the model actually sees.
/// A first plan write with honestly-moderate scores must come back clean:
/// this is the exact case that previously returned two nudges and spent the
/// turn re-justifying the plan instead of doing the work.
#[tokio::test]
async fn a_moderate_first_write_returns_no_continuation_and_records_instead() {
    let _guard = crate::storage::lock_test_env();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", dir.path());
    let session = "gate-deferral-execute";

    let output = TodoTool::new()
        .execute(
            json!({
                "todos": [{
                    "content": "make utf16 transcode faster",
                    "status": "in_progress",
                    "priority": "high",
                    "id": "opt",
                    "group": "speed",
                    "confidence": 70,
                }],
                "plan": {
                    "user_intention": "beat the baseline",
                    "understands_user_intent": 82,
                },
                "goals": [{
                    "group": "speed",
                    "closed_feedback_loop": 80,
                    "feedback_loop": "run ./grade and read the score",
                }],
            }),
            test_ctx(session),
        )
        .await
        .expect("todo write should succeed");

    assert!(
        !output
            .output
            .contains(TODO_INTENT_UNDERSTANDING_CONTINUATION_MESSAGE),
        "a moderate first write must not be interrupted: {}",
        output.output
    );
    assert!(
        !output
            .output
            .to_ascii_lowercase()
            .contains("not high enough"),
        "no gate text should reach the model mid-turn: {}",
        output.output
    );

    // The points were recorded for the turn-end digest instead.
    let observations = crate::todo::load_gate_observations(session).expect("observations");
    assert_eq!(observations.len(), 2);

    // Histories are accumulating, which is what the digest reasons over.
    let plan = load_plan(session).expect("plan");
    assert_eq!(plan.understands_user_intent_history, vec![82]);
    let goals = load_goals(session).expect("goals");
    assert_eq!(goals[0].closed_feedback_loop_history, vec![80]);

    // Second write at a higher score: still silent, history grows, and the
    // digest now has the trajectory available.
    let output = TodoTool::new()
        .execute(
            json!({"plan": {"understands_user_intent": 97}}),
            test_ctx(session),
        )
        .await
        .expect("second write should succeed");
    assert!(
        !output
            .output
            .to_ascii_lowercase()
            .contains("not high enough")
    );
    let plan = load_plan(session).expect("plan");
    assert_eq!(plan.understands_user_intent_history, vec![82, 97]);

    // The climb does not erase the point. The turn began without solid
    // understanding, so the work done before it settled still needs a
    // re-check; the wording just reflects that it settled late.
    let observations = crate::todo::load_gate_observations(session).expect("observations");
    let goals = load_goals(session).expect("goals");
    let digest = crate::todo::build_gate_digest(&observations, &plan, &goals)
        .expect("both recorded points should be surfaced");
    // A late climb is worded "improved late": the final score passes, so
    // claiming the turn "started without understanding" would contradict
    // the assessment it is asking the model to trust.
    assert!(
        digest.contains("the intent assessment improved late"),
        "digest was: {digest}"
    );

    match previous_home {
        Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
        None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
    }
}

#[test]
fn goal_changes_include_only_updated_quality_fields() {
    let before = TodoGoal {
        group: Some("search".to_string()),
        closed_feedback_loop: Some(90),
        feedback_loop: Some("Run one benchmark".to_string()),
        end_to_end_ownership: None,
        ..Default::default()
    };
    let after = TodoGoal {
        closed_feedback_loop: Some(98),
        feedback_loop: Some("Run five benchmarks and compare p50".to_string()),
        ..before.clone()
    };

    let changes = goal_changes(std::slice::from_ref(&before), std::slice::from_ref(&after));

    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].before.as_ref(), Some(&before));
    assert_eq!(changes[0].after.as_ref(), Some(&after));
    assert_eq!(
        changes[0].fields,
        vec![
            TodoGoalField::ClosedFeedbackLoop,
            TodoGoalField::FeedbackLoop,
        ]
    );
}

/// The core behavior change: a low score records an observation for the
/// turn-end digest instead of interrupting the write, and repeated writes
/// do not re-interrupt.
#[test]
fn low_open_goal_records_an_observation_without_interrupting() {
    let todos = vec![open_todo(Some("design"))];
    let plan = aligned_plan();
    let goals = vec![goal(Some("design"), 95), goal(Some("perf"), 96)];
    let (observations, nudges) = record_reframe_observations(&plan, &goals, &todos, &[]);

    assert!(
        nudges.is_empty(),
        "a low closed feedback loop score must not interrupt the write"
    );
    assert_eq!(
        observations,
        vec![GateObservation {
            kind: GateObservationKind::ClosedFeedbackLoop,
            group: Some("design".to_string()),
            score: Some(95),
        }]
    );
    // A subsequent write still records, still does not interrupt.
    let (again, nudges) = record_reframe_observations(&plan, &goals, &todos, &[]);
    assert_eq!(again, observations);
    assert!(nudges.is_empty());
}

#[test]
fn low_intent_is_plan_level_and_independent_of_goals() {
    let todos = vec![open_todo(Some("coverage"))];
    let plan = TodoPlan {
        user_intention: Some("partially understood".to_string()),
        understands_user_intent: Some(95),
        understands_user_intent_history: vec![95],
    };
    let (observations, nudges) =
        record_reframe_observations(&plan, &[goal(Some("coverage"), 96)], &todos, &[]);

    assert_eq!(
        observations,
        vec![GateObservation {
            kind: GateObservationKind::IntentUnderstanding,
            group: None,
            score: Some(95),
        }]
    );
    // 95 is below threshold but nowhere near severe, so exploration is
    // given the chance to resolve it rather than being interrupted.
    assert!(nudges.is_empty());
}

/// The single retained immediate nudge: the agent's first plan write says it
/// does not understand the task at all, and a whole turn of wrong work
/// cannot be undone at turn end.
#[test]
fn severely_low_first_intent_still_nudges_immediately() {
    let todos = vec![open_todo(None)];
    let plan = TodoPlan {
        user_intention: Some("guessing".to_string()),
        understands_user_intent: Some(40),
        understands_user_intent_history: vec![40],
    };
    let (_, nudges) = record_reframe_observations(&plan, &[], &todos, &[]);
    assert_eq!(nudges, vec![TODO_INTENT_UNDERSTANDING_CONTINUATION_MESSAGE]);
    assert!(!nudges[0].contains("40"));
    assert!(!nudges[0].to_ascii_lowercase().contains("threshold"));

    // Once the plan has a history, the same severe score is deferred to the
    // digest rather than nudged again on every write.
    let later = TodoPlan {
        understands_user_intent_history: vec![40, 41],
        ..plan
    };
    let (_, nudges) = record_reframe_observations(&later, &[], &todos, &[]);
    assert!(nudges.is_empty());
}

/// Work that was already complete before this write is grandfathered: the
/// turn cannot go back and improve a loop over work it did not do.
#[test]
fn work_already_closed_before_this_write_records_nothing() {
    let mut done = open_todo(None);
    done.status = "completed".to_string();
    let already = vec![done.clone()];
    let (observations, nudges) =
        record_reframe_observations(&TodoPlan::default(), &[goal(None, 10)], &already, &already);
    assert!(observations.is_empty());
    assert!(nudges.is_empty());
}

/// A group created and finished in one write must still be observed. This is
/// where a weak feedback loop hides best: declare it done in one step and no
/// "still open" check ever sees it.
#[test]
fn a_group_closed_by_this_write_is_still_observed() {
    let mut done = open_todo(Some("one shot"));
    done.status = "completed".to_string();
    let (observations, nudges) =
        record_reframe_observations(&aligned_plan(), &[goal(Some("one shot"), 40)], &[done], &[]);
    assert!(nudges.is_empty());
    assert_eq!(
        observations,
        vec![GateObservation {
            kind: GateObservationKind::ClosedFeedbackLoop,
            group: Some("one shot".to_string()),
            score: Some(40),
        }]
    );
}

#[test]
fn both_weak_links_are_recorded_independently() {
    let todos = vec![open_todo(Some("coverage"))];
    let plan = TodoPlan {
        user_intention: Some("partially understood".to_string()),
        understands_user_intent: Some(95),
        understands_user_intent_history: vec![95],
    };
    let (observations, _) =
        record_reframe_observations(&plan, &[goal(Some("coverage"), 95)], &todos, &[]);
    assert_eq!(
        observations
            .iter()
            .map(|observation| observation.kind)
            .collect::<Vec<_>>(),
        vec![
            GateObservationKind::IntentUnderstanding,
            GateObservationKind::ClosedFeedbackLoop,
        ]
    );
}

#[test]
fn missing_quality_scores_still_record_observations() {
    let todos = vec![open_todo(Some("coverage"))];
    let mut goal = goal(Some("coverage"), 96);
    goal.closed_feedback_loop = None;

    let (observations, _) = record_reframe_observations(&TodoPlan::default(), &[goal], &todos, &[]);
    assert_eq!(
        observations
            .iter()
            .map(|observation| observation.kind)
            .collect::<Vec<_>>(),
        vec![
            GateObservationKind::IntentUnderstanding,
            GateObservationKind::ClosedFeedbackLoop,
        ]
    );
}

/// Groups already complete before this write are grandfathered, so a
/// long-lived session does not re-flag work from previous turns.
#[test]
fn observations_skip_goals_closed_in_an_earlier_write() {
    let mut done = open_todo(Some("legacy"));
    done.status = "completed".to_string();
    let already = vec![done];
    let goals = vec![goal(Some("legacy"), 10)];
    let (observations, _) =
        record_reframe_observations(&aligned_plan(), &goals, &already, &already);
    assert!(observations.is_empty());
}

#[test]
fn observations_cover_the_ungrouped_implicit_goal() {
    let todos = vec![open_todo(None)];
    let goals = vec![goal(None, 15)];
    let (observations, _) = record_reframe_observations(&aligned_plan(), &goals, &todos, &[]);
    assert_eq!(
        observations,
        vec![GateObservation {
            kind: GateObservationKind::ClosedFeedbackLoop,
            group: None,
            score: Some(15),
        }]
    );
}

/// Tool-owned histories are the substrate the turn-end digest reasons over,
/// so a model-supplied trail must not be able to fabricate a climb.
#[test]
fn plan_and_goal_score_histories_are_tool_maintained() {
    let stored = TodoPlan {
        user_intention: Some("ship it".to_string()),
        understands_user_intent: Some(70),
        understands_user_intent_history: vec![70],
    };
    let merged = merge_plan(
        &stored,
        Some(TodoPlan {
            understands_user_intent: Some(88),
            // Forged trail: discarded in favor of the stored one.
            understands_user_intent_history: vec![1, 2, 3],
            ..Default::default()
        }),
    );
    assert_eq!(merged.understands_user_intent_history, vec![70, 88]);
    assert_eq!(merged.user_intention.as_deref(), Some("ship it"));

    // Re-sending the same score does not manufacture an extra step.
    let merged = merge_plan(
        &merged,
        Some(TodoPlan {
            understands_user_intent: Some(88),
            ..Default::default()
        }),
    );
    assert_eq!(merged.understands_user_intent_history, vec![70, 88]);

    let stored_goals = merge_goals(&[], Some(vec![goal(Some("perf"), 60)]));
    assert_eq!(stored_goals[0].closed_feedback_loop_history, vec![60]);
    let merged_goals = merge_goals(&stored_goals, Some(vec![goal(Some("perf"), 91)]));
    assert_eq!(merged_goals[0].closed_feedback_loop_history, vec![60, 91]);
}

#[test]
fn plan_and_goal_histories_seed_from_stored_scores() {
    let stored_plan = TodoPlan {
        understands_user_intent: Some(70),
        understands_user_intent_history: Vec::new(),
        ..Default::default()
    };
    let merged_plan = merge_plan(
        &stored_plan,
        Some(TodoPlan {
            understands_user_intent: Some(88),
            ..Default::default()
        }),
    );
    assert_eq!(merged_plan.understands_user_intent_history, vec![70, 88]);

    let stored_goal = TodoGoal {
        group: Some("perf".to_string()),
        closed_feedback_loop: Some(60),
        closed_feedback_loop_history: Vec::new(),
        end_to_end_ownership: Some(50),
        end_to_end_ownership_history: Vec::new(),
        ..Default::default()
    };
    let merged_goals = merge_goals(
        std::slice::from_ref(&stored_goal),
        Some(vec![TodoGoal {
            group: Some("perf".to_string()),
            closed_feedback_loop: Some(97),
            end_to_end_ownership: Some(96),
            ..Default::default()
        }]),
    );
    assert_eq!(merged_goals[0].closed_feedback_loop_history, vec![60, 97]);
    assert_eq!(merged_goals[0].end_to_end_ownership_history, vec![50, 96]);

    // Omitting fields inherits legacy scores without duplicating the seed.
    let merged_goals = merge_goals(
        std::slice::from_ref(&stored_goal),
        Some(vec![TodoGoal {
            group: Some("perf".to_string()),
            ..Default::default()
        }]),
    );
    assert_eq!(merged_goals[0].closed_feedback_loop_history, vec![60]);
    assert_eq!(merged_goals[0].end_to_end_ownership_history, vec![50]);
}

/// A write that revises one assessment must not erase the others, or the
/// digest would read a stale `None` and re-raise a resolved point.
#[test]
fn omitted_goal_fields_inherit_the_stored_assessment() {
    let stored = merge_goals(
        &[],
        Some(vec![TodoGoal {
            group: Some("perf".to_string()),
            closed_feedback_loop: Some(97),
            feedback_loop: Some("cargo bench".to_string()),
            end_to_end_ownership: Some(96),
            ..Default::default()
        }]),
    );
    let merged = merge_goals(
        &stored,
        Some(vec![TodoGoal {
            group: Some("perf".to_string()),
            ..Default::default()
        }]),
    );
    assert_eq!(merged[0].closed_feedback_loop, Some(97));
    assert_eq!(merged[0].feedback_loop.as_deref(), Some("cargo bench"));
    assert_eq!(merged[0].end_to_end_ownership, Some(96));
}

#[test]
fn plain_string_todos_salvaged_as_single_pending_item() {
    // Providers sometimes send a bare task description instead of an
    // array of objects. Salvage it rather than failing the write.
    let parsed = parse(json!({"todos": "not json at all"})).expect("plain string salvaged");
    let todos = parsed.todos.expect("todos present");
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].content, "not json at all");
    assert_eq!(todos[0].status, "pending");
}

#[test]
fn single_object_todos_wrapped_in_array() {
    let parsed = parse(json!({"todos": {"content": "a", "status": "pending"}}))
        .expect("single object wrapped");
    let todos = parsed.todos.expect("todos present");
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].priority, "medium");
    assert!(!todos[0].id.is_empty());
}

#[test]
fn plain_string_items_salvaged_and_empties_dropped() {
    let parsed = parse(json!({"todos": ["write tests", "  ", "{\"content\":\"b\"}"]}))
        .expect("string items salvaged");
    let todos = parsed.todos.expect("todos present");
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0].content, "write tests");
    assert_eq!(todos[0].status, "pending");
    assert_eq!(todos[1].content, "b");
}

#[test]
fn single_object_goals_wrapped_and_junk_goals_dropped() {
    let parsed =
        parse(json!({"goals": {"closed_feedback_loop": 80}})).expect("single goal object wrapped");
    assert_eq!(parsed.goals.expect("goals present").len(), 1);
    let parsed = parse(json!({"goals": "just some text"})).expect("junk goals dropped");
    assert!(parsed.goals.is_none());
}

/// Sessions and model calls written before the rename carry
/// `hill_climbability`. Those must keep loading, or resuming an old session
/// silently drops its goal assessments and re-raises resolved gate points.
#[test]
fn pre_rename_hill_climbability_keys_still_load() {
    let goal: crate::todo::TodoGoal = serde_json::from_value(json!({
        "group": "optimize grep",
        "hill_climbability": 91,
        "hill_climbability_history": [70, 91],
        "feedback_loop": "cargo bench grep"
    }))
    .expect("the pre-rename key must still deserialize");
    assert_eq!(goal.closed_feedback_loop, Some(91));
    assert_eq!(goal.closed_feedback_loop_history, vec![70, 91]);

    let goals = parse(json!({
        "goals": [{"group": "optimize grep", "hill_climbability": "88", "feedback_loop": "bench"}]
    }))
    .expect("a pre-rename tool call must still parse")
    .goals
    .expect("goals should be present");
    assert_eq!(goals[0].closed_feedback_loop, Some(88));
}

#[test]
fn model_supplied_plan_and_goal_histories_are_stripped_and_aliases_canonicalized() {
    let parsed = parse(json!({
        "plan": {
            "user_intention": "ship",
            "alignment_score": "97",
            "user_intention_alignment": "not-a-score",
            "understands_user_intent_history": "malformed"
        },
        "goals": [{
            "group": "perf",
            "hill_climbability": "95",
            "hill_climbability_history": "malformed",
            "closed_feedback_loop_history": {"bad": true},
            "end_to_end_ownership": 91.0,
            "end_to_end_ownership_history": "malformed"
        }]
    }))
    .expect("malformed model-supplied histories must be stripped before deserialization");

    let plan = parsed.plan.expect("plan present");
    assert_eq!(plan.understands_user_intent, Some(97));
    assert!(plan.understands_user_intent_history.is_empty());

    let goals = parsed.goals.expect("goals present");
    assert_eq!(goals[0].closed_feedback_loop, Some(95));
    assert_eq!(goals[0].end_to_end_ownership, Some(91));
    assert!(goals[0].closed_feedback_loop_history.is_empty());
    assert!(goals[0].end_to_end_ownership_history.is_empty());

    // Canonical keys win over duplicate legacy aliases instead of triggering
    // serde's duplicate-field error.
    let parsed = parse(json!({
        "plan": {
            "understands_user_intent": 90,
            "alignment_score": "junk"
        },
        "goals": [{
            "group": "perf",
            "closed_feedback_loop": 92,
            "hill_climbability": "junk"
        }],
        "todos": [{
            "id": "t1",
            "content": "work",
            "status": "pending",
            "priority": "high",
            "confidence": 80,
            "confidence_history": "malformed"
        }]
    }))
    .expect("canonical scores should win over aliases and forged histories");
    assert_eq!(parsed.plan.expect("plan").understands_user_intent, Some(90));
    assert_eq!(
        parsed.goals.expect("goals")[0].closed_feedback_loop,
        Some(92)
    );
    assert!(
        parsed.todos.expect("todos")[0]
            .confidence_history
            .is_empty()
    );
}

fn history_todo(id: &str, confidence: Option<u8>, history: Vec<u8>) -> TodoItem {
    TodoItem {
        id: id.to_string(),
        content: format!("todo {id}"),
        status: "in_progress".to_string(),
        priority: "high".to_string(),
        confidence,
        confidence_history: history,
        ..Default::default()
    }
}

#[test]
fn confidence_history_appends_changes_and_skips_repeats() {
    let previous = vec![history_todo("1", Some(75), vec![75])];
    // Same confidence again: no new entry.
    let mut incoming = vec![history_todo("1", Some(75), Vec::new())];
    merge_confidence_history(&previous, &mut incoming);
    assert_eq!(incoming[0].confidence_history, vec![75]);
    // Raised confidence: appended.
    let mut incoming = vec![history_todo("1", Some(90), Vec::new())];
    merge_confidence_history(&previous, &mut incoming);
    assert_eq!(incoming[0].confidence_history, vec![75, 90]);
}

#[test]
fn confidence_history_records_completion_confidence() {
    let previous = vec![history_todo("1", Some(75), vec![75])];
    let mut done = history_todo("1", Some(100), Vec::new());
    done.status = "completed".to_string();
    done.completion_confidence = Some(100);
    let mut incoming = vec![done];
    merge_confidence_history(&previous, &mut incoming);
    // 75 (planning) -> 100 (final bulk stamp): the spike stays visible.
    assert_eq!(incoming[0].confidence_history, vec![75, 100]);
}

#[test]
fn completion_write_contributes_only_one_final_confidence_observation() {
    let previous = vec![history_todo("1", Some(70), vec![70])];
    let mut done = history_todo("1", Some(90), Vec::new());
    done.status = "completed".to_string();
    done.completion_confidence = Some(100);

    let mut incoming = vec![done];
    merge_confidence_history(&previous, &mut incoming);

    assert_eq!(incoming[0].confidence_history, vec![70, 100]);
}

#[test]
fn confidence_history_seeds_legacy_todos_before_completion() {
    let previous = vec![history_todo("1", Some(70), Vec::new())];
    let mut done = history_todo("1", Some(90), Vec::new());
    done.status = "completed".to_string();
    done.completion_confidence = Some(100);

    let mut incoming = vec![done];
    merge_confidence_history(&previous, &mut incoming);

    assert_eq!(incoming[0].confidence_history, vec![70, 100]);
}

#[test]
fn confidence_history_ignores_model_supplied_history_for_new_todos() {
    let mut incoming = vec![history_todo("9", Some(80), vec![1, 2, 3])];
    merge_confidence_history(&[], &mut incoming);
    assert_eq!(incoming[0].confidence_history, vec![80]);
}

#[test]
fn completed_todo_without_completion_score_does_not_record_planning_confidence() {
    let previous = vec![history_todo("1", Some(75), vec![75])];
    let mut done = history_todo("1", Some(90), Vec::new());
    done.status = "completed".to_string();
    done.completion_confidence = None;

    let mut incoming = vec![done];
    merge_confidence_history(&previous, &mut incoming);

    assert_eq!(
        incoming[0].confidence_history,
        vec![75],
        "planning confidence must not be recorded as a completion observation"
    );
}

#[tokio::test]
async fn todo_write_requires_completed_score_but_plan_only_keeps_legacy_todos() {
    let _guard = crate::storage::lock_test_env();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", dir.path());
    let session = "legacy-completed-todo";

    let legacy = TodoItem {
        id: "legacy".to_string(),
        content: "already finished before completion_confidence existed".to_string(),
        status: "completed".to_string(),
        priority: "high".to_string(),
        confidence: Some(80),
        completion_confidence: None,
        ..Default::default()
    };
    save_todos(session, std::slice::from_ref(&legacy)).expect("seed legacy todo");

    // Plan/goal-only update inherits the legacy completed item and must work.
    TodoTool::new()
        .execute(
            json!({"plan":{"user_intention":"continue","understands_user_intent":95}}),
            test_ctx(session),
        )
        .await
        .expect("plan-only update must not be blocked by a stored legacy item");
    let stored_todos = load_todos(session).expect("load todos");
    assert_eq!(stored_todos[0].status, "completed");
    assert_eq!(
        load_plan(session)
            .expect("load plan")
            .user_intention
            .as_deref(),
        Some("continue")
    );

    // A todo write claiming completion without a completion score is rejected
    // and leaves storage untouched.
    let error = TodoTool::new()
        .execute(
            json!({"todos":[{
                "id":"legacy",
                "content":"already finished before completion_confidence existed",
                "status":"completed",
                "priority":"high",
                "confidence":80
            }]}),
            test_ctx(session),
        )
        .await
        .expect_err("completed todo without completion_confidence must fail")
        .to_string();
    assert!(
        error.contains("legacy") && error.contains("completion_confidence"),
        "unexpected error: {error}"
    );
    assert_eq!(
        load_todos(session).expect("load todos")[0].completion_confidence,
        None
    );

    match previous_home {
        Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
        None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
    }
}

#[test]
fn parallel_start_ahead_of_prerequisite_warns_instead_of_blocking() {
    // Regression: "Todo 't2' cannot be in_progress while prerequisite
    // 't1' is not completed" hard-blocked parallel workstreams.
    let mut todos = parse(json!({"todos":[
        {"id":"t1","content":"first","status":"pending","priority":"high","confidence":50,"completion_confidence":null},
        {"id":"t2","content":"parallel","status":"in_progress","priority":"high","confidence":50,"completion_confidence":null,"blocked_by":["t1"]}
    ]}))
    .unwrap()
    .todos
    .unwrap();
    let warnings = validate_todo_items(&mut todos, true).expect("parallel start is allowed");
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains("parallel work allowed"),
        "{}",
        warnings[0]
    );
    assert_eq!(todos[1].status, "in_progress");
    assert_eq!(todos[1].blocked_by, vec!["t1".to_string()]);
}

#[test]
fn completing_ahead_of_prerequisite_names_exact_fixes() {
    let mut todos = parse(json!({"todos":[
        {"id":"t1","content":"first","status":"pending","priority":"high","confidence":50,"completion_confidence":null},
        {"id":"t2","content":"second","status":"completed","priority":"high","confidence":90,"completion_confidence":90,"blocked_by":["t1"]}
    ]}))
    .unwrap()
    .todos
    .unwrap();
    let error = validate_todo_items(&mut todos, true)
        .expect_err("completing ahead of an open prerequisite is refused")
        .to_string();
    assert!(error.contains("complete 't1' first"), "{error}");
    assert!(
        error.contains("remove 't1' from 't2' blocked_by"),
        "{error}"
    );
    assert!(error.contains("in_progress"), "{error}");
}

#[test]
fn cancelled_prerequisite_satisfies_dependency() {
    let mut todos = parse(json!({"todos":[
        {"id":"t1","content":"dropped","status":"cancelled","priority":"high","confidence":50,"completion_confidence":null},
        {"id":"t2","content":"second","status":"in_progress","priority":"high","confidence":50,"completion_confidence":null,"blocked_by":["t1"]}
    ]}))
    .unwrap()
    .todos
    .unwrap();
    let warnings = validate_todo_items(&mut todos, true).expect("cancelled prerequisite satisfies");
    assert!(warnings[0].contains("cancelled"), "{}", warnings[0]);
    assert!(
        todos[1].blocked_by.is_empty(),
        "satisfied dependency pruned"
    );
}

#[test]
fn dependency_cycle_and_self_dependency_are_refused() {
    let mut cyclic = parse(json!({"todos":[
        {"id":"a","content":"a","status":"pending","priority":"low","confidence":10,"completion_confidence":null,"blocked_by":["b"]},
        {"id":"b","content":"b","status":"pending","priority":"low","confidence":10,"completion_confidence":null,"blocked_by":["a"]}
    ]}))
    .unwrap()
    .todos
    .unwrap();
    assert!(validate_todo_items(&mut cyclic, true).is_err());
    let mut selfish = parse(json!({"todos":[
        {"id":"a","content":"a","status":"pending","priority":"low","confidence":10,"completion_confidence":null,"blocked_by":["a"]}
    ]}))
    .unwrap()
    .todos
    .unwrap();
    assert!(validate_todo_items(&mut selfish, true).is_err());
}
