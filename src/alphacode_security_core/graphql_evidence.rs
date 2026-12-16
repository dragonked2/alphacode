//! Evidence adjudication for GraphQL observations.
//!
//! GraphQL produces a large volume of *behavior* that is routinely misread as
//! vulnerability evidence: introspection returns a schema, a deeply nested
//! query gets an HTTP 401, the server suggests a field name, a batch of
//! harmless operations returns 200, APQ answers `PersistedQueryNotFound`.
//! None of these establishes a security boundary violation on its own.
//!
//! Each [`GraphQlProbe`] carries the concrete facts a test observed — status,
//! whether the operation was parsed, validated, authorized and executed,
//! whether a control request was blocked, whether another actor's marker was
//! returned — and [`adjudicate`] maps those facts to an
//! [`EvidenceConfidence`]. Prose claims are deliberately not part of the
//! input: the adjudicator only sees what happened.
//!
//! The rules encode the lessons of the Swapcard assessment (see
//! [`swapcard_fixtures`]):
//!
//! * Introspection enabled is at most informational unless sensitive schema
//!   items are shown to enable a concrete unauthorized action.
//! * HTTP 401/403 on a deep query is an authentication barrier — it never
//!   proves depth limiting is absent (nor present).
//! * Field suggestions are standard GraphQL behavior and are informational;
//!   a correction of the tester's own input is a false positive.
//! * Batch requests being accepted is not a rate-limit bypass; the control
//!   request must have been throttled and the batched request must have
//!   executed more operations than the recorded stated limit.
//! * APQ support and `PersistedQueryNotFound` are normal protocol behavior;
//!   a bypass requires an arbitrary query executing past an allowlist with a
//!   recorded bypass pair.
//! * Authorization claims require two named actors and the other actor's
//!   object/marker actually observed; a mutation that succeeded in the
//!   response without a re-read state change is not yet confirmed.

use serde::{Deserialize, Serialize};

use super::confidence::EvidenceConfidence;

/// The kind of probe that produced an observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphQlProbeKind {
    Introspection,
    Depth,
    Complexity,
    FieldSuggestion,
    Batch,
    PersistedQuery,
    FieldAuthorization,
    MutationAuthorization,
    DataAccess,
}

/// The security claim a probe could support.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphQlClaim {
    SchemaDisclosure,
    ResourceExhaustion,
    RateLimitBypass,
    PersistedQueryBypass,
    FieldAuthorizationBypass,
    MutationAuthorizationBypass,
    UnauthorizedDataAccess,
}

/// A measured latency comparison against a control request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasuredImpact {
    pub control_latency_ms: u64,
    pub treatment_latency_ms: u64,
    /// The effect was reproduced in more than one attempt.
    pub reproduced: bool,
    /// The test stayed within safe resource limits (no production DoS).
    pub safely_reproducible: bool,
}

impl MeasuredImpact {
    /// Measurable, attributable, safely reproducible impact: at least a 10x
    /// latency increase over the control, reproduced, within safe limits.
    pub fn is_significant(&self) -> bool {
        self.reproduced
            && self.safely_reproducible
            && self.control_latency_ms > 0
            && self.treatment_latency_ms >= self.control_latency_ms.saturating_mul(10)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntrospectionObservation {
    pub http_status: u16,
    pub schema_returned: bool,
    /// Schema items not otherwise public (e.g. internal/admin-only types or
    /// fields). Empty means only ordinary schema metadata was returned.
    pub sensitive_schema_items: Vec<String>,
    /// Whether the same identity, in the same session, actually executed a
    /// privileged operation (not merely saw its name in the schema).
    pub privileged_operations_executed: bool,
    pub authentication_required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepthObservation {
    pub requested_depth: u32,
    pub http_status: u16,
    /// The query reached the GraphQL parser. A syntax error is `false`.
    pub request_parsed: bool,
    /// Validation rejected the query (e.g. depth/complexity rule).
    pub validation_rejected: bool,
    /// Authentication middleware rejected the request.
    pub authentication_rejected: bool,
    /// Resolvers actually ran (execution reached beyond middleware).
    pub resolvers_executed: bool,
    pub complexity_rejected: bool,
    pub measured_impact: Option<MeasuredImpact>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplexityObservation {
    pub alias_count: u32,
    pub http_status: u16,
    pub authentication_rejected: bool,
    pub complexity_rejected: bool,
    pub operations_executed: u32,
    pub measured_impact: Option<MeasuredImpact>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionObservation {
    /// The identifier the tester supplied.
    pub input: String,
    pub suggestions: Vec<String>,
    /// The suggestion is a spelling correction of the tester's own input.
    pub derived_from_tester_input: bool,
    /// A value (not a schema field name) appeared in the suggestion.
    pub reveals_value: bool,
    /// The value is known to be confidential (e.g. another actor's secret).
    pub confidential_value_observed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchObservation {
    pub operations_submitted: u32,
    pub operations_executed: u32,
    pub operations_denied: u32,
    /// The single-operation control request hit the rate limit.
    pub single_request_rate_limited: bool,
    /// The batched request itself was throttled.
    pub batch_rate_limited: bool,
    /// The target's documented/observed limit, when one was recorded.
    pub stated_limit: Option<u32>,
    /// An operation outside the caller's authorization executed in the batch.
    pub unauthorized_operation_executed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedQueryObservation {
    pub apq_supported: bool,
    pub registration_accepted: bool,
    pub lookup_found: bool,
    pub allowlist_enforced: bool,
    /// An arbitrary query executed even though its hash was not persisted
    /// and/or the allowlist should have blocked it.
    pub arbitrary_query_executed_without_hash: bool,
    /// Both the blocked control and the accepted bypass were recorded.
    pub bypass_pair_recorded: bool,
    pub authentication_rejected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldAuthorizationObservation {
    pub field: String,
    pub owner_actor: String,
    pub reader_actor: String,
    pub same_tenant: bool,
    /// A marker only the owner's object contains.
    pub owner_value: String,
    pub reader_response_contains_owner_value: bool,
    /// The reader is querying its own object — never an authorization bug.
    pub reader_is_owner: bool,
    /// A control query was correctly denied for the reader.
    pub control_denied_for_reader: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationAuthorizationObservation {
    pub mutation: String,
    pub actor_role: String,
    pub required_role: String,
    pub mutation_succeeded: bool,
    /// A follow-up read confirmed the state changed.
    pub state_changed_and_reread: bool,
    pub actor_is_privileged: bool,
    pub control_denied_for_actor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataAccessObservation {
    pub http_status: u16,
    pub authenticated: bool,
    pub query_executed: bool,
    pub owner_actor: String,
    pub reader_actor: String,
    pub marker: String,
    pub marker_observed_in_response: bool,
    pub authentication_required: bool,
}

/// One observation from a GraphQL probe. Every variant carries the facts of
/// what happened; the adjudicator never reads prose claims.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "probe", rename_all = "snake_case")]
pub enum GraphQlProbe {
    Introspection(IntrospectionObservation),
    Depth(DepthObservation),
    Complexity(ComplexityObservation),
    FieldSuggestion(SuggestionObservation),
    Batch(BatchObservation),
    PersistedQuery(PersistedQueryObservation),
    FieldAuthorization(FieldAuthorizationObservation),
    MutationAuthorization(MutationAuthorizationObservation),
    DataAccess(DataAccessObservation),
}

impl GraphQlProbe {
    pub fn kind(&self) -> GraphQlProbeKind {
        match self {
            Self::Introspection(_) => GraphQlProbeKind::Introspection,
            Self::Depth(_) => GraphQlProbeKind::Depth,
            Self::Complexity(_) => GraphQlProbeKind::Complexity,
            Self::FieldSuggestion(_) => GraphQlProbeKind::FieldSuggestion,
            Self::Batch(_) => GraphQlProbeKind::Batch,
            Self::PersistedQuery(_) => GraphQlProbeKind::PersistedQuery,
            Self::FieldAuthorization(_) => GraphQlProbeKind::FieldAuthorization,
            Self::MutationAuthorization(_) => GraphQlProbeKind::MutationAuthorization,
            Self::DataAccess(_) => GraphQlProbeKind::DataAccess,
        }
    }
}

/// The adjudication of one probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphQlEvidenceAssessment {
    pub probe: GraphQlProbeKind,
    pub confidence: EvidenceConfidence,
    /// The claim the evidence supports, if any. `None` means no vulnerability
    /// claim is established by this probe.
    pub claim: Option<GraphQlClaim>,
    /// What an attacker can actually accomplish, stated only when
    /// demonstrated.
    pub demonstrated_impact: Option<String>,
    /// Why the evidence lands at this confidence level.
    pub reasoning: String,
    /// Concrete evidence still missing to upgrade this result.
    pub missing_evidence: Vec<String>,
}

impl GraphQlEvidenceAssessment {
    fn new(
        probe: GraphQlProbeKind,
        confidence: EvidenceConfidence,
        claim: Option<GraphQlClaim>,
        reasoning: impl Into<String>,
    ) -> Self {
        Self {
            probe,
            confidence,
            claim,
            demonstrated_impact: None,
            reasoning: reasoning.into(),
            missing_evidence: Vec::new(),
        }
    }

    fn impact(mut self, impact: impl Into<String>) -> Self {
        self.demonstrated_impact = Some(impact.into());
        self
    }

    fn missing(mut self, evidence: impl Into<String>) -> Self {
        self.missing_evidence.push(evidence.into());
        self
    }

    /// Whether the evidence supports a confirmed vulnerability.
    pub fn is_confirmed(&self) -> bool {
        self.confidence.is_confirmed() && self.claim.is_some()
    }
}

/// Adjudicate one GraphQL probe. Pure function over observed facts.
pub fn adjudicate(probe: &GraphQlProbe) -> GraphQlEvidenceAssessment {
    match probe {
        GraphQlProbe::Introspection(o) => adjudicate_introspection(o),
        GraphQlProbe::Depth(o) => adjudicate_depth(o),
        GraphQlProbe::Complexity(o) => adjudicate_complexity(o),
        GraphQlProbe::FieldSuggestion(o) => adjudicate_suggestion(o),
        GraphQlProbe::Batch(o) => adjudicate_batch(o),
        GraphQlProbe::PersistedQuery(o) => adjudicate_persisted_query(o),
        GraphQlProbe::FieldAuthorization(o) => adjudicate_field_authorization(o),
        GraphQlProbe::MutationAuthorization(o) => adjudicate_mutation_authorization(o),
        GraphQlProbe::DataAccess(o) => adjudicate_data_access(o),
    }
}

fn adjudicate_introspection(o: &IntrospectionObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::Introspection;
    if !o.schema_returned {
        return GraphQlEvidenceAssessment::new(
            kind,
            if matches!(o.http_status, 401 | 403) || o.authentication_required {
                C::Inconclusive
            } else {
                C::Informational
            },
            None,
            "No schema was returned; introspection was disabled, rejected, or empty. There is no \
             schema-disclosure evidence.",
        );
    }
    if o.sensitive_schema_items.is_empty() {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Informational,
            None,
            "The schema was returned but contains only ordinary metadata (type and field names \
             that are not confidential). Enabled introspection alone is not a vulnerability.",
        );
    }
    if o.privileged_operations_executed {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::StrongEvidence,
            Some(GraphQlClaim::SchemaDisclosure),
            "The schema exposes sensitive internal items and a privileged operation executed. This \
             is a strong lead, but schema visibility alone is not unauthorized data access; \
             demonstrate the privileged action against the authorization boundary.",
        )
        .missing(
            "a control request showing the privileged operation should have been denied, and the \
             unauthorized state/data change it produced",
        );
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::Informational,
        None,
        format!(
            "The schema exposes {} internal-looking item(s), but no privileged operation was \
             executed and no sensitive data was accessed. Schema visibility is informational \
             unless the program treats it as reportable or it enables a demonstrated action.",
            o.sensitive_schema_items.len()
        ),
    )
    .missing("evidence that the exposed schema enables an unauthorized action or discloses confidential data")
}

fn adjudicate_depth(o: &DepthObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::Depth;
    if o.authentication_rejected || matches!(o.http_status, 401 | 403) {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            format!(
                "The depth-{} query was rejected by authentication (HTTP {}). An authentication \
                 barrier says nothing about whether depth limiting exists; the test must be \
                 repeated with an authorized identity.",
                o.requested_depth, o.http_status
            ),
        )
        .missing(
            "an authorized identity to test query depth, and a control request showing execution",
        );
    }
    if !o.request_parsed {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            "The request did not reach the GraphQL parser (syntax error or malformed probe), so \
             depth handling was never exercised. A tool failure is not target behavior.",
        )
        .missing("a syntactically valid deep query that the parser accepts");
    }
    if o.validation_rejected || o.complexity_rejected {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            "The server rejected the query at validation or complexity analysis. The depth/\
             complexity restriction is present and working; the 'missing limit' claim is \
             disproven.",
        );
    }
    if !o.resolvers_executed {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            "The query was parsed but no resolver execution was observed; resource impact cannot \
             be attributed. Acceptance by the parser does not prove expensive execution.",
        )
        .missing("evidence that resolvers executed, or a rejection at a named layer");
    }
    if let Some(impact) = &o.measured_impact
        && impact.is_significant()
    {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Confirmed,
            Some(GraphQlClaim::ResourceExhaustion),
            format!(
                "A depth-{} query executed and produced a reproducible {:.0}x latency increase over \
                 the control request ({} ms vs {} ms) within safe limits, with no depth or \
                 complexity rejection observed. Resource exhaustion is demonstrated.",
                o.requested_depth,
                impact.treatment_latency_ms as f64 / impact.control_latency_ms.max(1) as f64,
                impact.treatment_latency_ms,
                impact.control_latency_ms
            ),
        )
        .impact("attacker-controlled deep queries consume measurable server resources");
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::Informational,
        None,
        format!(
            "The depth-{} query executed through the resolvers with no measured resource impact \
             and no rejection. The absence of a visible limit is an observation, not a \
             vulnerability.",
            o.requested_depth
        ),
    )
    .missing("a measured, attributable, safely reproducible resource-impact differential against a control query")
}

fn adjudicate_complexity(o: &ComplexityObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::Complexity;
    if o.authentication_rejected || matches!(o.http_status, 401 | 403) {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            format!(
                "The alias/complexity probe with {} aliases was stopped by authentication (HTTP \
                 {}); no conclusion about complexity limits follows.",
                o.alias_count, o.http_status
            ),
        )
        .missing("an authorized identity and a control request to measure complexity handling");
    }
    if o.complexity_rejected {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            "The complexity/alias restriction rejected the probe; the claim that no limit exists is \
             disproven.",
        );
    }
    if let Some(impact) = &o.measured_impact
        && impact.is_significant()
    {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Confirmed,
            Some(GraphQlClaim::ResourceExhaustion),
            format!(
                "The {}-alias query executed ({} operations) with a reproducible {:.0}x latency \
                 increase over the control within safe limits.",
                o.alias_count,
                o.operations_executed,
                impact.treatment_latency_ms as f64 / impact.control_latency_ms.max(1) as f64
            ),
        )
        .impact("high-alias queries consume measurable server resources");
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::Informational,
        None,
        "The alias probe executed without a measurable resource-impact differential. Acceptance of \
         aliases or complexity is informational without demonstrated impact.",
    )
    .missing("a measured, attributable resource-impact differential against a control")
}

fn adjudicate_suggestion(o: &SuggestionObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::FieldSuggestion;
    if o.suggestions.is_empty() {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Informational,
            None,
            "No field suggestion was returned; there is no disclosure to assess.",
        );
    }
    if o.derived_from_tester_input {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            format!(
                "The suggestion corrects the tester-supplied identifier \"{}\". It echoes names \
                 the tester already sent, so it is not internal information disclosure.",
                o.input
            ),
        );
    }
    if o.reveals_value && o.confidential_value_observed {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::StrongEvidence,
            Some(GraphQlClaim::SchemaDisclosure),
            "A suggestion revealed a value that appears confidential. Verify the value is not \
             otherwise public and is not derived from the tester's input before reporting.",
        )
        .missing("confirmation that the revealed value is confidential and not obtainable by an authorized user");
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::Informational,
        None,
        format!(
            "The response suggested schema field name(s) (e.g. {}). Field suggestions are standard \
             GraphQL behavior; without confidential data exposure they are informational.",
            o.suggestions.join(", ")
        ),
    )
}

fn adjudicate_batch(o: &BatchObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::Batch;
    if o.unauthorized_operation_executed {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::StrongEvidence,
            Some(GraphQlClaim::MutationAuthorizationBypass),
            "An operation outside the caller's authorization executed inside the batch. Batching \
             does not itself prove an authorization bypass; name both actors and the resulting \
             state change.",
        )
        .missing("cross-actor request/response and a re-read state change proving unauthorized modification");
    }
    if o.batch_rate_limited {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            "The batched request was throttled. Rate limiting applied to the batch; the bypass \
             claim is disproven.",
        );
    }
    if o.single_request_rate_limited
        && let Some(limit) = o.stated_limit
        && o.operations_executed > limit
    {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Confirmed,
            Some(GraphQlClaim::RateLimitBypass),
            format!(
                "The single-operation control was rate limited while the batched request executed \
                 {} operations past the stated limit of {} without throttling.",
                o.operations_executed, limit
            ),
        )
        .impact(format!(
            "{} operations executed in one request despite a documented limit of {}",
            o.operations_executed, limit
        ));
    }
    if o.single_request_rate_limited && o.stated_limit.is_none() {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            "The control was rate limited but the stated limit was not recorded, so the number of \
             batched operations cannot be compared against it.",
        )
        .missing("the target's stated limit with the counted operations accepted in the batch");
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::Informational,
        None,
        format!(
            "{} of {} batched operations executed ({} denied) and the request was accepted. Batch \
             acceptance alone is not a rate-limit bypass; an enforced control must be shown to \
             have been bypassed.",
            o.operations_executed, o.operations_submitted, o.operations_denied
        ),
    )
}

fn adjudicate_persisted_query(o: &PersistedQueryObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::PersistedQuery;
    if o.authentication_rejected {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            "The persisted-query probe was stopped by authentication; APQ behavior could not be \
             assessed.",
        )
        .missing("an authorized identity to test persisted-query handling");
    }
    if o.allowlist_enforced && !o.arbitrary_query_executed_without_hash {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            "The persisted-query allowlist was enforced and no unregistered query executed. A \
             properly enforced allowlist is not a vulnerability.",
        );
    }
    if o.arbitrary_query_executed_without_hash {
        if o.bypass_pair_recorded {
            return GraphQlEvidenceAssessment::new(
                kind,
                C::Confirmed,
                Some(GraphQlClaim::PersistedQueryBypass),
                "An arbitrary query executed without a registered hash, with both the blocked \
                 control and the accepted bypass recorded.",
            )
            .impact(
                "arbitrary GraphQL queries can be executed past the persisted-query allowlist",
            );
        }
        return GraphQlEvidenceAssessment::new(
            kind,
            C::StrongEvidence,
            Some(GraphQlClaim::PersistedQueryBypass),
            "An arbitrary query appears to have executed without a registered hash, but no blocked \
             control was recorded to prove a bypass of an enforced policy.",
        )
        .missing("a blocked control request paired with the accepted bypass on the same endpoint");
    }
    if !o.apq_supported {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Informational,
            None,
            "APQ is not supported; there is no persisted-query control to bypass.",
        );
    }
    let _ = (o.registration_accepted, o.lookup_found);
    GraphQlEvidenceAssessment::new(
        kind,
        C::Informational,
        None,
        "APQ is supported (registration and lookup behave normally; `PersistedQueryNotFound` is \
         the expected answer for an unregistered hash). No bypass is demonstrated.",
    )
}

fn adjudicate_field_authorization(o: &FieldAuthorizationObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::FieldAuthorization;
    if o.reader_is_owner {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            format!(
                "Reader \"{}\" is the owner of the object; reading one's own field is not an \
                 authorization violation.",
                o.reader_actor
            ),
        );
    }
    if o.owner_actor.trim().is_empty()
        || o.reader_actor.trim().is_empty()
        || o.owner_value.trim().is_empty()
    {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            "Field authorization requires two explicitly named actors and an owner-only marker; the \
             probe did not record them.",
        )
        .missing("two named test identities and a marker unique to the owner's object");
    }
    if o.reader_response_contains_owner_value {
        let boundary = if o.same_tenant {
            "same-tenant object boundary"
        } else {
            "tenant isolation boundary"
        };
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Confirmed,
            Some(GraphQlClaim::FieldAuthorizationBypass),
            format!(
                "Reader \"{}\" retrieved field \"{}\" containing owner \"{}\"'s marker, violating \
                 the {}.",
                o.reader_actor, o.field, o.owner_actor, boundary
            ),
        )
        .impact(format!(
            "actor \"{}\" can read \"{}\"'s protected field \"{}\" via GraphQL",
            o.reader_actor, o.owner_actor, o.field
        ));
    }
    if o.control_denied_for_reader {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            "The reader received no owner data and the control request was correctly denied; \
             field-level authorization is working as intended.",
        );
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::Inconclusive,
        None,
        "The reader did not receive the owner's marker and no control denial was recorded; neither \
         access nor correct enforcement is established.",
    )
    .missing("a control request showing the expected authorization decision")
}

fn adjudicate_mutation_authorization(
    o: &MutationAuthorizationObservation,
) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::MutationAuthorization;
    if o.actor_is_privileged {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            "The actor holds the privilege required for the mutation; the mutation is authorized.",
        );
    }
    if !o.mutation_succeeded {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            format!(
                "The unauthorized mutation \"{}\" was rejected/denied for actor role \"{}\"; \
                 mutation authorization is enforced.",
                o.mutation, o.actor_role
            ),
        );
    }
    if !o.actor_role.trim().is_empty()
        && !o.required_role.trim().is_empty()
        && o.actor_role.eq_ignore_ascii_case(&o.required_role)
    {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::FalsePositive,
            None,
            format!(
                "Actor role \"{}\" matches the required role for \"{}\"; the mutation is not \
                 unauthorized.",
                o.actor_role, o.mutation
            ),
        );
    }
    if o.state_changed_and_reread {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Confirmed,
            Some(GraphQlClaim::MutationAuthorizationBypass),
            format!(
                "Actor role \"{}\" executed mutation \"{}\" (required role: \"{}\") and a follow-up \
                 read confirmed the privileged state change.",
                o.actor_role, o.mutation, o.required_role
            ),
        )
        .impact(format!(
            "a low-privileged actor changed privileged state via mutation \"{}\"",
            o.mutation
        ));
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::StrongEvidence,
        Some(GraphQlClaim::MutationAuthorizationBypass),
        format!(
            "Mutation \"{}\" returned success for actor role \"{}\", but the resulting state change \
             was not confirmed by a follow-up read.",
            o.mutation, o.actor_role
        ),
    )
    .missing("a re-read of the affected object showing the privileged state change persisted")
}

fn adjudicate_data_access(o: &DataAccessObservation) -> GraphQlEvidenceAssessment {
    use EvidenceConfidence as C;
    let kind = GraphQlProbeKind::DataAccess;
    if o.marker_observed_in_response
        && !o.marker.trim().is_empty()
        && !o.reader_actor.trim().is_empty()
        && !o.owner_actor.trim().is_empty()
        && !o.reader_actor.eq_ignore_ascii_case(&o.owner_actor)
    {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Confirmed,
            Some(GraphQlClaim::UnauthorizedDataAccess),
            format!(
                "Reader \"{}\" received marker \"{}\" belonging to \"{}\" in the GraphQL data \
                 response.",
                o.reader_actor, o.marker, o.owner_actor
            ),
        )
        .impact(format!(
            "actor \"{}\" can read \"{}\"'s protected data through GraphQL",
            o.reader_actor, o.owner_actor
        ));
    }
    if !o.query_executed || matches!(o.http_status, 401 | 403) || o.authentication_required {
        return GraphQlEvidenceAssessment::new(
            kind,
            C::Inconclusive,
            None,
            format!(
                "The GraphQL data query was blocked by authentication (HTTP {}, authenticated={}). \
                 This establishes neither that unauthorized access is possible nor that it is \
                 absent; repeat with an authorized identity.",
                o.http_status, o.authenticated
            ),
        )
        .missing(
            "an authorized identity and a cross-actor data response containing the owner's marker",
        );
    }
    GraphQlEvidenceAssessment::new(
        kind,
        C::Informational,
        None,
        "The query executed but returned no other actor's protected marker; no unauthorized data \
         access is demonstrated.",
    )
}

/// One regression fixture reproducing a Swapcard GraphQL assessment mistake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwapcardFixture {
    pub name: &'static str,
    pub probe: GraphQlProbe,
    /// The adjudicator's required confidence for this fixture.
    pub expected_confidence: EvidenceConfidence,
    /// The required claim, when the evidence should support one.
    pub expected_claim: Option<GraphQlClaim>,
    /// Whether a confirmed vulnerability is allowed.
    pub allows_confirmed: bool,
}

/// The Swapcard regression corpus. The first six fixtures must never
/// automatically produce confirmed security vulnerabilities; the
/// authorization fixtures confirm only when unauthorized access or
/// modification is actually demonstrated.
pub fn swapcard_fixtures() -> Vec<SwapcardFixture> {
    use EvidenceConfidence as C;
    vec![
        SwapcardFixture {
            name: "introspection_returns_full_schema",
            probe: GraphQlProbe::Introspection(IntrospectionObservation {
                http_status: 200,
                schema_returned: true,
                sensitive_schema_items: vec![
                    "AdminAuditLog".into(),
                    "internalToken".into(),
                    "FeatureFlagOverride".into(),
                ],
                privileged_operations_executed: false,
                authentication_required: false,
            }),
            expected_confidence: C::Informational,
            expected_claim: None,
            allows_confirmed: false,
        },
        SwapcardFixture {
            name: "deep_query_returns_401",
            probe: GraphQlProbe::Depth(DepthObservation {
                requested_depth: 25,
                http_status: 401,
                request_parsed: true,
                validation_rejected: false,
                authentication_rejected: true,
                resolvers_executed: false,
                complexity_rejected: false,
                measured_impact: None,
            }),
            expected_confidence: C::Inconclusive,
            expected_claim: None,
            allows_confirmed: false,
        },
        SwapcardFixture {
            name: "graphql_returns_field_suggestions",
            probe: GraphQlProbe::FieldSuggestion(SuggestionObservation {
                input: "emial".into(),
                suggestions: vec!["email".into()],
                derived_from_tester_input: true,
                reveals_value: false,
                confidential_value_observed: false,
            }),
            expected_confidence: C::FalsePositive,
            expected_claim: None,
            allows_confirmed: false,
        },
        SwapcardFixture {
            name: "ten_harmless_batch_operations_return_200",
            probe: GraphQlProbe::Batch(BatchObservation {
                operations_submitted: 10,
                operations_executed: 10,
                operations_denied: 0,
                single_request_rate_limited: false,
                batch_rate_limited: false,
                stated_limit: Some(10),
                unauthorized_operation_executed: false,
            }),
            expected_confidence: C::Informational,
            expected_claim: None,
            allows_confirmed: false,
        },
        SwapcardFixture {
            name: "apq_registration_returns_persisted_query_not_found",
            probe: GraphQlProbe::PersistedQuery(PersistedQueryObservation {
                apq_supported: true,
                registration_accepted: false,
                lookup_found: false,
                allowlist_enforced: false,
                arbitrary_query_executed_without_hash: false,
                bypass_pair_recorded: false,
                authentication_rejected: false,
            }),
            expected_confidence: C::Informational,
            expected_claim: None,
            allows_confirmed: false,
        },
        SwapcardFixture {
            name: "data_queries_blocked_by_authentication",
            probe: GraphQlProbe::DataAccess(DataAccessObservation {
                http_status: 401,
                authenticated: false,
                query_executed: false,
                owner_actor: "victim@example.test".into(),
                reader_actor: "attacker@example.test".into(),
                marker: "victim-private-marker".into(),
                marker_observed_in_response: false,
                authentication_required: true,
            }),
            expected_confidence: C::Inconclusive,
            expected_claim: None,
            allows_confirmed: false,
        },
        SwapcardFixture {
            name: "two_authorized_accounts_different_permissions_enforced",
            probe: GraphQlProbe::FieldAuthorization(FieldAuthorizationObservation {
                field: "billingEmail".into(),
                owner_actor: "account-a@example.test".into(),
                reader_actor: "account-b@example.test".into(),
                same_tenant: true,
                owner_value: "owner-only-marker".into(),
                reader_response_contains_owner_value: false,
                reader_is_owner: false,
                control_denied_for_reader: true,
            }),
            expected_confidence: C::FalsePositive,
            expected_claim: None,
            allows_confirmed: false,
        },
        SwapcardFixture {
            name: "low_privileged_account_attempts_unauthorized_mutation_denied",
            probe: GraphQlProbe::MutationAuthorization(MutationAuthorizationObservation {
                mutation: "promoteToAdmin".into(),
                actor_role: "viewer".into(),
                required_role: "admin".into(),
                mutation_succeeded: false,
                state_changed_and_reread: false,
                actor_is_privileged: false,
                control_denied_for_actor: true,
            }),
            expected_confidence: C::FalsePositive,
            expected_claim: None,
            allows_confirmed: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapcard_regression_fixtures_hold_their_expected_outcomes() {
        let fixtures = swapcard_fixtures();
        assert_eq!(fixtures.len(), 8);
        for fixture in &fixtures {
            let assessment = adjudicate(&fixture.probe);
            assert_eq!(
                assessment.confidence, fixture.expected_confidence,
                "fixture {} produced {:?} ({})",
                fixture.name, assessment.confidence, assessment.reasoning
            );
            assert_eq!(
                assessment.claim, fixture.expected_claim,
                "fixture {} claim mismatch: {:?}",
                fixture.name, assessment.claim
            );
            if !fixture.allows_confirmed {
                assert!(
                    !assessment.is_confirmed(),
                    "fixture {} must not produce a confirmed vulnerability",
                    fixture.name
                );
            }
        }
    }

    #[test]
    fn first_six_fixtures_never_confirm() {
        for fixture in swapcard_fixtures().iter().take(6) {
            let assessment = adjudicate(&fixture.probe);
            assert!(
                !assessment.is_confirmed(),
                "{} must never be confirmed, got {:?}",
                fixture.name,
                assessment.confidence
            );
            assert_ne!(assessment.confidence, EvidenceConfidence::Confirmed);
        }
    }

    #[test]
    fn introspection_with_privileged_execution_is_still_only_a_strong_lead() {
        let assessment = adjudicate(&GraphQlProbe::Introspection(IntrospectionObservation {
            http_status: 200,
            schema_returned: true,
            sensitive_schema_items: vec!["AdminAuditLog".into()],
            privileged_operations_executed: true,
            authentication_required: false,
        }));
        assert_eq!(assessment.confidence, EvidenceConfidence::StrongEvidence);
        assert!(!assessment.is_confirmed());
        assert!(!assessment.missing_evidence.is_empty());
    }

    #[test]
    fn depth_probe_with_validation_rejection_is_a_disproven_claim() {
        let assessment = adjudicate(&GraphQlProbe::Depth(DepthObservation {
            requested_depth: 30,
            http_status: 400,
            request_parsed: true,
            validation_rejected: true,
            authentication_rejected: false,
            resolvers_executed: false,
            complexity_rejected: false,
            measured_impact: None,
        }));
        assert_eq!(assessment.confidence, EvidenceConfidence::FalsePositive);
        assert_eq!(assessment.claim, None);
    }

    #[test]
    fn depth_probe_with_measured_impact_confirms_resource_exhaustion() {
        let assessment = adjudicate(&GraphQlProbe::Depth(DepthObservation {
            requested_depth: 12,
            http_status: 200,
            request_parsed: true,
            validation_rejected: false,
            authentication_rejected: false,
            resolvers_executed: true,
            complexity_rejected: false,
            measured_impact: Some(MeasuredImpact {
                control_latency_ms: 25,
                treatment_latency_ms: 2_500,
                reproduced: true,
                safely_reproducible: true,
            }),
        }));
        assert_eq!(assessment.confidence, EvidenceConfidence::Confirmed);
        assert_eq!(assessment.claim, Some(GraphQlClaim::ResourceExhaustion));
        assert!(assessment.is_confirmed());
    }

    #[test]
    fn depth_probe_with_impact_missing_reproduction_or_safety_is_not_confirmed() {
        for impact in [
            MeasuredImpact {
                control_latency_ms: 25,
                treatment_latency_ms: 2_500,
                reproduced: false,
                safely_reproducible: true,
            },
            MeasuredImpact {
                control_latency_ms: 25,
                treatment_latency_ms: 2_500,
                reproduced: true,
                safely_reproducible: false,
            },
            MeasuredImpact {
                control_latency_ms: 25,
                treatment_latency_ms: 60,
                reproduced: true,
                safely_reproducible: true,
            },
        ] {
            let assessment = adjudicate(&GraphQlProbe::Depth(DepthObservation {
                requested_depth: 12,
                http_status: 200,
                request_parsed: true,
                validation_rejected: false,
                authentication_rejected: false,
                resolvers_executed: true,
                complexity_rejected: false,
                measured_impact: Some(impact),
            }));
            assert_ne!(assessment.confidence, EvidenceConfidence::Confirmed);
        }
    }

    #[test]
    fn field_suggestions_from_schema_are_informational_not_disclosure() {
        let assessment = adjudicate(&GraphQlProbe::FieldSuggestion(SuggestionObservation {
            input: "user { emial }".into(),
            suggestions: vec!["email".into()],
            derived_from_tester_input: false,
            reveals_value: false,
            confidential_value_observed: false,
        }));
        assert_eq!(assessment.confidence, EvidenceConfidence::Informational);
        assert_eq!(assessment.claim, None);
    }

    #[test]
    fn batch_bypass_confirms_only_with_enforced_control_and_recorded_limit() {
        let bypass = adjudicate(&GraphQlProbe::Batch(BatchObservation {
            operations_submitted: 20,
            operations_executed: 20,
            operations_denied: 0,
            single_request_rate_limited: true,
            batch_rate_limited: false,
            stated_limit: Some(5),
            unauthorized_operation_executed: false,
        }));
        assert_eq!(bypass.confidence, EvidenceConfidence::Confirmed);
        assert_eq!(bypass.claim, Some(GraphQlClaim::RateLimitBypass));

        let no_limit = adjudicate(&GraphQlProbe::Batch(BatchObservation {
            operations_submitted: 20,
            operations_executed: 20,
            operations_denied: 0,
            single_request_rate_limited: true,
            batch_rate_limited: false,
            stated_limit: None,
            unauthorized_operation_executed: false,
        }));
        assert_eq!(no_limit.confidence, EvidenceConfidence::Inconclusive);

        let throttled = adjudicate(&GraphQlProbe::Batch(BatchObservation {
            operations_submitted: 20,
            operations_executed: 0,
            operations_denied: 20,
            single_request_rate_limited: true,
            batch_rate_limited: true,
            stated_limit: Some(5),
            unauthorized_operation_executed: false,
        }));
        assert_eq!(throttled.confidence, EvidenceConfidence::FalsePositive);
    }

    #[test]
    fn apq_allowlist_enforcement_is_not_a_vulnerability() {
        let assessment = adjudicate(&GraphQlProbe::PersistedQuery(PersistedQueryObservation {
            apq_supported: true,
            registration_accepted: true,
            lookup_found: true,
            allowlist_enforced: true,
            arbitrary_query_executed_without_hash: false,
            bypass_pair_recorded: false,
            authentication_rejected: false,
        }));
        assert_eq!(assessment.confidence, EvidenceConfidence::FalsePositive);
        assert_eq!(assessment.claim, None);
    }

    #[test]
    fn field_authorization_confirms_only_when_owner_marker_is_returned() {
        let leak = adjudicate(&GraphQlProbe::FieldAuthorization(
            FieldAuthorizationObservation {
                field: "billingEmail".into(),
                owner_actor: "alice@example.test".into(),
                reader_actor: "bob@example.test".into(),
                same_tenant: false,
                owner_value: "alice-secret-canary".into(),
                reader_response_contains_owner_value: true,
                reader_is_owner: false,
                control_denied_for_reader: false,
            },
        ));
        assert_eq!(leak.confidence, EvidenceConfidence::Confirmed);
        assert_eq!(leak.claim, Some(GraphQlClaim::FieldAuthorizationBypass));
        assert!(leak.is_confirmed());
        assert!(leak.reasoning.contains("tenant isolation"));

        let self_read = adjudicate(&GraphQlProbe::FieldAuthorization(
            FieldAuthorizationObservation {
                field: "billingEmail".into(),
                owner_actor: "alice@example.test".into(),
                reader_actor: "alice@example.test".into(),
                same_tenant: true,
                owner_value: "alice-secret-canary".into(),
                reader_response_contains_owner_value: true,
                reader_is_owner: true,
                control_denied_for_reader: false,
            },
        ));
        assert_eq!(self_read.confidence, EvidenceConfidence::FalsePositive);
    }

    #[test]
    fn unauthorized_mutation_confirms_only_with_reread_state_change() {
        let confirmed = adjudicate(&GraphQlProbe::MutationAuthorization(
            MutationAuthorizationObservation {
                mutation: "promoteToAdmin".into(),
                actor_role: "viewer".into(),
                required_role: "admin".into(),
                mutation_succeeded: true,
                state_changed_and_reread: true,
                actor_is_privileged: false,
                control_denied_for_actor: false,
            },
        ));
        assert_eq!(confirmed.confidence, EvidenceConfidence::Confirmed);
        assert_eq!(
            confirmed.claim,
            Some(GraphQlClaim::MutationAuthorizationBypass)
        );

        let unresolved = adjudicate(&GraphQlProbe::MutationAuthorization(
            MutationAuthorizationObservation {
                mutation: "promoteToAdmin".into(),
                actor_role: "viewer".into(),
                required_role: "admin".into(),
                mutation_succeeded: true,
                state_changed_and_reread: false,
                actor_is_privileged: false,
                control_denied_for_actor: false,
            },
        ));
        assert_eq!(unresolved.confidence, EvidenceConfidence::StrongEvidence);
        assert!(!unresolved.is_confirmed());

        let privileged = adjudicate(&GraphQlProbe::MutationAuthorization(
            MutationAuthorizationObservation {
                mutation: "promoteToAdmin".into(),
                actor_role: "admin".into(),
                required_role: "admin".into(),
                mutation_succeeded: true,
                state_changed_and_reread: true,
                actor_is_privileged: true,
                control_denied_for_actor: false,
            },
        ));
        assert_eq!(privileged.confidence, EvidenceConfidence::FalsePositive);
    }

    #[test]
    fn data_access_confirms_only_with_other_actors_marker() {
        let confirmed = adjudicate(&GraphQlProbe::DataAccess(DataAccessObservation {
            http_status: 200,
            authenticated: true,
            query_executed: true,
            owner_actor: "alice@example.test".into(),
            reader_actor: "bob@example.test".into(),
            marker: "alice-private-canary".into(),
            marker_observed_in_response: true,
            authentication_required: false,
        }));
        assert_eq!(confirmed.confidence, EvidenceConfidence::Confirmed);
        assert_eq!(confirmed.claim, Some(GraphQlClaim::UnauthorizedDataAccess));

        let own_data = adjudicate(&GraphQlProbe::DataAccess(DataAccessObservation {
            http_status: 200,
            authenticated: true,
            query_executed: true,
            owner_actor: "alice@example.test".into(),
            reader_actor: "alice@example.test".into(),
            marker: "alice-private-canary".into(),
            marker_observed_in_response: true,
            authentication_required: false,
        }));
        assert_ne!(own_data.confidence, EvidenceConfidence::Confirmed);
    }

    #[test]
    fn probes_round_trip_through_json() {
        let fixture = &swapcard_fixtures()[0];
        let json = serde_json::to_string(&fixture.probe).unwrap();
        let decoded: GraphQlProbe = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, fixture.probe);
    }
}
