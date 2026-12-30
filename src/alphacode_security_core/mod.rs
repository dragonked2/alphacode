pub mod access_bypass;
pub mod action;
pub mod ai_surface;
pub mod arbitration;
pub mod assessment_report;
pub mod authz;
pub mod bench;
pub mod bugcrowd;
pub mod build_readiness;
pub mod business_logic;
pub mod bypass;
pub mod chain;
pub mod class_proof;
pub mod confidence;
pub mod exposure;

pub mod concurrency_audit;
pub mod context;
pub mod control_ledger;
pub mod coverage;
pub mod coverage_checklist;
pub mod dedup;
pub mod dns_watch;
pub mod doctrine;
pub mod duplicate_risk;
pub mod effort_planner;
pub mod encoding_mutation;
pub mod engagement;
pub mod engagement_grant;
pub mod evidence;
pub mod finding;
pub mod flag_provenance;
pub mod gap_audit;
pub mod graphql_evidence;
pub mod hunt_artifacts;
pub mod hunt_control;
pub mod hunt_graph;
pub mod hunt_mindset;
pub mod hunt_strategy;
pub mod hypothesis;
pub mod hypothesis_set;
pub mod investigation;
pub mod js_lexer;
pub mod js_mine;
pub mod knowledge;
pub mod learning;
pub mod noise;
pub mod observation;
pub mod operator;
pub mod orchestrator;
pub mod preflight;
pub mod prioritization;
pub mod priority_score;
pub mod probe_runtime;
pub mod proof;
pub mod reasoning;
pub mod report_review;
pub mod repro_harness;
pub mod research_session;
pub mod resources;
pub mod scope;
pub mod scope_gate;
pub mod self_defense;
pub mod severity;
pub mod skill_router;
pub mod source_integrity;
pub mod ssrf_evidence;
pub mod state;
pub mod submission_report;
pub mod swapcard_fixtures;
pub mod sweep_governor;
pub mod target_contract;
pub mod totp;
pub mod trajectory;
pub mod ttl_watchdog;
pub mod validation;
pub mod verification_gate;
pub mod verification_quality;
pub mod web3;
pub mod workspace;

pub use action::{Action, ActionClass, ActionSpace};
pub use arbitration::{
    ArbitratedContribution, ArbitrationVerdict, ContributionScore, VerifierAssignment,
    VerifierVerdict,
};
pub use assessment_report::{
    AssessmentReport, ConfirmedFinding, CoverageRow, InconclusiveTest, ReportedCandidate,
    RuledOutTest, Section as AssessmentSection, UnverifiedLead,
};
pub use authz::{
    AccessCase, AccessObservation, AccessOperation, AuthorizationAssessment, AuthorizationMatrix,
    AuthorizationVerdict, AuthzRequirement, FalsePositiveCause, GraphQlAssessment,
    GraphQlFieldAccess, ObjectGraph, ObservedOutcome, RequirementKind, ResourceRef,
    ResourceVisibility, Role, TestIdentity, analyze_access, analyze_access_with_operation,
    analyze_graphql, analyze_matrix, apply_to_finding,
};
pub use bench::{
    BenchComparison, BenchFixture, BenchMetrics, BenchReport, FixtureInputs, FixtureOracle,
    FixtureOutcome, FixtureSplit, compare, run as run_benchmark, run_shipped_corpus,
};
pub use bugcrowd::{
    AffectedUsers, BugcrowdPriority, BugcrowdProgramPolicy, Exploitability, ImpactLevel,
    PriorityAssessment, PriorityInput, PrivilegesRequired, UserInteraction,
    classify as classify_priority,
};
pub use build_readiness::{
    BuildBlocker, BuildReadiness, EvidenceTier as BuildReadinessTier, TargetLanguage,
    assess_build_readiness,
};
pub use business_logic::{
    BusinessInvariant, InvariantPlan, InvariantProbe, LogicFamily, invariants_for_surface,
    plans_for_surface as business_logic_plans,
};
pub use bypass::{
    BypassFamily, BypassTechnique, action_definitions as bypass_action_definitions,
    find as find_bypass_technique, for_technology as bypass_for_technology, rank_for_scope,
};
pub use chain::{AttackChain, ChainLink, ChainStatus};
pub use concurrency_audit::{
    AuditLanguage, ChecklistItem, LockSymmetryCandidate, LockSymmetryVerdict, SCANNER_MAX_SEVERITY,
    concurrency_checklist, scan_go_lock_symmetry,
};
pub use confidence::EvidenceConfidence;
pub use context::{EngagementPhase, EngagementSummary, SecurityContext, TimelineEvent};
pub use coverage::{
    CoverageStats, CoverageTracker, EndpointCoverage, TechCoverage, TestRecord, TestResult,
};
pub use dedup::{
    DedupCandidate, DedupDisposition, Deduplicator, RootCauseGroup, RootCauseKey,
    SecurityInvariant, VulnerableOperation,
};
pub use doctrine::{Axiom, Doctrine};
pub use duplicate_risk::{CandidateFinding, DuplicateRisk, KnownReport, duplicate_risk};
pub use encoding_mutation::{
    MutationContext, MutationFamily, PayloadVariant, families_for_class,
    mutate_all as mutate_payload,
};
pub use evidence::{
    Evidence, EvidenceData, EvidenceItem, EvidenceKind, EvidenceMetadata, ReproductionStep,
};
pub use finding::{
    BoundaryViolation, Confidence, DerivedEvidenceArtifact, DuplicateStatus, Finding, FindingStage,
    ImpactDescription, ReproductionSteps, ScopeStatus, Severity, StageTransition,
    VulnerabilityClass,
};
pub use gap_audit::{
    AuditCell, CellState, FixtureAvailability, Gap, GapAudit, Prerequisite, prerequisite_for,
};
pub use graphql_evidence::{
    BatchObservation, ComplexityObservation, DataAccessObservation, DepthObservation,
    FieldAuthorizationObservation, GraphQlClaim, GraphQlEvidenceAssessment, GraphQlProbe,
    GraphQlProbeKind, IntrospectionObservation, MeasuredImpact, MutationAuthorizationObservation,
    PersistedQueryObservation, SuggestionObservation, adjudicate as adjudicate_graphql_probe,
};
pub use hunt_control::{
    ArgvRule, BindingDefect, BindingVerdict, BoundExchange, EvidenceBinding, HostNoise,
    MIN_QUOTE_CHARS, NoiseTelemetry, PoeLevel, RetestOutcome, RetestRecord, apply_retest,
    evaluate_binding, frame_untrusted, parse_simple_command,
};
pub use hunt_graph::{
    Asset, AssetKind, CoverageSummary, EdgeKind, ExploreEdge, ExploreNode, GraphError, HuntGraph,
    IntentStatus, NodeKind, WorkerTrace, normalize_asset_key,
};
pub use hunt_mindset::{
    ClaimVerdict, ClassStats, Critique, EvidenceUpdate, FailureCause, HuntMindset,
    Hypothesis as MindsetHypothesis, HypothesisStatus as MindsetHypothesisStatus,
    Lesson as MindsetLesson, PlanStep, StepStatus, claim_verdict,
};
pub use hypothesis::{
    EvidenceType, Hypothesis, HypothesisEvidence, HypothesisOutcome, HypothesisResult,
    HypothesisStatus,
};
pub use hypothesis_set::HypothesisSet;
pub use knowledge::{KnowledgeEntry, KnowledgeStore};
pub use learning::{ActionOutcomeStats, AfterActionReview, FailureKind, Lesson};
pub use noise::NoiseLevel;
pub use observation::{
    EvidenceGraph, EvidenceLink, EvidenceReliability, Interpretation, NormalizedFact,
    RawObservation,
};
pub use operator::{AgentAssignment, OperatorAction, OperatorDecision, SecurityOperator};
pub use orchestrator::{AdaptiveCycle, AdaptiveSnapshot};
pub use preflight::{CanaryResult, Listener, PreflightGate, PreflightRecord};
pub use prioritization::{
    PrioritizationTarget, PrioritizedComponent, PrioritizedPlan, PrioritizerConfig,
    ReviewDepthHint, RiskFactor, RiskFactorEvidence, prioritize,
};
pub use priority_score::{
    PriorityInputs, ScoredHypothesis, rank as rank_hypotheses, score as score_priority,
};
pub use proof::{
    BaselineComparison, HttpExchange, ObservedDifference, ProofDefect, ProofObject, ProofStep,
    ProofVerdict, StatusClass, describe_verdict, is_sensitive_path,
};
pub use report_review::{
    EvidenceSummary, FindingAnalysis, ImpactStanding, IssueSeverity, Readiness, ReportReview,
    Reproducibility, ReviewIssue,
};
pub use repro_harness::{
    BlockingObservation, DEFAULT_TIMEOUT, ReproLanguage, ReproOutcome, ReproResult, ReproWorkspace,
    go_rwlock_fixed_template, go_rwlock_leak_template, interpret_blocking, run_bounded,
    rust_blocking_test_template,
};
pub use research_session::{
    CHECKPOINT_SCHEMA_VERSION, ComponentRef, CoverageEntry, CoverageLedger, PhaseTiming,
    RejectedHypothesisRecord, ResearchSession, ReviewDepth, ReviewedRepository, SessionLoadError,
    TOOL_FAILURE_MESSAGE_LIMIT, ToolFailureRecord, WorkflowPhase,
};
pub use resources::{ResourceLedger, TerminationState};
pub use scope::{
    AttackSurfaceSummary, DiscoveredEndpoint, DiscoveredHost, DiscoveredParameter, DiscoveredPort,
    DiscoveredSubdomain, EngagementMode, EngagementRules, LiveScope, ParameterLocation,
    ScopeObservation, ScopeVerdict, TechCategory, TechnologyFingerprint,
};
pub use scope_gate::{
    ScopeDecision, ScopePattern, ScopePolicy, decide, normalize_host, parse_ipv4_cidr,
};
pub use self_defense::{
    InjectionReport, InjectionVerdict, SecretFinding, SecretKind, UntrustedSource, assess_bind,
    ci_change_requires_approval, is_loopback_bind, is_protected_ci_path, label_untrusted,
    mcp_server_fingerprint, redact_secrets, scan_injection, scan_secrets,
    tool_description_poisoning_scan,
};
pub use severity::{
    CvssInputs, EvidenceTier as SeverityEvidenceTier, FindingReport, ProgramPolicy, ReportSection,
    SeverityAssessment, SeverityAssessmentInput, category_natural_severity, ceiling_for_evidence,
};
pub use skill_router::{SecuritySkillDescriptor, SkillFamily, SkillRoute, SkillRouter};
pub use source_integrity::{
    CloneHealth, EligibilityVerdict, NegativeControl, RepositoryEligibility, SourceChannel,
    SourceEvidenceManifest, SourceObservation, SourceValidationState, ValidationMarker,
};
pub use ssrf_evidence::{
    CallbackOrigin, SsrFAssessment, SsrFClaim, SsrFObservation, adjudicate as adjudicate_ssrf_probe,
};
pub use state::{
    Assumption, Contradiction, Objective, Provenance, ResourceConsumption, StrategyRecord,
    Uncertainty, VerificationStatus, WorldState,
};
pub use submission_report::{SubmissionError, SubmissionInput, render_submission};
pub use swapcard_fixtures::{
    FixtureInput, RegressionFixture, RegressionOutcome, evaluate_fixture, false_positive_corpus,
    regression_corpus,
};
pub use sweep_governor::{DEFAULT_SIGNALLESS_LIMIT, GovernorVerdict, SweepGate, SweepGovernor};
pub use target_contract::{TargetContract, TargetContractStore};
pub use trajectory::{
    CachedDecision, DecisionCache, Trajectory, TrajectorySnapshot, TrajectoryStep,
};
pub use ttl_watchdog::{TtlVerdict, TtlWatchdog, WARN_THRESHOLD_SECS};
pub use validation::{
    AdversarialReview, GateResult, QualityControl, ValidationEngine, ValidationGate,
    ValidationResult,
};
pub use verification_gate::{
    VerificationOutcome, VerificationRecord, evaluate as evaluate_verification,
};
pub use verification_quality::{
    FalsePositiveDefense, NegativeHypothesis, VerificationQuality, VerificationState,
};
pub use workspace::{
    FsError, FsErrorContext, FsErrorKind, VerifiedWrite, Workspace, classify_io_error,
};

// Re-export web3 types (separate module with many types)
pub use web3::{
    AssetFlowGraph, Capability, ContractInfo, EconomicOutcome, EvidenceTier, ExploitChain,
    ExploitStep, FlowEdge, GateVerdict, InvariantViolation, ProtocolModel, ProtocolState,
    ProxyType, SignatureBindings, SuppressionReason, Web3Confidence, Web3Finding, Web3Gate,
    Web3Invariant,
};
