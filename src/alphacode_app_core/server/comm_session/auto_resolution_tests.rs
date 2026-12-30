use super::*;

fn route(
    model: &str,
    provider: &str,
    api_method: &str,
    available: bool,
    cost_micros: Option<u64>,
) -> crate::alphacode_provider_core::ModelRoute {
    let cheapness =
        cost_micros.map(
            |micros| crate::alphacode_provider_core::RouteCheapnessEstimate {
                billing_kind: crate::alphacode_provider_core::RouteBillingKind::Metered,
                source: crate::alphacode_provider_core::RouteCostSource::PublicApiPricing,
                confidence: crate::alphacode_provider_core::RouteCostConfidence::High,
                monthly_price_micros: None,
                input_price_per_mtok_micros: None,
                output_price_per_mtok_micros: None,
                cache_read_price_per_mtok_micros: None,
                included_requests_per_month: None,
                reference_input_tokens: 0,
                reference_output_tokens: 0,
                estimated_reference_cost_micros: Some(micros),
                note: None,
            },
        );
    crate::alphacode_provider_core::ModelRoute {
        model: model.to_string(),
        provider: provider.to_string(),
        api_method: api_method.to_string(),
        available,
        detail: String::new(),
        cheapness,
    }
}

fn coordinator() -> CoordinatorSpawnIdentity {
    CoordinatorSpawnIdentity {
        model: Some("claude-opus-4".to_string()),
        provider_key: Some("claude-oauth".to_string()),
        route_api_method: Some("claude-oauth".to_string()),
        is_canary: false,
    }
}

#[test]
fn auto_sentinel_is_case_and_whitespace_insensitive() {
    assert!(is_auto_sentinel("auto"));
    assert!(is_auto_sentinel(" Auto "));
    assert!(is_auto_sentinel("AUTO"));
    assert!(!is_auto_sentinel("automatic"));
    assert!(!is_auto_sentinel("inherit"));
    assert!(!is_auto_sentinel("gpt-5"));
}

#[test]
fn auto_selection_picks_cheapest_available_route() {
    let routes = vec![
        route(
            "claude-opus-4",
            "Anthropic",
            "claude-oauth",
            true,
            Some(900),
        ),
        route("gpt-5", "OpenAI", "openai-api", true, Some(250)),
        route(
            "claude-sonnet-4",
            "Anthropic",
            "claude-api",
            false,
            Some(100),
        ),
    ];
    let (selection, routable_id, reason) =
        auto_spawn_selection(&routes, &coordinator()).expect("a selection");
    // The cheapest *available* route wins; the unavailable 100-micro
    // route is never picked.
    assert_eq!(routable_id, "openai-api:gpt-5");
    assert_eq!(selection.model.as_deref(), Some("gpt-5"));
    assert!(reason.contains("cheapest available route"), "{reason}");
}

#[test]
fn auto_selection_returns_none_without_available_routes() {
    let routes = vec![route("gpt-5", "OpenAI", "openai-api", false, Some(100))];
    assert!(auto_spawn_selection(&routes, &coordinator()).is_none());
    assert!(auto_spawn_selection(&[], &coordinator()).is_none());
}

#[test]
fn auto_selection_never_yields_literal_auto_model() {
    // Regression for the original defect: whatever the catalog holds, an
    // `auto` request must resolve to a concrete model or to nothing
    // (inheritance), never to a worker spawned on a model named "auto".
    let routes = vec![route("gpt-5", "OpenAI", "openai-oauth", true, None)];
    let (selection, routable_id, _) =
        auto_spawn_selection(&routes, &coordinator()).expect("a selection");
    assert_ne!(selection.model.as_deref(), Some("auto"));
    assert_ne!(routable_id, "auto");
}

#[test]
fn default_swarm_selection_uses_auto_without_a_model_pin() {
    // Mirrors the default chosen by spawn_swarm_agent: absent a config pin,
    // fan-out should select from the route catalog rather than inherit one
    // rate-limited coordinator model for every worker.
    let routes = vec![
        route(
            "claude-opus-4",
            "Anthropic",
            "claude-oauth",
            true,
            Some(900),
        ),
        route("gpt-5", "OpenAI", "openai-api", true, Some(250)),
    ];
    let (selection, routable_id, _) =
        auto_spawn_selection(&routes, &coordinator()).expect("available provider route");
    assert_eq!(routable_id, "openai-api:gpt-5");
    assert_eq!(selection.model.as_deref(), Some("gpt-5"));
    assert_ne!(selection.model, coordinator().model);
}

#[test]
fn auto_swarm_selection_uses_other_routes_before_reusing_a_live_route() {
    let routes = vec![
        route("gpt-5", "OpenAI", "openai-api", true, Some(100)),
        route(
            "claude-sonnet-4",
            "Anthropic",
            "claude-api",
            true,
            Some(200),
        ),
    ];
    let coordinator = coordinator();
    let in_use = HashSet::from(["gpt-5".to_string()]);

    let (selection, routable_id, _) =
        auto_spawn_selection_excluding(&routes, &coordinator, &in_use).expect("unused route");
    assert_eq!(routable_id, "claude-api:claude-sonnet-4");
    assert_eq!(selection.model.as_deref(), Some("claude-sonnet-4"));

    let all_in_use = HashSet::from(["gpt-5".to_string(), "claude-sonnet-4".to_string()]);
    let (_, routable_id, _) = auto_spawn_selection_excluding(&routes, &coordinator, &all_in_use)
        .expect("reuse when all routes are occupied");
    assert_eq!(routable_id, "openai-api:gpt-5");
}

#[test]
fn catalog_identity_matches_by_routable_id_then_model() {
    let routes = vec![
        route("gpt-5", "OpenAI", "openai-api", true, Some(250)),
        route(
            "claude-sonnet-4",
            "Anthropic",
            "claude-api",
            true,
            Some(400),
        ),
    ];
    let by_id = SwarmSpawnSelection {
        model: Some("claude-api:claude-sonnet-4".to_string()),
        provider_key: None,
        route_api_method: None,
    };
    let (model, provider, method) = catalog_identity_for_selection(&routes, &by_id);
    assert_eq!(
        (model.as_str(), provider.as_str(), method.as_str()),
        ("claude-sonnet-4", "Anthropic", "claude-api")
    );
    let unknown = SwarmSpawnSelection {
        model: Some("not-in-catalog".to_string()),
        provider_key: None,
        route_api_method: None,
    };
    let (model, provider, method) = catalog_identity_for_selection(&routes, &unknown);
    assert_eq!(
        (model.as_str(), provider.as_str(), method.as_str()),
        ("not-in-catalog", "", "")
    );
}

fn admission_member(session_id: &str, swarm_id: &str, report_back_to: Option<&str>) -> SwarmMember {
    let (event_tx, _rx) = mpsc::unbounded_channel();
    SwarmMember {
        session_id: session_id.to_string(),
        event_tx,
        event_txs: HashMap::new(),
        working_dir: None,
        swarm_id: Some(swarm_id.to_string()),
        swarm_enabled: true,
        status: "ready".to_string(),
        detail: None,
        task_label: None,
        friendly_name: None,
        report_back_to_session_id: report_back_to.map(str::to_string),
        latest_completion_report: None,
        role: "agent".to_string(),
        joined_at: Instant::now(),
        last_status_change: Instant::now(),
        is_headless: report_back_to.is_some(),
        output_tail: None,
        todo_progress: None,
        todo_items: Vec::new(),
        runtime: Default::default(),
    }
}

#[tokio::test]
async fn spawn_admission_enforces_live_agent_limit_for_every_path() {
    // Regression: assign_next prefer_spawn/spawn_if_needed called
    // spawn_swarm_agent directly and bypassed capacity entirely. The
    // choke-point check inside spawn_swarm_agent must refuse at the limit.
    let members = Arc::new(RwLock::new(HashMap::from([
        (
            "coord".to_string(),
            admission_member("coord", "swarm-1", None),
        ),
        (
            "worker-1".to_string(),
            admission_member("worker-1", "swarm-1", Some("coord")),
        ),
    ])));
    // Limit 1, one live spawned agent: refused.
    let error = spawn_admission_error("coord", "swarm-1", &members, 1).await;
    assert!(
        error
            .as_deref()
            .is_some_and(|message| message.contains("live-agent limit")),
        "expected live-agent limit refusal, got {error:?}"
    );
    // Limit 2: admitted.
    assert!(
        spawn_admission_error("coord", "swarm-1", &members, 2)
            .await
            .is_none()
    );
    // Unknown requester / wrong swarm: refused, never admitted.
    assert!(
        spawn_admission_error("ghost", "swarm-1", &members, 2)
            .await
            .is_some()
    );
    assert!(
        spawn_admission_error("coord", "other-swarm", &members, 2)
            .await
            .is_some()
    );
    // Non-root requester in a non-deep swarm: recursive gate refuses even
    // with capacity available.
    let error = spawn_admission_error("worker-1", "swarm-1", &members, 10).await;
    assert!(
        error
            .as_deref()
            .is_some_and(|message| message.contains("Recursive swarm spawning")),
        "expected recursive-spawn refusal, got {error:?}"
    );
}

#[test]
fn server_side_scope_inherit_installs_before_dispatch_and_never_widens() {
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let coord = format!("coord-scope-{suffix}");
    let worker = format!("worker-scope-{suffix}");
    let policy = crate::alphacode_security_core::ScopePolicy::from_lists(
        &["*.example.test".to_string()],
        &[],
        true,
        &[],
        0,
        0,
    );
    crate::tool::scope::set_session_scope(&coord, Some(policy));
    assert!(inherit_coordinator_scope_server_side(&coord, &worker));
    assert!(crate::tool::scope::session_scope_policy(&worker).is_some());
    // Coordinator with no policy installs nothing and clears nothing.
    let unscoped = format!("unscoped-{suffix}");
    assert!(!inherit_coordinator_scope_server_side(&unscoped, &worker));
    assert!(crate::tool::scope::session_scope_policy(&worker).is_some());
    crate::tool::scope::clear_session_scope(&coord);
    crate::tool::scope::clear_session_scope(&worker);
}
