//! Tool compatibility and execution layer for the bug bounty engine.
//!
//! The Sony hunting session showed the failure mode this module exists to
//! prevent: tools were executed with flags their installed version did not
//! support (the Python `httpx` CLI was invoked with ProjectDiscovery flags),
//! failed commands were retried with the same broken arguments, and nobody
//! checked that the binary on `PATH` was the tool the pipeline expected.
//!
//! This module is the contract checked *before* a scanner runs:
//!
//! 1. **Identity** — the resolved binary is the tool the capability table
//!    describes (a version-banner marker must match when one is known).
//! 2. **Version** — the installed version is probed once per run and checked
//!    against the capability's minimum and against per-parameter version
//!    gates.
//! 3. **Arguments** — task parameters are validated against the capability
//!    table before execution, so an unsupported parameter fails fast with
//!    `INVALID_ARGUMENT` instead of failing inside the tool, repeatedly.
//! 4. **Failure memory** — failures are classified into the structured
//!    taxonomy below, each code carrying a recovery policy. Permanently
//!    failed (tool, input) signatures are persisted in a ledger so a later
//!    run — or a later wave of the same run — never replays them.
//!
//! The taxonomy is deliberately separate from [`super::bugbounty_error`]:
//! `BountyError` describes *workflow* failures, while [`ExecutionErrorCode`]
//! describes *tool execution* failures in the vocabulary the post-session
//! specification mandates, and converts into `BountyError` at the boundary.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::bugbounty_doctor::{self, ToolStatus};
use super::bugbounty_error::BountyError;

// --- error taxonomy ------------------------------------------------------------

/// Structured classification of a tool execution failure.
///
/// Every code carries a [`RecoveryPolicy`]: permanent failures are never
/// retried, transient failures get bounded retries with backoff, and
/// uncertain outcomes must be reconciled against actual state before any
/// retry — the same rule the submission manager applies to report
/// submissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExecutionErrorCode {
    /// The command line / parameters are wrong for this tool. Re-running
    /// the same invocation replays the same mistake.
    InvalidArgument,
    /// The installed tool does not support the requested operation (wrong
    /// binary identity, or a version too old for a gated parameter).
    UnsupportedOperation,
    /// The executable (or a runtime it needs) is not installed.
    MissingDependency,
    /// An input resource (target file, template path, wordlist) is absent.
    ResourceNotFound,
    /// The tool exceeded its time budget. The environment, not the
    /// invocation, is at fault, so a bounded retry is rational.
    Timeout,
    /// The OS or the target refused the operation on permission grounds.
    PermissionDenied,
    /// The browser/automation session behind the tool is gone or corrupt;
    /// state must be inspected before replaying anything through it.
    BrowserSessionError,
    /// The tool ran but its expected output artifact is missing or
    /// unparseable, so the run cannot be trusted as coverage.
    OutputValidationFailed,
    /// This exact action was already attempted and its outcome is recorded;
    /// repeating it adds risk, not information.
    DuplicateAction,
    /// No typed signal classified the failure.
    UnknownError,
}

/// What may be done after a failure with a given code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryPolicy {
    /// Never retry this invocation. Fix the cause first.
    NeverRetry,
    /// Retry a bounded number of times with exponential backoff.
    BoundedBackoff {
        /// Maximum total attempts, including the first.
        max_attempts: u32,
        /// Delay before the first retry; doubles each attempt.
        base_delay_ms: u64,
    },
    /// Inspect the recorded/actual state and reconcile before deciding;
    /// a blind retry is forbidden.
    ReconcileBeforeRetry,
}

impl ExecutionErrorCode {
    /// The spec-mandated wire name (`INVALID_ARGUMENT`, …).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidArgument => "INVALID_ARGUMENT",
            Self::UnsupportedOperation => "UNSUPPORTED_OPERATION",
            Self::MissingDependency => "MISSING_DEPENDENCY",
            Self::ResourceNotFound => "RESOURCE_NOT_FOUND",
            Self::Timeout => "TIMEOUT",
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::BrowserSessionError => "BROWSER_SESSION_ERROR",
            Self::OutputValidationFailed => "OUTPUT_VALIDATION_FAILED",
            Self::DuplicateAction => "DUPLICATE_ACTION",
            Self::UnknownError => "UNKNOWN_ERROR",
        }
    }

    /// The recovery policy this code mandates.
    pub fn recovery(&self) -> RecoveryPolicy {
        match self {
            Self::InvalidArgument
            | Self::UnsupportedOperation
            | Self::MissingDependency
            | Self::ResourceNotFound
            | Self::PermissionDenied
            | Self::OutputValidationFailed => RecoveryPolicy::NeverRetry,
            Self::Timeout => RecoveryPolicy::BoundedBackoff {
                max_attempts: 3,
                base_delay_ms: 1_000,
            },
            Self::UnknownError => RecoveryPolicy::BoundedBackoff {
                max_attempts: 2,
                base_delay_ms: 500,
            },
            Self::BrowserSessionError | Self::DuplicateAction => {
                RecoveryPolicy::ReconcileBeforeRetry
            }
        }
    }

    /// Whether retrying the same invocation can never succeed.
    pub fn is_permanent(&self) -> bool {
        matches!(self.recovery(), RecoveryPolicy::NeverRetry)
    }
}

/// One classified failure: the code, what happened, and the policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedFailure {
    /// Taxonomy code.
    pub code: ExecutionErrorCode,
    /// Human-readable detail (already safe to surface; callers redact).
    pub detail: String,
}

impl ClassifiedFailure {
    /// Build a classified failure.
    pub fn new(code: ExecutionErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }

    /// Whether this failure must never be replayed as-is.
    pub fn is_permanent(&self) -> bool {
        self.code.is_permanent()
    }

    /// Convert to the workflow error type at the module boundary.
    pub fn into_bounty_error(self, tool: &str) -> BountyError {
        match self.code {
            ExecutionErrorCode::MissingDependency => {
                BountyError::tool_not_found(tool, None, Vec::new())
            }
            ExecutionErrorCode::Timeout => BountyError::tool_timeout(tool, 0, None),
            ExecutionErrorCode::OutputValidationFailed => {
                BountyError::invalid_tool_output(tool, self.detail, None)
            }
            ExecutionErrorCode::PermissionDenied => {
                BountyError::authorization(format!("run {tool}"), self.detail, Vec::new())
            }
            ExecutionErrorCode::InvalidArgument => BountyError::validation(tool, self.detail, None),
            _ => BountyError::tool_execution(tool, self.detail),
        }
    }
}

/// Classify a workflow error into the execution taxonomy.
///
/// Typed payloads only — the same discipline as
/// [`super::bugbounty_error::classify_retry`]: a rendered message is never
/// substring-matched here.
pub fn classify_bounty_error(err: &BountyError) -> ExecutionErrorCode {
    match err {
        BountyError::ToolNotFound { .. } => ExecutionErrorCode::MissingDependency,
        BountyError::ToolTimeout { .. } => ExecutionErrorCode::Timeout,
        BountyError::InvalidToolOutput { .. } => ExecutionErrorCode::OutputValidationFailed,
        BountyError::Authorization { .. } | BountyError::OutOfScope { .. } => {
            ExecutionErrorCode::PermissionDenied
        }
        BountyError::Configuration { .. } => ExecutionErrorCode::InvalidArgument,
        BountyError::Validation { .. } => ExecutionErrorCode::OutputValidationFailed,
        BountyError::PrerequisiteNotMet { .. } | BountyError::DependencyCycle { .. } => {
            ExecutionErrorCode::UnsupportedOperation
        }
        _ => ExecutionErrorCode::UnknownError,
    }
}

/// Classify a process-spawn failure.
pub fn classify_spawn_error(err: &std::io::Error) -> ExecutionErrorCode {
    match err.kind() {
        std::io::ErrorKind::NotFound => ExecutionErrorCode::MissingDependency,
        std::io::ErrorKind::PermissionDenied => ExecutionErrorCode::PermissionDenied,
        _ => ExecutionErrorCode::UnknownError,
    }
}

// --- versions ------------------------------------------------------------------

/// A dotted tool version, compared component-wise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ToolVersion {
    /// Major component.
    pub major: u32,
    /// Minor component.
    pub minor: u32,
    /// Patch component.
    pub patch: u32,
}

impl ToolVersion {
    /// Construct a version.
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl std::fmt::Display for ToolVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Extract the first dotted version (`v1.2.3`, `1.2`) from tool output.
///
/// Version banners are noisy (ASCII art, URLs, build hashes); the first
/// `major.minor[.patch]` token is the most stable signal across the recon
/// toolchain. Returns `None` when the output carries no version at all.
pub fn parse_version(text: &str) -> Option<ToolVersion> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            // Candidate start: previous char must not be a digit or a dot
            // (so we do not start mid-number).
            let boundary = i == 0 || (!bytes[i - 1].is_ascii_digit() && bytes[i - 1] != b'.');
            if boundary {
                let mut j = i;
                let mut parts: Vec<u32> = Vec::new();
                loop {
                    let start = j;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    if start == j {
                        break;
                    }
                    match text[start..j].parse::<u32>() {
                        Ok(n) => parts.push(n),
                        Err(_) => break,
                    }
                    if j < bytes.len() && bytes[j] == b'.' {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if parts.len() >= 2 {
                    return Some(ToolVersion::new(
                        parts[0],
                        parts[1],
                        parts.get(2).copied().unwrap_or(0),
                    ));
                }
                i = j.max(i + 1);
                continue;
            }
        }
        i += 1;
    }
    None
}

// --- capability registry ---------------------------------------------------------

/// A constraint on one JSON task parameter of a tool.
#[derive(Clone, Copy, Debug)]
pub struct ParamRule {
    /// The parameter key in the task's JSON input.
    pub param: &'static str,
    /// The constraint the value must satisfy.
    pub constraint: ParamConstraint,
    /// Why the constraint exists (surfaced in validation failures).
    pub note: &'static str,
}

/// A parameter constraint checked before execution.
#[derive(Clone, Copy, Debug)]
pub enum ParamConstraint {
    /// Integer value must fall inside this inclusive range.
    IntRange { min: i64, max: i64 },
    /// Parameter exists only in tools at or above this version.
    MinVersion(ToolVersion),
    /// Parameter was removed at this version; using it is an error.
    RemovedIn(ToolVersion),
}

/// What the engine knows about one external tool before it runs it.
#[derive(Clone, Copy, Debug)]
pub struct ToolCapability {
    /// Binary name on `PATH`.
    pub binary: &'static str,
    /// Arguments that make the tool print its version and exit. Empty when
    /// the tool has no reliable version invocation — probing then reports
    /// presence only, honestly, instead of guessing.
    pub version_args: &'static [&'static str],
    /// Substring the version output must contain for the binary to be the
    /// tool this capability describes. This is the check that separates
    /// ProjectDiscovery's `httpx` from Python's unrelated `httpx` CLI.
    pub version_marker: Option<&'static str>,
    /// Oldest version the pipeline's parameter set is built against.
    pub min_version: Option<ToolVersion>,
    /// Parameter constraints validated before execution.
    pub param_rules: &'static [ParamRule],
}

const NO_RULES: &[ParamRule] = &[];
const HTTPX_RULES: &[ParamRule] = &[
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "httpx thread count must be a positive, bounded integer",
    },
    ParamRule {
        param: "timeout",
        constraint: ParamConstraint::IntRange { min: 1, max: 600 },
        note: "httpx per-request timeout is in seconds and must be bounded",
    },
];
const KATANA_RULES: &[ParamRule] = &[ParamRule {
    param: "depth",
    constraint: ParamConstraint::IntRange { min: 1, max: 10 },
    note: "katana crawl depth must be a small positive integer",
}];
const FFUF_RULES: &[ParamRule] = &[ParamRule {
    param: "threads",
    constraint: ParamConstraint::IntRange { min: 1, max: 500 },
    note: "ffuf thread count must be a positive, bounded integer",
}];

// Rules for the remaining registry tools (P-8). Every range is grounded
// in the tool's own parameter schema in `tool/<binary>.rs` (the schema
// documents the parameter and its default); the bounds are the
// executor's bounding interest, in the same style as the original three
// rule sets — a rule exists only where the tool's interface has a
// numeric parameter to bound.
const SUBFINDER_RULES: &[ParamRule] = &[ParamRule {
    param: "threads",
    constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
    note: "subfinder resolver thread count must be a positive, bounded integer",
}];
const AMASS_RULES: &[ParamRule] = &[ParamRule {
    param: "timeout",
    constraint: ParamConstraint::IntRange { min: 1, max: 120 },
    note: "amass timeout is in minutes and must be bounded",
}];
const DNSX_RULES: &[ParamRule] = &[
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "dnsx thread count must be a positive, bounded integer",
    },
    ParamRule {
        param: "timeout",
        constraint: ParamConstraint::IntRange { min: 1, max: 600 },
        note: "dnsx query timeout is in seconds and must be bounded",
    },
];
const HTTPROBE_RULES: &[ParamRule] = &[
    ParamRule {
        param: "timeout",
        constraint: ParamConstraint::IntRange { min: 1, max: 600 },
        note: "httprobe timeout is in seconds and must be bounded",
    },
    ParamRule {
        param: "concurrency",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "httprobe concurrency must be a positive, bounded integer",
    },
];
const GAU_RULES: &[ParamRule] = &[ParamRule {
    param: "threads",
    constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
    note: "gau thread count must be a positive, bounded integer",
}];
const WAYBACKURLS_RULES: &[ParamRule] = &[ParamRule {
    param: "limit",
    constraint: ParamConstraint::IntRange {
        min: 1,
        max: 100_000,
    },
    note: "waybackurls result limit must be a positive, bounded integer",
}];
const FEROXBUSTER_RULES: &[ParamRule] = &[
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 500 },
        note: "feroxbuster thread count must be a positive, bounded integer",
    },
    ParamRule {
        param: "depth",
        constraint: ParamConstraint::IntRange { min: 1, max: 10 },
        note: "feroxbuster recursion depth must be a small positive integer",
    },
];
const GOSPIDER_RULES: &[ParamRule] = &[
    ParamRule {
        param: "depth",
        constraint: ParamConstraint::IntRange { min: 1, max: 10 },
        note: "gospider crawl depth must be a small positive integer",
    },
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "gospider thread count must be a positive, bounded integer",
    },
];
const NUCLEI_RULES: &[ParamRule] = &[
    ParamRule {
        param: "rate_limit",
        constraint: ParamConstraint::IntRange {
            min: 1,
            max: 10_000,
        },
        note: "nuclei rate limit (requests per second) must be a positive, bounded integer",
    },
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "nuclei thread count must be a positive, bounded integer",
    },
];
const NIKTO_RULES: &[ParamRule] = &[
    ParamRule {
        param: "port",
        constraint: ParamConstraint::IntRange {
            min: 1,
            max: 65_535,
        },
        note: "nikto port must be a valid TCP port",
    },
    ParamRule {
        param: "timeout",
        constraint: ParamConstraint::IntRange { min: 1, max: 600 },
        note: "nikto timeout is in seconds and must be bounded",
    },
];
const DALFOX_RULES: &[ParamRule] = &[
    ParamRule {
        param: "timeout",
        constraint: ParamConstraint::IntRange { min: 1, max: 600 },
        note: "dalfox timeout is in seconds and must be bounded",
    },
    ParamRule {
        param: "concurrency",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "dalfox concurrency must be a positive, bounded integer",
    },
];
const CORSY_RULES: &[ParamRule] = &[
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "corsy thread count must be a positive, bounded integer",
    },
    ParamRule {
        param: "timeout",
        constraint: ParamConstraint::IntRange { min: 1, max: 600 },
        note: "corsy timeout is in seconds and must be bounded",
    },
];
const CRLFUZZ_RULES: &[ParamRule] = &[
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "crlfuzz thread count must be a positive, bounded integer",
    },
    ParamRule {
        param: "timeout",
        constraint: ParamConstraint::IntRange { min: 1, max: 600 },
        note: "crlfuzz timeout is in seconds and must be bounded",
    },
];
const SQLMAP_RULES: &[ParamRule] = &[
    ParamRule {
        param: "level",
        constraint: ParamConstraint::IntRange { min: 1, max: 5 },
        note: "sqlmap test level is defined by the tool as 1-5",
    },
    ParamRule {
        param: "risk",
        constraint: ParamConstraint::IntRange { min: 1, max: 3 },
        note: "sqlmap risk level is defined by the tool as 1-3",
    },
    ParamRule {
        param: "threads",
        constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
        note: "sqlmap thread count must be a positive, bounded integer",
    },
];
const GOBUSTER_RULES: &[ParamRule] = &[ParamRule {
    param: "threads",
    constraint: ParamConstraint::IntRange { min: 1, max: 1000 },
    note: "gobuster thread count must be a positive, bounded integer",
}];

/// Tools whose interface has no numeric parameter to bound, with the
/// reason recorded instead of an invented rule (the table's doctrine:
/// a rule is declared only when the constraint is a property of the
/// tool's own interface). The registry coverage test asserts every
/// registered tool has rules or an entry here.
pub const PARAM_RULE_EXEMPTIONS: &[(&str, &str)] = &[(
    "assetfinder",
    "assetfinder's interface is a domain plus boolean flags (subs_only, silent); it has no numeric parameter",
)];

/// Capability table for every tool the orchestrator can run as a task.
///
/// Entries stay conservative on purpose: a rule is declared only when the
/// constraint is a property of the tool's own interface (a numeric range
/// the executor itself must respect, a version banner shape), never an
/// invented compatibility claim.
pub fn capability(binary: &str) -> Option<ToolCapability> {
    // Canonicalize to the 'static literal so capability entries can carry
    // the name without lifetime plumbing.
    let binary: &'static str = match binary {
        "subfinder" => "subfinder",
        "httpx" => "httpx",
        "nuclei" => "nuclei",
        "katana" => "katana",
        "dnsx" => "dnsx",
        "amass" => "amass",
        "gau" => "gau",
        "feroxbuster" => "feroxbuster",
        "dalfox" => "dalfox",
        "nikto" => "nikto",
        "sqlmap" => "sqlmap",
        "ffuf" => "ffuf",
        "assetfinder" => "assetfinder",
        "waybackurls" => "waybackurls",
        "httprobe" => "httprobe",
        "gospider" => "gospider",
        "corsy" => "corsy",
        "crlfuzz" => "crlfuzz",
        "gobuster" => "gobuster",
        _ => return None,
    };
    let cap = match binary {
        "subfinder" => ToolCapability {
            binary,
            version_args: &["-version"],
            version_marker: Some("Current Version"),
            min_version: None,
            param_rules: SUBFINDER_RULES,
        },
        "httpx" => ToolCapability {
            binary,
            version_args: &["-version"],
            // ProjectDiscovery httpx prints "Current Version: …" under its
            // banner; Python's httpx CLI prints neither the banner nor this
            // line, which is exactly the mix-up that produced unsupported-
            // flag failures in the field.
            version_marker: Some("Current Version"),
            min_version: None,
            param_rules: HTTPX_RULES,
        },
        "nuclei" => ToolCapability {
            binary,
            version_args: &["-version"],
            version_marker: Some("Nuclei Engine"),
            min_version: None,
            param_rules: NUCLEI_RULES,
        },
        "katana" => ToolCapability {
            binary,
            version_args: &["-version"],
            version_marker: Some("Current Version"),
            min_version: None,
            param_rules: KATANA_RULES,
        },
        "dnsx" => ToolCapability {
            binary,
            version_args: &["-version"],
            version_marker: Some("Current Version"),
            min_version: None,
            param_rules: DNSX_RULES,
        },
        "amass" => ToolCapability {
            binary,
            version_args: &["-version"],
            version_marker: None,
            min_version: None,
            param_rules: AMASS_RULES,
        },
        "gau" => ToolCapability {
            binary,
            version_args: &["--version"],
            version_marker: None,
            min_version: None,
            param_rules: GAU_RULES,
        },
        "feroxbuster" => ToolCapability {
            binary,
            version_args: &["--version"],
            version_marker: Some("feroxbuster"),
            min_version: None,
            param_rules: FEROXBUSTER_RULES,
        },
        "dalfox" => ToolCapability {
            binary,
            version_args: &["version"],
            version_marker: None,
            min_version: None,
            param_rules: DALFOX_RULES,
        },
        "nikto" => ToolCapability {
            binary,
            version_args: &["-Version"],
            version_marker: Some("Nikto"),
            min_version: None,
            param_rules: NIKTO_RULES,
        },
        "sqlmap" => ToolCapability {
            binary,
            version_args: &["--version"],
            version_marker: None,
            min_version: None,
            param_rules: SQLMAP_RULES,
        },
        "ffuf" => ToolCapability {
            binary,
            version_args: &["-V"],
            version_marker: Some("ffuf version"),
            min_version: None,
            param_rules: FFUF_RULES,
        },
        // Tools with no reliable version invocation: presence is probed,
        // the version is honestly reported as unknown.
        "assetfinder" => ToolCapability {
            binary,
            version_args: &[],
            version_marker: None,
            min_version: None,
            // No numeric parameter exists to bound; see
            // PARAM_RULE_EXEMPTIONS.
            param_rules: NO_RULES,
        },
        "waybackurls" => ToolCapability {
            binary,
            version_args: &[],
            version_marker: None,
            min_version: None,
            param_rules: WAYBACKURLS_RULES,
        },
        "httprobe" => ToolCapability {
            binary,
            version_args: &[],
            version_marker: None,
            min_version: None,
            param_rules: HTTPROBE_RULES,
        },
        "gospider" => ToolCapability {
            binary,
            version_args: &[],
            version_marker: None,
            min_version: None,
            param_rules: GOSPIDER_RULES,
        },
        "corsy" => ToolCapability {
            binary,
            version_args: &[],
            version_marker: None,
            min_version: None,
            param_rules: CORSY_RULES,
        },
        "crlfuzz" => ToolCapability {
            binary,
            version_args: &[],
            version_marker: None,
            min_version: None,
            param_rules: CRLFUZZ_RULES,
        },
        "gobuster" => ToolCapability {
            binary,
            version_args: &[],
            version_marker: None,
            min_version: None,
            param_rules: GOBUSTER_RULES,
        },
        _ => return None,
    };
    Some(cap)
}

// --- probing -------------------------------------------------------------------

/// Outcome of probing one tool before execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    /// Present, identity verified (or no marker known), version acceptable.
    Ready,
    /// Not on `PATH`.
    Missing,
    /// A binary with this name exists but its version output does not match
    /// the marker of the tool the pipeline expects.
    IdentityMismatch,
    /// Present but older than the capability's minimum version.
    VersionTooOld,
    /// The version invocation itself failed; presence is all that is known.
    ProbeFailed,
}

/// A completed probe of one tool.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolProbe {
    /// Binary that was probed.
    pub binary: String,
    /// Probe outcome.
    pub status: ProbeStatus,
    /// Resolved path, when present.
    pub path: Option<String>,
    /// Parsed version, when the tool reported one.
    pub version: Option<ToolVersion>,
    /// Raw version output (bounded), kept for the run report.
    pub version_output: String,
    /// One-line explanation of the outcome.
    pub detail: String,
}

impl ToolProbe {
    /// Whether execution may proceed against this tool.
    pub fn is_ready(&self) -> bool {
        matches!(self.status, ProbeStatus::Ready | ProbeStatus::ProbeFailed)
    }

    /// The classified failure this probe represents, when not ready.
    pub fn failure(&self) -> Option<ClassifiedFailure> {
        match self.status {
            ProbeStatus::Missing => Some(ClassifiedFailure::new(
                ExecutionErrorCode::MissingDependency,
                self.detail.clone(),
            )),
            ProbeStatus::IdentityMismatch | ProbeStatus::VersionTooOld => {
                Some(ClassifiedFailure::new(
                    ExecutionErrorCode::UnsupportedOperation,
                    self.detail.clone(),
                ))
            }
            _ => None,
        }
    }
}

/// Judge a probe from its raw signals. Pure, so the judgement is testable
/// without installing the toolchain.
pub fn evaluate_probe(
    cap: &ToolCapability,
    status: &ToolStatus,
    version_output: Option<&str>,
) -> ToolProbe {
    match status {
        ToolStatus::Missing => ToolProbe {
            binary: cap.binary.to_string(),
            status: ProbeStatus::Missing,
            path: None,
            version: None,
            version_output: String::new(),
            detail: format!("{} is not installed (not found on PATH)", cap.binary),
        },
        ToolStatus::Present { path } => {
            let output = version_output.unwrap_or("");
            let version = parse_version(output);
            if let Some(marker) = cap.version_marker
                && !output.is_empty()
                && !output.contains(marker)
            {
                return ToolProbe {
                    binary: cap.binary.to_string(),
                    status: ProbeStatus::IdentityMismatch,
                    path: Some(path.clone()),
                    version,
                    version_output: bound_output(output),
                    detail: format!(
                        "binary at {path} does not identify as {} (version output lacks '{marker}'); \
                         a different tool with the same name is installed",
                        cap.binary
                    ),
                };
            }
            if let (Some(min), Some(found)) = (cap.min_version, version)
                && found < min
            {
                return ToolProbe {
                    binary: cap.binary.to_string(),
                    status: ProbeStatus::VersionTooOld,
                    path: Some(path.clone()),
                    version,
                    version_output: bound_output(output),
                    detail: format!(
                        "{} {found} is older than the required minimum {min}",
                        cap.binary
                    ),
                };
            }
            let (status, detail) = if cap.version_args.is_empty() {
                (
                    ProbeStatus::Ready,
                    format!(
                        "{} present at {path}; no version probe available",
                        cap.binary
                    ),
                )
            } else if version_output.is_none() {
                (
                    ProbeStatus::ProbeFailed,
                    format!(
                        "{} present at {path}; its version invocation failed, version unknown",
                        cap.binary
                    ),
                )
            } else {
                (
                    ProbeStatus::Ready,
                    match version {
                        Some(v) => format!("{} {v} present at {path}", cap.binary),
                        None => format!(
                            "{} present at {path}; version output carried no parseable version",
                            cap.binary
                        ),
                    },
                )
            };
            ToolProbe {
                binary: cap.binary.to_string(),
                status,
                path: Some(path.clone()),
                version,
                version_output: bound_output(output),
                detail,
            }
        }
    }
}

fn bound_output(output: &str) -> String {
    let mut out = output.trim().to_string();
    if out.len() > 512 {
        let mut end = 512;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

/// Probe one tool: resolve it on `PATH`, then run its version invocation
/// with a short timeout. Never panics; every failure mode lands in the
/// returned [`ToolProbe`].
pub async fn probe_tool(binary: &str) -> ToolProbe {
    let Some(cap) = capability(binary) else {
        return ToolProbe {
            binary: binary.to_string(),
            status: ProbeStatus::ProbeFailed,
            path: None,
            version: None,
            version_output: String::new(),
            detail: format!("no capability entry for '{binary}'; presence only"),
        };
    };
    let status = bugbounty_doctor::which(binary);
    if matches!(status, ToolStatus::Missing) || cap.version_args.is_empty() {
        return evaluate_probe(&cap, &status, None);
    }
    let program = super::tool::recon_common::resolve_program(binary);
    let mut command = tokio::process::Command::new(&program);
    crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
    let run = command
        .args(cap.version_args)
        .stdin(std::process::Stdio::null())
        .output();
    let output = match tokio::time::timeout(std::time::Duration::from_secs(5), run).await {
        Ok(Ok(out)) => Some(
            String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr),
        ),
        _ => None,
    };
    evaluate_probe(&cap, &status, output.as_deref())
}

// --- argument validation ---------------------------------------------------------

/// Validate one task's JSON parameters against the capability table and
/// the probed version. Returns the classified failures; an empty vector
/// means the invocation may proceed.
///
/// This is the pre-execution gate that turns "the tool rejected our flag"
/// into a failure recorded *before* any traffic is sent.
pub fn validate_invocation(
    cap: &ToolCapability,
    version: Option<ToolVersion>,
    input: &Value,
) -> Vec<ClassifiedFailure> {
    let mut failures = Vec::new();
    let Some(obj) = input.as_object() else {
        return failures;
    };
    for rule in cap.param_rules {
        let Some(value) = obj.get(rule.param) else {
            continue;
        };
        match rule.constraint {
            ParamConstraint::IntRange { min, max } => {
                let ok = value
                    .as_i64()
                    .or_else(|| value.as_u64().map(|n| n as i64))
                    .is_some_and(|n| (min..=max).contains(&n));
                if !ok {
                    failures.push(ClassifiedFailure::new(
                        ExecutionErrorCode::InvalidArgument,
                        format!(
                            "parameter '{}' for {} must be an integer in [{min}, {max}] ({}); got {value}",
                            rule.param, cap.binary, rule.note
                        ),
                    ));
                }
            }
            ParamConstraint::MinVersion(required) => {
                if let Some(found) = version
                    && found < required
                {
                    failures.push(ClassifiedFailure::new(
                        ExecutionErrorCode::UnsupportedOperation,
                        format!(
                            "parameter '{}' for {} requires version >= {required} ({}); installed is {found}",
                            rule.param, cap.binary, rule.note
                        ),
                    ));
                }
            }
            ParamConstraint::RemovedIn(removed) => {
                if let Some(found) = version
                    && found >= removed
                {
                    failures.push(ClassifiedFailure::new(
                        ExecutionErrorCode::InvalidArgument,
                        format!(
                            "parameter '{}' for {} was removed in {removed} ({}); installed is {found}",
                            rule.param, cap.binary, rule.note
                        ),
                    ));
                }
            }
        }
    }
    failures
}

// --- failed-signature ledger -------------------------------------------------------

/// Canonical form of a tool input for signature purposes: JSON with object
/// keys sorted recursively, so two semantically identical inputs hash
/// identically regardless of construction order.
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json(&map[*k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// The stable signature of one (tool, input) invocation.
pub fn invocation_signature(tool: &str, input: &Value) -> String {
    let digest = Sha256::digest(format!("{tool}\n{}", canonical_json(input)).as_bytes());
    hex::encode(digest)
}

/// One permanently failed invocation, remembered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailedSignature {
    /// Tool that failed.
    pub tool: String,
    /// Invocation signature (see [`invocation_signature`]).
    pub signature: String,
    /// Taxonomy code of the failure.
    pub code: String,
    /// Detail recorded at failure time.
    pub detail: String,
    /// RFC 3339 timestamp of the first failure.
    pub failed_at: String,
    /// How many times this signature has been recorded failing.
    pub attempts: u32,
}

/// Persistent memory of permanently failed invocations.
///
/// The ledger is what makes "never re-run a command with arguments that
/// already failed" survive a restart: it lives in the run directory next
/// to `state.json` and is consulted before every tool call.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FailedSignatureLedger {
    /// Recorded permanent failures.
    pub entries: Vec<FailedSignature>,
}

impl FailedSignatureLedger {
    /// Ledger file name inside a run directory.
    pub const FILE_NAME: &'static str = "failed-signatures.json";

    /// Load the ledger from a run directory; a missing file is an empty
    /// ledger, a corrupt one is an error (silently forgetting permanent
    /// failures would replay them).
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(Self::FILE_NAME);
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes =
            std::fs::read(&path).map_err(|e| anyhow!("failed to read {}: {e}", path.display()))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| anyhow!("failed-signature ledger is corrupt: {e}"))
    }

    /// Persist the ledger (temp file + rename, like the workflow state).
    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = dir.join(Self::FILE_NAME);
        let tmp = dir.join(format!(".{}.tmp", Self::FILE_NAME));
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)
            .map_err(|e| anyhow!("failed to write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .map_err(|e| anyhow!("failed to replace {}: {e}", path.display()))?;
        Ok(())
    }

    /// The recorded failure for this invocation, if it already failed
    /// permanently.
    pub fn lookup(&self, tool: &str, input: &Value) -> Option<&FailedSignature> {
        let signature = invocation_signature(tool, input);
        self.entries
            .iter()
            .find(|e| e.tool == tool && e.signature == signature)
    }

    /// Record a failure. Only permanent codes are remembered — a transient
    /// timeout must not blacklist an invocation forever. Returns `true`
    /// when the entry was recorded.
    pub fn record(&mut self, tool: &str, input: &Value, failure: &ClassifiedFailure) -> bool {
        if !failure.is_permanent() {
            return false;
        }
        let signature = invocation_signature(tool, input);
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.tool == tool && e.signature == signature)
        {
            existing.attempts += 1;
            return true;
        }
        self.entries.push(FailedSignature {
            tool: tool.to_string(),
            signature,
            code: failure.code.as_str().to_string(),
            detail: failure.detail.clone(),
            failed_at: chrono::Utc::now().to_rfc3339(),
            attempts: 1,
        });
        true
    }

    /// Number of remembered permanent failures.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the ledger is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Per-run probe cache: a tool is probed once, then the verdict is shared
/// by every task in the run.
#[derive(Debug, Default)]
pub struct ProbeCache {
    probes: HashMap<String, ToolProbe>,
}

impl ProbeCache {
    /// Create an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the cached probe for a tool, probing on first use.
    pub async fn get(&mut self, binary: &str) -> ToolProbe {
        if let Some(probe) = self.probes.get(binary) {
            return probe.clone();
        }
        let probe = probe_tool(binary).await;
        self.probes.insert(binary.to_string(), probe.clone());
        probe
    }

    /// All probes taken so far (for the run report).
    pub fn all(&self) -> Vec<ToolProbe> {
        let mut out: Vec<ToolProbe> = self.probes.values().cloned().collect();
        out.sort_by(|a, b| a.binary.cmp(&b.binary));
        out
    }
}

/// Default ledger path helper for callers that only have a directory.
pub fn ledger_path(dir: &Path) -> PathBuf {
    dir.join(FailedSignatureLedger::FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn taxonomy_codes_match_the_spec_vocabulary() {
        let codes = [
            (ExecutionErrorCode::InvalidArgument, "INVALID_ARGUMENT"),
            (
                ExecutionErrorCode::UnsupportedOperation,
                "UNSUPPORTED_OPERATION",
            ),
            (ExecutionErrorCode::MissingDependency, "MISSING_DEPENDENCY"),
            (ExecutionErrorCode::ResourceNotFound, "RESOURCE_NOT_FOUND"),
            (ExecutionErrorCode::Timeout, "TIMEOUT"),
            (ExecutionErrorCode::PermissionDenied, "PERMISSION_DENIED"),
            (
                ExecutionErrorCode::BrowserSessionError,
                "BROWSER_SESSION_ERROR",
            ),
            (
                ExecutionErrorCode::OutputValidationFailed,
                "OUTPUT_VALIDATION_FAILED",
            ),
            (ExecutionErrorCode::DuplicateAction, "DUPLICATE_ACTION"),
            (ExecutionErrorCode::UnknownError, "UNKNOWN_ERROR"),
        ];
        for (code, name) in codes {
            assert_eq!(code.as_str(), name);
        }
    }

    #[test]
    fn permanent_codes_are_never_retried_and_transient_codes_are_bounded() {
        for code in [
            ExecutionErrorCode::InvalidArgument,
            ExecutionErrorCode::UnsupportedOperation,
            ExecutionErrorCode::MissingDependency,
            ExecutionErrorCode::ResourceNotFound,
            ExecutionErrorCode::PermissionDenied,
            ExecutionErrorCode::OutputValidationFailed,
        ] {
            assert!(code.is_permanent(), "{code:?} must be permanent");
            assert_eq!(code.recovery(), RecoveryPolicy::NeverRetry);
        }
        assert!(!ExecutionErrorCode::Timeout.is_permanent());
        assert!(matches!(
            ExecutionErrorCode::Timeout.recovery(),
            RecoveryPolicy::BoundedBackoff { .. }
        ));
        // Uncertain outcomes reconcile; they never blind-retry.
        assert_eq!(
            ExecutionErrorCode::DuplicateAction.recovery(),
            RecoveryPolicy::ReconcileBeforeRetry
        );
        assert_eq!(
            ExecutionErrorCode::BrowserSessionError.recovery(),
            RecoveryPolicy::ReconcileBeforeRetry
        );
    }

    #[test]
    fn parse_version_reads_banners_and_ignores_noise() {
        assert_eq!(
            parse_version("[INF] Current Version: 1.6.9"),
            Some(ToolVersion::new(1, 6, 9))
        );
        assert_eq!(
            parse_version("Nuclei Engine Version: v3.11.1"),
            Some(ToolVersion::new(3, 11, 1))
        );
        assert_eq!(
            parse_version("ffuf version: 2.1.0"),
            Some(ToolVersion::new(2, 1, 0))
        );
        assert_eq!(parse_version("1.2"), Some(ToolVersion::new(1, 2, 0)));
        assert_eq!(parse_version("no version here"), None);
        // An IP address is not the first version in a banner that leads
        // with prose; the parser takes the first dotted token, which for
        // a version line is the version. A bare date-like token also
        // parses — acceptable: callers only compare against minimums.
        assert_eq!(
            parse_version("built 2024.01.15"),
            Some(ToolVersion::new(2024, 1, 15))
        );
    }

    #[test]
    fn probe_detects_the_python_httpx_identity_mismatch() {
        let cap = capability("httpx").unwrap();
        // Python httpx answers `--version`-style probes with its own
        // banner; the ProjectDiscovery marker is absent.
        let probe = evaluate_probe(
            &cap,
            &ToolStatus::Present {
                path: "/usr/bin/httpx".into(),
            },
            Some("httpx 0.28.1 (Python 3.12)"),
        );
        assert_eq!(probe.status, ProbeStatus::IdentityMismatch);
        assert!(!probe.is_ready());
        assert_eq!(
            probe.failure().unwrap().code,
            ExecutionErrorCode::UnsupportedOperation
        );
        // The genuine tool carries the marker.
        let probe = evaluate_probe(
            &cap,
            &ToolStatus::Present {
                path: "/home/user/go/bin/httpx".into(),
            },
            Some("[INF] Current Version: 1.6.9"),
        );
        assert_eq!(probe.status, ProbeStatus::Ready);
        assert_eq!(probe.version, Some(ToolVersion::new(1, 6, 9)));
    }

    #[test]
    fn probe_reports_missing_and_unversioned_tools_honestly() {
        let cap = capability("nuclei").unwrap();
        let probe = evaluate_probe(&cap, &ToolStatus::Missing, None);
        assert_eq!(probe.status, ProbeStatus::Missing);
        assert_eq!(
            probe.failure().unwrap().code,
            ExecutionErrorCode::MissingDependency
        );
        // waybackurls has no version invocation: presence is enough, and
        // the probe must not invent a version.
        let cap = capability("waybackurls").unwrap();
        let probe = evaluate_probe(
            &cap,
            &ToolStatus::Present {
                path: "/usr/local/bin/waybackurls".into(),
            },
            None,
        );
        assert_eq!(probe.status, ProbeStatus::Ready);
        assert_eq!(probe.version, None);
    }

    #[test]
    fn validation_rejects_bad_numeric_parameters_before_execution() {
        let cap = capability("httpx").unwrap();
        let failures = validate_invocation(&cap, None, &json!({"threads": "fifty"}));
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].code, ExecutionErrorCode::InvalidArgument);
        let failures = validate_invocation(&cap, None, &json!({"timeout": 99999}));
        assert_eq!(failures.len(), 1);
        assert!(validate_invocation(&cap, None, &json!({"threads": 50, "timeout": 30})).is_empty());
        assert!(validate_invocation(&cap, None, &json!({"targets": ["a"]})).is_empty());
    }

    #[test]
    fn validation_enforces_version_gated_parameters() {
        static RULES: &[ParamRule] = &[ParamRule {
            param: "new_flag",
            constraint: ParamConstraint::MinVersion(ToolVersion::new(2, 0, 0)),
            note: "added in v2",
        }];
        let cap = ToolCapability {
            binary: "demo",
            version_args: &[],
            version_marker: None,
            min_version: None,
            param_rules: RULES,
        };
        let failures = validate_invocation(
            &cap,
            Some(ToolVersion::new(1, 5, 0)),
            &json!({"new_flag": true}),
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].code, ExecutionErrorCode::UnsupportedOperation);
        assert!(
            validate_invocation(
                &cap,
                Some(ToolVersion::new(2, 1, 0)),
                &json!({"new_flag": true})
            )
            .is_empty()
        );
        // Unknown version: the gate cannot judge, so it does not block.
        assert!(validate_invocation(&cap, None, &json!({"new_flag": true})).is_empty());
    }

    #[test]
    fn validation_applies_the_extended_rule_sets() {
        // sqlmap's level/risk bounds are the tool's own (1-5 / 1-3).
        let cap = capability("sqlmap").unwrap();
        assert!(validate_invocation(&cap, None, &json!({"level": 3, "risk": 2})).is_empty());
        assert!(
            !validate_invocation(&cap, None, &json!({"level": 9})).is_empty(),
            "level above sqlmap's own maximum must be rejected before execution"
        );
        assert!(
            !validate_invocation(&cap, None, &json!({"risk": 0})).is_empty(),
            "risk below sqlmap's own minimum must be rejected before execution"
        );
        // A bounded threads rule on a formerly rule-less tool.
        let cap = capability("nuclei").unwrap();
        assert!(!validate_invocation(&cap, None, &json!({"threads": 0})).is_empty());
        assert!(
            validate_invocation(&cap, None, &json!({"threads": 25, "rate_limit": 150})).is_empty()
        );
    }

    #[test]
    fn registry_has_param_rules_or_a_recorded_exemption_for_every_tool() {
        // P-8: 19/19 coverage. Every tool the orchestrator can run has
        // parameter rules, or a recorded exemption explaining why its
        // interface has nothing numeric to bound.
        const ALL_TOOLS: &[&str] = &[
            "subfinder",
            "httpx",
            "nuclei",
            "katana",
            "dnsx",
            "amass",
            "gau",
            "feroxbuster",
            "dalfox",
            "nikto",
            "sqlmap",
            "ffuf",
            "assetfinder",
            "waybackurls",
            "httprobe",
            "gospider",
            "corsy",
            "crlfuzz",
            "gobuster",
        ];
        assert_eq!(ALL_TOOLS.len(), 19);
        for binary in ALL_TOOLS {
            let cap = capability(binary).unwrap_or_else(|| panic!("{binary} must be registered"));
            let exempt = PARAM_RULE_EXEMPTIONS.iter().any(|(name, _)| name == binary);
            assert!(
                !cap.param_rules.is_empty() || exempt,
                "{binary} has neither param rules nor a recorded exemption"
            );
            if exempt {
                assert!(
                    cap.param_rules.is_empty(),
                    "{binary} is exempt and must not also carry rules"
                );
            }
            // Every declared rule must be satisfiable: an empty range
            // would reject all input.
            for rule in cap.param_rules {
                if let ParamConstraint::IntRange { min, max } = rule.constraint {
                    assert!(min <= max, "{binary}.{} has an empty range", rule.param);
                }
            }
        }
    }

    #[test]
    fn ledger_remembers_only_permanent_failures() {
        let mut ledger = FailedSignatureLedger::default();
        let input = json!({"targets": ["https://example.test"], "threads": 50});
        let permanent =
            ClassifiedFailure::new(ExecutionErrorCode::InvalidArgument, "bad threads value");
        assert!(ledger.record("httpx", &input, &permanent));
        assert_eq!(ledger.len(), 1);
        assert!(ledger.lookup("httpx", &input).is_some());
        // Key order in the JSON object must not change the signature.
        let reordered = json!({"threads": 50, "targets": ["https://example.test"]});
        assert!(ledger.lookup("httpx", &reordered).is_some());
        // A transient timeout is not remembered.
        let transient = ClassifiedFailure::new(ExecutionErrorCode::Timeout, "slow");
        assert!(!ledger.record("httpx", &json!({"targets": ["x"]}), &transient));
        assert_eq!(ledger.len(), 1);
        // Recording the same failure again counts the attempt.
        assert!(ledger.record("httpx", &input, &permanent));
        assert_eq!(ledger.lookup("httpx", &input).unwrap().attempts, 2);
    }

    #[test]
    fn ledger_round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = FailedSignatureLedger::default();
        ledger.record(
            "nuclei",
            &json!({"targets": ["https://example.test"]}),
            &ClassifiedFailure::new(ExecutionErrorCode::OutputValidationFailed, "no output file"),
        );
        ledger.save(dir.path()).unwrap();
        let loaded = FailedSignatureLedger::load(dir.path()).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.entries[0].code, "OUTPUT_VALIDATION_FAILED");
        // A fresh directory loads as an empty ledger, not an error.
        let empty_dir = tempfile::tempdir().unwrap();
        assert!(
            FailedSignatureLedger::load(empty_dir.path())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn bounty_errors_classify_into_the_taxonomy() {
        assert_eq!(
            classify_bounty_error(&BountyError::tool_not_found("x", None, vec![])),
            ExecutionErrorCode::MissingDependency
        );
        assert_eq!(
            classify_bounty_error(&BountyError::tool_timeout("x", 5, None)),
            ExecutionErrorCode::Timeout
        );
        assert_eq!(
            classify_bounty_error(&BountyError::invalid_tool_output("x", "bad", None)),
            ExecutionErrorCode::OutputValidationFailed
        );
        assert_eq!(
            classify_spawn_error(&std::io::Error::from(std::io::ErrorKind::NotFound)),
            ExecutionErrorCode::MissingDependency
        );
    }

    #[test]
    fn every_supported_task_tool_has_a_capability_entry() {
        for tool in super::super::tool::bounty_bridge::SUPPORTED_TASK_TOOLS {
            assert!(
                capability(tool).is_some(),
                "missing capability entry for {tool}"
            );
        }
    }
}
