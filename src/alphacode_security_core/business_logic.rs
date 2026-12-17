//! Business-logic invariant engine.
//!
//! Generic scanners miss business-logic flaws because the flaw is not a
//! malformed input — it is a *valid* request that violates a rule about how the
//! product may be used. The rule has to be reconstructed from the surface
//! before it can be tested, and the test has to name the observation that
//! settles it. This module does both, deterministically:
//!
//! * [`invariants_for_surface`] reads an observed endpoint (path, body,
//!   parameters) and returns the invariants that surface makes testable — e.g.
//!   "price comes from the server", "a coupon applies once", "inventory cannot
//!   go negative".
//! * [`Invariant::plan`] turns one invariant into an ordered test plan: the
//!   probes to send, the benign control each is diffed against, and the stop
//!   condition that ends the test.
//!
//! Each invariant is a *falsifiable assertion*, never a claim that the flaw
//! exists. A plan that produces no differential is a negative result and is
//! recorded as one. Gating (scope, pacing, state-change limits) stays in the
//! probe layer; this module only decides what to ask and how to tell the answer
//! from noise.
//!
//! The catalog is keyed to products rather than to a single target, so it
//! transfers: the same "refund at most once" assertion applies to any checkout
//! surface that exposes a refund operation.

use serde::{Deserialize, Serialize};

/// Category of business rule an invariant belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogicFamily {
    /// Server-side pricing: the client must not dictate the amount charged.
    Pricing,
    /// Quantity / unit handling: negative, zero, fractional, or huge counts.
    Quantity,
    /// One-time benefits: coupons, vouchers, credits, referral bonuses.
    Entitlement,
    /// Workflow ordering: a step may not run before its prerequisite.
    WorkflowOrder,
    /// State machine: a transition the current state does not permit.
    StateTransition,
    /// Rate and throughput limits applied to a security-relevant action.
    RateLimit,
    /// Identity / role decisions taken from client-supplied fields.
    TrustBoundary,
}

impl LogicFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pricing => "pricing",
            Self::Quantity => "quantity",
            Self::Entitlement => "entitlement",
            Self::WorkflowOrder => "workflow_order",
            Self::StateTransition => "state_transition",
            Self::RateLimit => "rate_limit",
            Self::TrustBoundary => "trust_boundary",
        }
    }

    /// Ids in the curated bypass catalog ([`super::bypass::CATALOG`]) that this
    /// family implements. Empty when the family is tested through a dedicated
    /// playbook rather than a catalogued bypass technique. Every returned id
    /// resolves through [`super::bypass::find`] (asserted in tests).
    pub fn catalog_ids(self) -> &'static [&'static str] {
        match self {
            Self::Pricing => &["price_manipulation"],
            Self::Quantity => &["quantity_manipulation"],
            Self::Entitlement => &["coupon_reuse"],
            Self::WorkflowOrder => &["workflow_skip"],
            Self::StateTransition => &["state_transition_bypass"],
            Self::RateLimit | Self::TrustBoundary => &[],
        }
    }

    /// The skill reference that teaches this family.
    pub fn skill_hint(self) -> &'static str {
        match self {
            Self::RateLimit => "hunt-anti-automation",
            Self::TrustBoundary => "hunt-privilege-escalation",
            _ => "hunt-business-logic",
        }
    }
}

/// One testable business rule inferred from an observed surface.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BusinessInvariant {
    /// Stable id (also a human summary key).
    pub id: &'static str,
    pub family: LogicFamily,
    /// The rule as an assertion about the product.
    pub statement: &'static str,
    /// What a violation looks like: the observation that settles the test.
    pub oracle: &'static str,
    /// The value(s) that, sent as a valid request, would violate the rule.
    pub violating_values: &'static [&'static str],
    /// Lowercase tokens that, appearing in an observed surface, make this
    /// invariant applicable.
    triggers: &'static [&'static str],
    /// Relative risk if the invariant is broken (0.0–1.0), for ordering.
    pub impact: f32,
}

impl BusinessInvariant {
    /// Whether an observed surface makes this invariant testable.
    pub fn applies_to(&self, haystack: &str) -> bool {
        let lower = haystack.to_lowercase();
        self.triggers.iter().any(|trigger| lower.contains(trigger))
    }

    /// Build the ordered probe set for this invariant against a live surface.
    ///
    /// `surface` is the request the invariant is tested on; `parameter` is the
    /// field the violating values are written into. The plan pairs every probe
    /// with the surface as its benign control and names the stop condition.
    pub fn plan(&self, surface: &str, parameter: &str) -> InvariantPlan {
        let probes = self
            .violating_values
            .iter()
            .map(|value| InvariantProbe {
                // The probe is recorded as a field substitution the executor
                // applies; it never fabricates a whole request, so the live
                // method, auth and headers come from the observed surface.
                parameter: parameter.to_string(),
                value: (*value).to_string(),
                rationale: self.oracle,
            })
            .collect();
        InvariantPlan {
            invariant_id: self.id,
            family: self.family,
            surface: surface.to_string(),
            benign_control: surface.to_string(),
            probes,
            stop_condition: self.oracle,
            impact: self.impact,
        }
    }
}

/// One field substitution to send while testing an invariant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InvariantProbe {
    pub parameter: String,
    pub value: String,
    pub rationale: &'static str,
}

/// The ordered, bounded test for one invariant.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InvariantPlan {
    pub invariant_id: &'static str,
    pub family: LogicFamily,
    /// The observed request every probe is diffed against.
    pub surface: String,
    /// The un-mutated request; a difference here is not a violation.
    pub benign_control: String,
    pub probes: Vec<InvariantProbe>,
    /// The observation that ends the test, whether it fires or not.
    pub stop_condition: &'static str,
    pub impact: f32,
}

impl InvariantPlan {
    /// One-line rendering for reports and worklists.
    pub fn one_line(&self) -> String {
        format!(
            "{} [{}]: {} probe(s) on {} — stop when {}",
            self.invariant_id,
            self.family.as_str(),
            self.probes.len(),
            self.surface,
            self.stop_condition,
        )
    }
}

/// The catalog. Deterministic; [`invariants_for_surface`] filters it.
pub const CATALOG: &[BusinessInvariant] = &[
    BusinessInvariant {
        id: "server_side_price",
        family: LogicFamily::Pricing,
        statement: "The amount charged is computed from the server's own catalog, never from a client-supplied price field.",
        oracle: "the order total (or a subsequent order-detail read) differs from the server-catalog amount",
        violating_values: &["0", "-1", "0.01", "1"],
        triggers: &[
            "price", "amount", "total", "subtotal", "cost", "checkout", "cart", "payment",
        ],
        impact: 0.9,
    },
    BusinessInvariant {
        id: "quantity_bounds",
        family: LogicFamily::Quantity,
        statement: "Quantity is validated to a permitted range and cannot be negative, zero, fractional or unbounded.",
        oracle: "the accepted quantity is outside the permitted range, or a negative quantity credits the account",
        violating_values: &["-1", "0", "0.0000001", "999999999"],
        triggers: &[
            "quantity",
            "qty",
            "count",
            "units",
            "seats",
            "inventory",
            "stock",
        ],
        impact: 0.7,
    },
    BusinessInvariant {
        id: "coupon_single_use",
        family: LogicFamily::Entitlement,
        statement: "A single-use entitlement (coupon, voucher, credit, referral) is consumed at most once per eligible subject.",
        oracle: "the benefit is applied twice (or across two owned subjects) with no server-side rejection",
        violating_values: &["__replay__", "__cross_subject__"],
        triggers: &[
            "coupon", "promo", "voucher", "discount", "referral", "credit", "redeem", "gift",
        ],
        impact: 0.8,
    },
    BusinessInvariant {
        id: "workflow_order",
        family: LogicFamily::WorkflowOrder,
        statement: "A later workflow step refuses to run until its server-checked prerequisite step has completed.",
        oracle: "the later step completes without the prerequisite having a server-recorded completed state",
        violating_values: &["__skip_prerequisite__"],
        triggers: &[
            "checkout",
            "confirm",
            "complete",
            "finalize",
            "verify",
            "onboarding",
            "signup",
            "activate",
        ],
        impact: 0.8,
    },
    BusinessInvariant {
        id: "state_transition_guard",
        family: LogicFamily::StateTransition,
        statement: "A state transition is re-evaluated against the server's current state, not a client-supplied state field.",
        oracle: "a transition the current state forbids succeeds (repeat refund, re-redeem, self-promotion)",
        violating_values: &["__repeat_transition__", "__forbidden_transition__"],
        triggers: &[
            "refund",
            "cancel",
            "status",
            "state",
            "role",
            "upgrade",
            "downgrade",
            "promote",
            "approve",
        ],
        impact: 0.85,
    },
    BusinessInvariant {
        id: "rate_limit_security_action",
        family: LogicFamily::RateLimit,
        statement: "A security-relevant action (OTP verify, password reset, invite) enforces a server-side attempt limit.",
        oracle: "the action accepts attempts beyond the declared limit without lockout or backoff",
        violating_values: &["__repeat_n__"],
        triggers: &[
            "otp", "verify", "reset", "forgot", "invite", "login", "code", "token",
        ],
        impact: 0.75,
    },
    BusinessInvariant {
        id: "client_trust_boundary",
        family: LogicFamily::TrustBoundary,
        statement: "Authorization fields (role, tenant_id, is_admin, plan) are derived server-side and ignored when client-supplied.",
        oracle: "the response or subsequent access reflects the client-supplied privileged value",
        violating_values: &["\"admin\"", "\"owner\"", "true", "0"],
        triggers: &[
            "role",
            "tenant",
            "admin",
            "plan",
            "tier",
            "permission",
            "scope",
            "org",
        ],
        impact: 0.9,
    },
];

/// Look an invariant up by id.
pub fn find(id: &str) -> Option<&'static BusinessInvariant> {
    CATALOG.iter().find(|invariant| invariant.id == id)
}

/// Every invariant the observed surface makes testable, highest-impact first.
///
/// `haystack` is any combination of path, body and parameter names; matching is
/// case-insensitive and substring-based so a field named `unitPrice` triggers
/// [`LogicFamily::Pricing`] the same as `price`.
pub fn invariants_for_surface(haystack: &str) -> Vec<&'static BusinessInvariant> {
    let mut matched: Vec<&'static BusinessInvariant> = CATALOG
        .iter()
        .filter(|invariant| invariant.applies_to(haystack))
        .collect();
    matched.sort_by(|a, b| {
        b.impact
            .partial_cmp(&a.impact)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(b.id))
    });
    matched
}

/// Build a full plan set for a surface, one plan per applicable invariant.
pub fn plans_for_surface(
    haystack: &str,
    surface: &str,
    parameter_for: impl Fn(&BusinessInvariant) -> String,
) -> Vec<InvariantPlan> {
    invariants_for_surface(haystack)
        .into_iter()
        .map(|invariant| invariant.plan(surface, &parameter_for(invariant)))
        .collect()
}

/// Compact one-line rendering of a plan set for a worklist.
pub fn render_plans(plans: &[InvariantPlan]) -> Vec<String> {
    plans.iter().map(InvariantPlan::one_line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_ids_always_resolve_to_real_techniques() {
        for family in [
            LogicFamily::Pricing,
            LogicFamily::Quantity,
            LogicFamily::Entitlement,
            LogicFamily::WorkflowOrder,
            LogicFamily::StateTransition,
        ] {
            for id in family.catalog_ids() {
                assert!(
                    super::super::bypass::find(id).is_some(),
                    "family {family:?} names catalog id {id:?} that does not exist"
                );
            }
        }
    }

    #[test]
    fn catalog_ids_are_unique_and_findable() {
        let ids: std::collections::HashSet<&str> = CATALOG.iter().map(|i| i.id).collect();
        assert_eq!(ids.len(), CATALOG.len());
        assert!(find("server_side_price").is_some());
        assert!(find("no-such-invariant").is_none());
        for invariant in CATALOG {
            assert!(!invariant.statement.is_empty());
            assert!(!invariant.violating_values.is_empty());
            assert!((0.0..=1.0).contains(&invariant.impact));
        }
    }

    #[test]
    fn checkout_surface_surfaces_pricing_first() {
        let matched = invariants_for_surface("POST /api/checkout price quantity coupon");
        assert!(!matched.is_empty());
        assert_eq!(matched[0].id, "server_side_price");
        assert!(matched.iter().any(|i| i.family == LogicFamily::Quantity));
        assert!(matched.iter().any(|i| i.family == LogicFamily::Entitlement));
    }

    #[test]
    fn matching_is_case_insensitive_and_substring() {
        let matched = invariants_for_surface("PATCH /User unitPrice=1&ROLE=admin");
        assert!(matched.iter().any(|i| i.id == "server_side_price"));
        assert!(matched.iter().any(|i| i.id == "client_trust_boundary"));
    }

    #[test]
    fn plans_pair_every_probe_with_the_benign_control() {
        let invariant = find("server_side_price").unwrap();
        let plan = invariant.plan("POST /checkout", "price");
        assert_eq!(plan.benign_control, "POST /checkout");
        assert!(!plan.probes.is_empty());
        for probe in &plan.probes {
            assert_eq!(probe.parameter, "price");
            assert!(!probe.value.is_empty());
        }
        assert!(plan.one_line().contains("server_side_price"));
    }

    #[test]
    fn plans_for_surface_yields_one_plan_per_invariant() {
        let plans = plans_for_surface(
            "POST /checkout price coupon refund otp",
            "POST /checkout",
            |i| i.id.to_string(),
        );
        assert_eq!(
            plans.len(),
            invariants_for_surface("POST /checkout price coupon refund otp").len()
        );
        assert!(plans.iter().all(|p| !p.probes.is_empty()));
    }
}
