//! Explicit phase gates and durable, private engagement artifacts.
use super::research_session::write_private_atomic;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HuntPhase {
    Scope,
    Provision,
    Map,
    Rank,
    Probe,
    Validate,
    Chain,
    GapAudit,
    Report,
    Complete,
}

impl HuntPhase {
    /// The phase's wire name, identical to its serde representation, so an
    /// error message names the phase exactly as `investigation status` does.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scope => "scope",
            Self::Provision => "provision",
            Self::Map => "map",
            Self::Rank => "rank",
            Self::Probe => "probe",
            Self::Validate => "validate",
            Self::Chain => "chain",
            Self::GapAudit => "gap_audit",
            Self::Report => "report",
            Self::Complete => "complete",
        }
    }

    pub fn artifacts(self) -> &'static [&'static str] {
        match self {
            Self::Scope => &["scope.json"],
            Self::Provision => &["creds.json", "harness-self-test.json"],
            Self::Map => &[
                "endpoints.json",
                "hosts.json",
                "flows.json",
                "coverage-plan.json",
                "gaps.md",
            ],
            Self::Rank => &["hypotheses.json"],
            Self::Probe => &["coverage.jsonl"],
            Self::Validate => &["validation.json", "decisions.json"],
            Self::Chain => &["chains.json"],
            Self::GapAudit => &["gaps.md"],
            Self::Report => &["report.md"],
            Self::Complete => &[],
        }
    }
    pub fn time_cap_seconds(self, remaining_budget_seconds: u64) -> u64 {
        match self {
            Self::Scope => 600,
            Self::Provision => 900,
            Self::Map => 1200,
            Self::Rank => 300,
            Self::Probe => remaining_budget_seconds.saturating_mul(60) / 100,
            Self::Validate => remaining_budget_seconds.saturating_mul(15) / 100,
            Self::Chain => remaining_budget_seconds / 10,
            Self::GapAudit | Self::Report => remaining_budget_seconds / 20,
            Self::Complete => 0,
        }
    }
    fn next(self) -> Self {
        match self {
            Self::Scope => Self::Provision,
            Self::Provision => Self::Map,
            Self::Map => Self::Rank,
            Self::Rank => Self::Probe,
            Self::Probe => Self::Validate,
            Self::Validate => Self::Chain,
            Self::Chain => Self::GapAudit,
            Self::GapAudit => Self::Report,
            Self::Report | Self::Complete => Self::Complete,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnedFixture {
    pub identity_id: String,
    pub owned: bool,
    pub session_reference: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProvisionRecord {
    pub identities: Vec<OwnedFixture>,
    pub self_test_passed: bool,
    pub canary_passed: bool,
}
impl ProvisionRecord {
    pub fn validate(&self) -> bool {
        self.self_test_passed
            && self.canary_passed
            && self.identities.len() >= 2
            && self.identities.iter().all(|i| {
                i.owned
                    && !i.identity_id.trim().is_empty()
                    && !i.session_reference.trim().is_empty()
            })
            && self
                .identities
                .iter()
                .map(|i| i.identity_id.trim())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == self.identities.len()
            && self
                .identities
                .iter()
                .map(|i| i.session_reference.trim())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == self.identities.len()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScopeManifest {
    pub assets: Vec<String>,
    pub exclusions: Vec<String>,
    pub methods: Vec<String>,
    pub limits: std::collections::BTreeMap<String, u64>,
    pub policy_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FindingValidation {
    pub finding_id: String,
    pub gates: [bool; 7],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DemonstratedEdge {
    pub finding_id: String,
    pub evidence_reference: String,
    pub demonstrated: bool,
}

pub struct Engagement {
    root: PathBuf,
    phase: HuntPhase,
}
impl Engagement {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            phase: HuntPhase::Scope,
        }
    }
    /// Resume the durable phase rather than silently restarting provisioning.
    pub fn resume(root: impl Into<PathBuf>) -> Result<Self, String> {
        let root = root.into();
        let phase = serde_json::from_slice(
            &std::fs::read(root.join("phase.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { root, phase })
    }
    pub fn phase(&self) -> HuntPhase {
        self.phase
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// Only phase-declared artifact names may be written through this API.
    pub fn write_artifact(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        if !self.phase.artifacts().contains(&name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                // Name the phase and the artifacts that *are* writable. The
                // bare "artifact not declared for current phase" left the
                // caller guessing whether the phase was wrong or the name was,
                // and the usual next move — retrying the same name after
                // advancing a phase — is what the message should have
                // prevented.
                format!(
                    "artifact '{name}' is not declared for phase '{}'. Writable in this phase: \
                     {}. To record it, either use one of those names or advance the phase first \
                     (`investigation` action=\"hunt_advance\").",
                    self.phase.as_str(),
                    self.phase.artifacts().join(", ")
                ),
            ));
        }
        write_private_atomic(&self.root.join(name), bytes)
    }
    fn read_json<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<T, String> {
        serde_json::from_slice(
            &std::fs::read(self.root.join(name)).map_err(|e| format!("{name}: {e}"))?,
        )
        .map_err(|e| format!("{name}: {e}"))
    }
    /// Exit only after all required artifacts exist and JSON artifacts parse.
    pub fn advance(&mut self) -> Result<HuntPhase, String> {
        if self.phase == HuntPhase::GapAudit {
            let planned: Vec<super::gap_audit::AuditCell> = self.read_json("coverage-plan.json")?;
            let mut audit = super::gap_audit::GapAudit::new();
            for mut cell in planned {
                cell.state = super::gap_audit::CellState::Unreached;
                audit.insert(cell);
            }
            let ledger = std::fs::read_to_string(self.root.join("coverage.jsonl"))
                .map_err(|e| e.to_string())?;
            audit.ingest_jsonl(&ledger)?;
            audit
                .write_gaps(&self.root.join("gaps.md"))
                .map_err(|e| e.to_string())?;
        }
        for name in self.phase.artifacts() {
            let bytes = std::fs::read(self.root.join(name)).map_err(|e| format!("{name}: {e}"))?;
            if bytes.is_empty() {
                return Err(format!("{name}: empty exit artifact"));
            }
            if name.ends_with(".json") {
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .map_err(|e| format!("{name}: {e}"))?;
            }
            if name.ends_with(".jsonl") {
                for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
                    serde_json::from_slice::<serde_json::Value>(line)
                        .map_err(|e| format!("{name}: {e}"))?;
                }
            }
        }
        if self.phase == HuntPhase::Scope {
            let scope: ScopeManifest = self.read_json("scope.json")?;
            if scope.assets.is_empty()
                || scope.assets.iter().any(|s| s.trim().is_empty())
                || scope.methods.is_empty()
                || scope.policy_hash.trim().is_empty()
                || scope.limits.is_empty()
            {
                return Err(
                    "scope requires assets, permitted methods, limits and policy hash".into(),
                );
            }
        }
        if self.phase == HuntPhase::Rank {
            let hypotheses: Vec<super::probe_runtime::ProbeBudget> =
                self.read_json("hypotheses.json")?;
            if hypotheses.iter().any(|h| {
                h.hypothesis_id.trim().is_empty()
                    || h.oracle.trim().is_empty()
                    || h.counter_hypothesis.trim().is_empty()
                    || h.reopen_condition.trim().is_empty()
                    || h.attempts_max == 0
            }) {
                return Err("ranked hypotheses require ids, oracles, counter-hypotheses and bounded attempts".into());
            }
        }
        if matches!(
            self.phase,
            HuntPhase::Validate | HuntPhase::Chain | HuntPhase::Report
        ) {
            let validations: Vec<FindingValidation> = self.read_json("validation.json")?;
            if validations
                .iter()
                .any(|v| v.finding_id.trim().is_empty() || !v.gates.iter().all(|gate| *gate))
            {
                return Err("all seven validation gates must pass for every finding".into());
            }
            if matches!(self.phase, HuntPhase::Chain | HuntPhase::Report) {
                let edges: Vec<DemonstratedEdge> = self.read_json("chains.json")?;
                for finding in validations {
                    let matching: Vec<_> = edges
                        .iter()
                        .filter(|edge| edge.finding_id == finding.finding_id)
                        .collect();
                    if matching.len() != 1
                        || !matching[0].demonstrated
                        || matching[0].evidence_reference.trim().is_empty()
                    {
                        return Err(
                            "each finding requires exactly one demonstrated impact edge".into()
                        );
                    }
                }
            }
        }
        if self.phase == HuntPhase::Provision {
            let record: ProvisionRecord = serde_json::from_slice(
                &std::fs::read(self.root.join("creds.json")).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            if !record.validate() {
                return Err("two distinct owned fixtures, self-test and canary required".into());
            }
        }
        let next = self.phase.next();
        write_private_atomic(
            &self.root.join("phase.json"),
            &serde_json::to_vec(&next).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        self.phase = next;
        Ok(next)
    }
}

/// DNS and edge errors are leads, never confirmed takeover findings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverCandidate {
    pub host: String,
    pub cname: String,
    pub priority: String,
    pub requires_provider_ownership_oracle: bool,
}
pub fn takeover_candidate(
    host: &str,
    cname: Option<&str>,
    cname_nxdomain: bool,
    edge_status: Option<u16>,
) -> Option<TakeoverCandidate> {
    let cname = cname.filter(|name| !name.trim().is_empty())?;
    if !cname_nxdomain {
        return None;
    }
    Some(TakeoverCandidate {
        host: host.to_owned(),
        cname: cname.to_owned(),
        priority: if matches!(edge_status, Some(521 | 526 | 530)) {
            "high"
        } else {
            "review"
        }
        .into(),
        requires_provider_ownership_oracle: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_accounts_do_not_satisfy_provisioning() {
        let identity = OwnedFixture {
            identity_id: "a".into(),
            owned: true,
            session_reference: "session-a".into(),
        };
        let mut record = ProvisionRecord {
            identities: vec![identity.clone(), identity],
            self_test_passed: true,
            canary_passed: true,
        };
        assert!(!record.validate());
        record.identities[1].identity_id = "b".into();
        assert!(!record.validate());
        record.identities[1].session_reference = "session-b".into();
        assert!(record.validate());
        record.canary_passed = false;
        assert!(!record.validate());
    }

    #[test]
    fn phase_requires_artifacts_and_audit_precedes_report() {
        let temp = tempfile::tempdir().unwrap();
        let mut e = Engagement::new(temp.path());
        assert!(e.advance().is_err());
        assert!(e.write_artifact("../secret", b"x").is_err());
        e.write_artifact("scope.json", br#"{"assets":["owned.example"],"exclusions":[],"methods":["GET"],"limits":{"requests":1},"policy_hash":"policy-v1"}"#).unwrap();
        assert_eq!(e.advance().unwrap(), HuntPhase::Provision);
        assert_eq!(
            Engagement::resume(temp.path()).unwrap().phase(),
            HuntPhase::Provision
        );
        assert_eq!(HuntPhase::Chain.next(), HuntPhase::GapAudit);
        assert_eq!(HuntPhase::GapAudit.next(), HuntPhase::Report);
    }
    #[test]
    fn edge_errors_alone_do_not_imply_takeover() {
        assert!(takeover_candidate("host", Some("edge"), false, Some(530)).is_none());
        assert!(takeover_candidate("host", None, true, Some(530)).is_none());
        assert!(
            takeover_candidate("host", Some("dangling"), true, Some(530))
                .unwrap()
                .requires_provider_ownership_oracle
        );
    }
}
