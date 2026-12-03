use super::*;

fn route(
    model: &str,
    provider: &str,
    api_method: &str,
    available: bool,
    cost_micros: Option<u64>,
) -> crate::alphacode_provider_core::ModelRoute {
    let cheapness = cost_micros.map(|micros| crate::provider::RouteCheapnessEstimate {
        billing_kind: crate::provider::RouteBillingKind::Metered,
        source: crate::provider::RouteCostSource::PublicApiPricing,
        confidence: crate::provider::RouteCostConfidence::High,
        monthly_price_micros: None,
        input_price_per_mtok_micros: None,
        output_price_per_mtok_micros: None,
        cache_read_price_per_mtok_micros: None,
        included_requests_per_month: None,
        reference_input_tokens: 0,
        reference_output_tokens: 0,
        estimated_reference_cost_micros: Some(micros),
        note: None,
    });
    crate::alphacode_provider_core::ModelRoute {
        model: model.to_string(),
        provider: provider.to_string(),
        api_method: api_method.to_string(),
        available,
        detail: String::new(),
        cheapness,
    }
}

fn catalog() -> Vec<crate::alphacode_provider_core::ModelRoute> {
    vec![
        route(
            "claude-sonnet-4",
            "Anthropic",
            "claude-api",
            true,
            Some(400),
        ),
        route(
            "claude-sonnet-4",
            "Anthropic",
            "claude-oauth",
            true,
            Some(900),
        ),
        route("gpt-5", "OpenAI", "openai-api", true, Some(250)),
    ]
}

#[test]
fn outage_errors_are_transport_only() {
    assert!(is_transport_outage_error(&anyhow::anyhow!(
        "Connection closed before receiving response"
    )));
    assert!(is_transport_outage_error(&anyhow::anyhow!(
        "Failed to get plan status: Connection refused (os error 111)"
    )));
    assert!(is_transport_outage_error(&anyhow::Error::from(
        std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset by peer")
    )));
    // Application-level failures must NOT be treated as outages: the
    // driver should surface them, not wait them out.
    assert!(!is_transport_outage_error(&anyhow::anyhow!(
        "Swarm member limit reached"
    )));
    assert!(!is_transport_outage_error(&anyhow::anyhow!(
        "No runnable unassigned tasks"
    )));
}

#[test]
fn outage_backoff_grows_and_caps() {
    assert_eq!(outage_backoff_delay(1).as_secs(), 2);
    assert_eq!(outage_backoff_delay(2).as_secs(), 5);
    assert_eq!(outage_backoff_delay(3).as_secs(), 10);
    assert_eq!(outage_backoff_delay(4).as_secs(), 15);
    assert_eq!(outage_backoff_delay(5).as_secs(), 30);
    assert_eq!(outage_backoff_delay(99).as_secs(), 30);
}

#[test]
fn failover_classification_matches_route_problems_only() {
    assert_eq!(
        node_failover_class("task failed: Anthropic API error (401 Unauthorized)"),
        Some(NodeFailoverClass::Credential)
    );
    assert_eq!(
        node_failover_class("429 Too Many Requests: rate limit exceeded"),
        Some(NodeFailoverClass::RateLimit)
    );
    assert_eq!(
        node_failover_class("provider unavailable"),
        Some(NodeFailoverClass::ProviderUnavailable)
    );
    assert_eq!(
        node_failover_class("context length exceeded for this model"),
        Some(NodeFailoverClass::RequestSize)
    );
    // Task-level failures are not route problems and must stay failed.
    assert_eq!(
        node_failover_class("test assertion failed: expected 3, got 4"),
        None
    );
    assert_eq!(node_failover_class("worker panicked in tool handler"), None);
    // The preflight context guard is a local sizing problem the agent
    // compacts away itself; failing over would resend the same payload.
    assert_eq!(
        node_failover_class(
            "OpenAI-compatible request exceeds context\n  context_window: 8192 tokens"
        ),
        None
    );
}

#[test]
fn rate_limit_backoff_grows_with_attempts() {
    assert_eq!(rate_limit_failover_backoff(0).as_secs(), 5);
    assert_eq!(rate_limit_failover_backoff(1).as_secs(), 15);
    assert_eq!(rate_limit_failover_backoff(2).as_secs(), 30);
    assert_eq!(rate_limit_failover_backoff(7).as_secs(), 30);
}

#[test]
fn failover_tracker_enforces_budgets() {
    let mut tracker = NodeFailoverTracker::default();
    assert!(tracker.can_attempt("n1"));
    tracker.record_attempt("n1", "openai-api:gpt-5", "e1".to_string());
    tracker.record_attempt("n1", "claude-api:claude-sonnet-4", "e2".to_string());
    // Per-node budget (2) is exhausted even though the run budget is not.
    assert!(!tracker.can_attempt("n1"));
    assert!(tracker.can_attempt("n2"));
    assert_eq!(tracker.attempts_for("n1"), 2);
    assert!(tracker.tried_routes_for("n1").contains("openai-api:gpt-5"));
    assert!(tracker.report().contains("Automatic failovers (2)"));
}

#[test]
fn failover_route_pick_skips_failed_identity_then_uses_auto() {
    let routes = catalog();
    // Unknown failed method on Anthropic: the picker conservatively
    // skips every same-model Anthropic route and hops providers.
    let pick = pick_failover_route(
        &routes,
        Some("claude-sonnet-4"),
        Some("Anthropic"),
        &HashSet::new(),
        false,
    )
    .expect("a route");
    assert_eq!(pick.model, "gpt-5");

    // With the cross-provider route already tried for this node, the
    // auto pick takes the cheapest untried route instead.
    let tried = HashSet::from(["openai-api:gpt-5".to_string()]);
    let pick = pick_failover_route(
        &routes,
        Some("claude-sonnet-4"),
        Some("Anthropic"),
        &tried,
        false,
    )
    .expect("a route");
    assert_eq!(pick.routable_id(), "claude-api:claude-sonnet-4");

    // Everything tried -> no pick (the node stays failed).
    let tried_all = HashSet::from([
        "openai-api:gpt-5".to_string(),
        "claude-api:claude-sonnet-4".to_string(),
        "claude-oauth:claude-sonnet-4".to_string(),
    ]);
    assert!(
        pick_failover_route(
            &routes,
            Some("claude-sonnet-4"),
            Some("Anthropic"),
            &tried_all,
            true
        )
        .is_none()
    );
}
