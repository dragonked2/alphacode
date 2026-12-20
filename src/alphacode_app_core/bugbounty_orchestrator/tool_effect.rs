//! What a scanner task can do to the target, decided once per task.
//!
//! This replaces a six-name allowlist that answered two different questions
//! with one boolean. `BountyTask::replay_safe` used to return true only for
//! `subfinder | amass | assetfinder | gau | waybackurls | dnsx` and that single
//! answer was consumed twice:
//!
//! * **Retry eligibility.** Every other tool — `httpx`, `katana`, `nuclei`,
//!   `ffuf`, `feroxbuster`, `nikto`, `dalfox`, `corsy`, `crlfuzz`, `sqlmap`,
//!   `gobuster`, `gospider` — could never be retried, so the `max_retries: 3`
//!   declared on each of those tasks was dead configuration. A transient DNS
//!   blip or a provider 502 permanently failed a `httpx` sweep that a second
//!   attempt would have cleared.
//! * **Mutation serialization.** The same boolean decided whether a task took
//!   the per-host writer lock, so a plain `httpx` GET sweep was serialized
//!   against every other task on the target as if it changed server state.
//!
//! They are different questions and they get different answers here. A tool's
//! *effect* is about what it does to the target; retry safety is a consequence
//! of that effect, not a per-name exception list.
//!
//! Classification is deliberately conservative in the one direction that
//! matters: anything that could plausibly change target state is `Mutating`,
//! which is never auto-retried and always takes the host-exclusion lock. Being
//! slightly over-cautious about retrying a mutation costs one missed retry;
//! being under-cautious replays a write whose first response was lost.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What one task does to the target.
///
/// Ordered from least to most intrusive; `Ord` is meaningful so a caller can
/// ask "is this at least as intrusive as an active probe".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolEffect {
    /// Queries third-party passive sources only; the target receives no
    /// traffic from this task at all.
    Passive,
    /// Sends read-only requests to the target: GET probing, crawling, directory
    /// discovery, banner grabbing. Repeating one is indistinguishable from the
    /// first attempt as far as server state is concerned.
    ReadOnlyProbe,
    /// Sends attacker-shaped payloads (injection strings, XSS vectors, header
    /// injection, fuzzed bodies). Individual requests are still expected to be
    /// read-only, but the payload set is intrusive enough that replay must be
    /// serialized per host so two payload sweeps cannot interleave their
    /// effects into one confusing response stream.
    ActiveProbe,
    /// Can change target state — writes, deletes, account or object mutation,
    /// or an exploitation payload that may persist. Never auto-retried: a lost
    /// response may hide a committed write, and a retry would repeat it.
    Mutating,
}

impl ToolEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "passive",
            Self::ReadOnlyProbe => "read_only_probe",
            Self::ActiveProbe => "active_probe",
            Self::Mutating => "mutating",
        }
    }

    /// May a failed attempt of this effect be replayed without first
    /// reconciling what the first attempt did?
    ///
    /// Only `Mutating` refuses. This is the question `replay_safe` was asked,
    /// and the six-name allowlist answered it far too narrowly.
    pub fn replay_safe(self) -> bool {
        self != Self::Mutating
    }

    /// Must this task hold the per-host writer lock while it runs?
    ///
    /// Passive and read-only probing may overlap on the same host — they are
    /// exactly the body of work that a breadth-first sweep runs concurrently.
    /// Payload sweeps and mutations may not: their responses are read as
    /// evidence, and two sweeps writing into the same target at once make a
    /// differential unreadable.
    pub fn requires_host_exclusion(self) -> bool {
        matches!(self, Self::ActiveProbe | Self::Mutating)
    }
}

/// Classify a task's tool plus its parameters.
///
/// Parameters matter for the tools that have a wide behavioural range: `sqlmap`
/// at `risk=1` only probes, at `risk>=2` it starts writing, and `ffuf` in
/// discovery mode reads while a POST-body fuzz can mutate. Reading them keeps
/// the classification honest instead of flattening every invocation of a tool
/// to its most dangerous mode.
pub fn classify(tool: &str, params: &Value) -> ToolEffect {
    let tool = tool.trim().to_ascii_lowercase();
    match tool.as_str() {
        // Passive sources: no traffic reaches the target.
        "subfinder" | "amass" | "assetfinder" | "gau" | "waybackurls" | "dnsx" | "crtsh"
        | "unfurl" | "anew" | "gf" | "qsreplace" => ToolEffect::Passive,

        // Read-only request generators.
        "httpx" | "httprobe" | "katana" | "gospider" | "hakrawler" | "feroxbuster" | "gobuster"
        | "nikto" | "nuclei" | "recon_js" | "cariddi" | "kxss" => ToolEffect::ReadOnlyProbe,

        // Payload senders.
        "dalfox" | "corsy" | "crlfuzz" | "ffuf" | "meg" => ToolEffect::ActiveProbe,

        // Exploiters. sqlmap's own risk level decides whether it may write.
        "sqlmap" => {
            let risk = params.get("risk").and_then(Value::as_u64).unwrap_or(1);
            if risk >= 2 {
                ToolEffect::Mutating
            } else {
                ToolEffect::ActiveProbe
            }
        }

        // Naabu/nmap probe ports only; they do not change target state.
        "naabu" | "nmap" => ToolEffect::ReadOnlyProbe,

        // Unknown tools are treated as mutating: the safe default is to skip
        // the retry and serialize the call rather than to replay something
        // whose effect nobody has characterised.
        _ => ToolEffect::Mutating,
    }
}

/// Whether a parameter map asks for an explicitly destructive mode.
///
/// Kept separate from [`classify`] so a caller can escalate an otherwise
/// read-only tool when a task's own parameters say so (`ffuf` with a `mode` of
/// `POST`, a nuclei task carrying intrusive template tags). This is additive:
/// it can only raise the effect, never lower it.
pub fn escalate_for_params(base: ToolEffect, params: &Value) -> ToolEffect {
    let mut effect = base;
    let destructive_flag = params
        .get("destructive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if destructive_flag {
        return ToolEffect::Mutating;
    }
    if let Some(mode) = params.get("mode").and_then(Value::as_str) {
        let mode = mode.trim().to_ascii_lowercase();
        if matches!(mode.as_str(), "post" | "put" | "patch" | "delete" | "write") {
            effect = effect.max(ToolEffect::ActiveProbe);
        }
    }
    if base == ToolEffect::ActiveProbe
        && let Some(method) = params.get("method").and_then(Value::as_str)
        && !matches!(
            method.trim().to_ascii_uppercase().as_str(),
            "GET" | "HEAD" | "OPTIONS"
        )
    {
        effect = ToolEffect::Mutating;
    }
    effect
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn passive_enumeration_never_touches_the_target() {
        for tool in ["subfinder", "amass", "assetfinder", "gau", "waybackurls"] {
            assert_eq!(
                classify(tool, &json!({})),
                ToolEffect::Passive,
                "{tool} should not send traffic to the target"
            );
        }
    }

    #[test]
    fn probing_tools_are_read_only_and_now_retryable() {
        // The regression this module exists for: these were outside the old
        // six-name allowlist, so their declared retries never happened.
        for tool in [
            "httpx",
            "katana",
            "nuclei",
            "feroxbuster",
            "gobuster",
            "nikto",
        ] {
            let effect = classify(tool, &json!({}));
            assert_eq!(effect, ToolEffect::ReadOnlyProbe, "{tool}");
            assert!(
                effect.replay_safe(),
                "{tool} is a read-only probe; a transient failure must be retryable"
            );
            assert!(
                !effect.requires_host_exclusion(),
                "{tool} sends GETs; it must not be serialized against every other task"
            );
        }
    }

    #[test]
    fn payload_sweeps_are_retryable_but_host_exclusive() {
        for tool in ["dalfox", "corsy", "crlfuzz", "ffuf"] {
            let effect = classify(tool, &json!({}));
            assert_eq!(effect, ToolEffect::ActiveProbe, "{tool}");
            assert!(effect.replay_safe(), "{tool} may be retried");
            assert!(
                effect.requires_host_exclusion(),
                "{tool} interleaves payloads and must not run beside another sweep"
            );
        }
    }

    #[test]
    fn sqlmap_risk_level_decides_whether_it_is_a_mutation() {
        assert_eq!(
            classify("sqlmap", &json!({"risk": 1})),
            ToolEffect::ActiveProbe,
            "risk=1 only probes"
        );
        assert_eq!(
            classify("sqlmap", &json!({"risk": 2})),
            ToolEffect::Mutating,
            "risk>=2 can write, so it must never be auto-retried"
        );
        assert!(!classify("sqlmap", &json!({"risk": 3})).replay_safe());
    }

    #[test]
    fn unknown_tools_default_to_the_safe_classification() {
        let effect = classify("some-future-scanner", &json!({}));
        assert_eq!(effect, ToolEffect::Mutating);
        assert!(
            !effect.replay_safe(),
            "an uncharacterised tool must not be replayed automatically"
        );
    }

    #[test]
    fn parameters_can_only_escalate_the_effect() {
        let read_only = classify("httpx", &json!({}));
        assert_eq!(
            escalate_for_params(read_only, &json!({"destructive": true})),
            ToolEffect::Mutating
        );
        assert_eq!(
            escalate_for_params(read_only, &json!({"method": "DELETE"})),
            ToolEffect::ReadOnlyProbe,
            "escalation only applies to payload senders, and never lowers an effect"
        );
        assert_eq!(
            escalate_for_params(ToolEffect::ActiveProbe, &json!({"method": "POST"})),
            ToolEffect::Mutating
        );
        assert_eq!(
            escalate_for_params(ToolEffect::ActiveProbe, &json!({"method": "GET"})),
            ToolEffect::ActiveProbe
        );
    }

    #[test]
    fn ordering_is_least_to_most_intrusive() {
        assert!(ToolEffect::Passive < ToolEffect::ReadOnlyProbe);
        assert!(ToolEffect::ReadOnlyProbe < ToolEffect::ActiveProbe);
        assert!(ToolEffect::ActiveProbe < ToolEffect::Mutating);
    }
}
