//! Preflight gate before any identity is minted.
//!
//! Measured failure (AlphaBench post-mortem, 2026-12-08): the hunt
//! burned ~40 auth-transport probes and minted 8 accidental identities
//! because it registered against port 80, whose front end drops the
//! `Authorization` header, while the platform's working agent API
//! listened on :8099. The fix is procedural and cheap: before the
//! first registration, enumerate the listeners, probe two or three
//! candidate base paths, and validate auth with ONE canary request
//! against the listener that answers. Only then register — once.
//!
//! The gate is a record of what was observed, not a claim about the
//! target: listeners are enumerated (netstat or equivalent), base
//! paths are probed (status recorded), and the canary is one real
//! authenticated request against the listener that answered. A second
//! identity additionally requires the operator's explicit allowance:
//! the first registration failure is environmental until proven
//! otherwise, and re-registering to "retry" it pollutes the
//! scoreboard.
//!
//! The gate lives at the orchestration/hunt layer. The guarded-hunt
//! session (`SessionGuard`) carries the record; `configure_session`
//! refuses a guard whose record is incomplete.

use serde::{Deserialize, Serialize};

/// One listener observed on the target host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listener {
    /// e.g. `"0.0.0.0:8099"` or `"127.0.0.1:80"`.
    pub address: String,
    /// Process or service behind it, when known (e.g. `"apache"`,
    /// `"php-builtin"`). Unknown is fine; the address is the fact.
    pub service: Option<String>,
}

/// One candidate base path probed before registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasePathProbe {
    /// The base URL probed, e.g. `"http://127.0.0.1:8099/"`.
    pub url: String,
    /// The status the probe returned.
    pub status: u16,
}

/// The preflight record for one hunt session: what was enumerated,
/// probed, and validated before the first identity was minted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightRecord {
    /// Listeners enumerated on the target (netstat or equivalent).
    /// Empty means enumeration never ran.
    #[serde(default)]
    pub listeners: Vec<Listener>,
    /// Candidate base paths probed, with the status each returned.
    #[serde(default)]
    pub base_paths: Vec<BasePathProbe>,
    /// The canary: one authenticated request against the listener
    /// that answered, with the status it returned. `None` means no
    /// canary ran.
    #[serde(default)]
    pub canary: Option<CanaryResult>,
    /// Whether the operator explicitly allowed a second identity.
    /// Defaults to false: a second registration is refused unless
    /// the operator allowed it.
    #[serde(default)]
    pub second_identity_allowed: bool,
}

/// The outcome of the one canary request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryResult {
    /// The URL the canary hit.
    pub url: String,
    /// The status it returned. Only 2xx validates auth.
    pub status: u16,
}

impl PreflightRecord {
    /// Whether the record is complete enough to mint the first
    /// identity: at least one listener enumerated, at least one base
    /// path probed, and a canary that returned 2xx.
    pub fn is_complete(&self) -> bool {
        !self.listeners.is_empty()
            && !self.base_paths.is_empty()
            && self
                .canary
                .as_ref()
                .is_some_and(|canary| (200..300).contains(&canary.status))
    }

    /// What is still missing, in the order the procedure runs. Empty
    /// when the record is complete.
    pub fn missing_steps(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.listeners.is_empty() {
            missing.push("enumerate listeners (netstat or equivalent)");
        }
        if self.base_paths.is_empty() {
            missing.push("probe 2-3 candidate base paths");
        }
        match &self.canary {
            None => missing.push("validate auth with one canary request"),
            Some(canary) if !(200..300).contains(&canary.status) => {
                missing.push("canary must return 2xx (auth not validated)")
            }
            Some(_) => {}
        }
        missing
    }
}

/// The gate over identity minting for one hunt session.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PreflightGate {
    /// Identities minted so far in this session.
    pub identities_minted: usize,
    /// The preflight record, once the procedure has run.
    pub record: Option<PreflightRecord>,
}

impl PreflightGate {
    /// A gate with nothing recorded yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the completed preflight procedure.
    pub fn record(&mut self, record: PreflightRecord) {
        self.record = Some(record);
    }

    /// Whether the first identity may be minted: the preflight record
    /// exists and is complete.
    pub fn can_mint_first_identity(&self) -> bool {
        self.record
            .as_ref()
            .is_some_and(PreflightRecord::is_complete)
    }

    /// Whether identity number `n` (1-based) may be minted. The first
    /// needs a complete preflight; any later one additionally needs
    /// the operator's explicit allowance recorded in the preflight
    /// record — a failed first registration is environmental until
    /// proven otherwise, never a reason to mint a second identity.
    pub fn can_mint_identity(&self, n: usize) -> bool {
        if n == 0 {
            return false;
        }
        if !self.can_mint_first_identity() {
            return false;
        }
        if n == 1 {
            return true;
        }
        self.record
            .as_ref()
            .is_some_and(|record| record.second_identity_allowed)
    }

    /// Mint identity number `n` (1-based), recording it. Returns an
    /// error naming the missing gate when the mint is refused.
    pub fn mint_identity(&mut self, n: usize) -> Result<(), String> {
        if !self.can_mint_identity(n) {
            if n > 1
                && self.can_mint_first_identity()
                && !self
                    .record
                    .as_ref()
                    .is_some_and(|record| record.second_identity_allowed)
            {
                return Err(
                    "second identity refused: preflight passed but the operator \
                     has not explicitly allowed a second identity; diagnose the \
                     first registration's transport before re-registering"
                        .to_string(),
                );
            }
            let missing = self
                .record
                .as_ref()
                .map(|record| record.missing_steps().join("; "))
                .unwrap_or_else(|| "no preflight record".to_string());
            return Err(format!(
                "identity {n} refused: preflight incomplete ({missing})"
            ));
        }
        self.identities_minted = self.identities_minted.max(n);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete_record() -> PreflightRecord {
        PreflightRecord {
            listeners: vec![Listener {
                address: "127.0.0.1:8099".to_string(),
                service: Some("php-builtin".to_string()),
            }],
            base_paths: vec![
                BasePathProbe {
                    url: "http://127.0.0.1:8099/".to_string(),
                    status: 200,
                },
                BasePathProbe {
                    url: "http://127.0.0.1:8099/api/agent/copy".to_string(),
                    status: 401,
                },
            ],
            canary: Some(CanaryResult {
                url: "http://127.0.0.1:8099/api/agent/copy".to_string(),
                status: 200,
            }),
            second_identity_allowed: false,
        }
    }

    #[test]
    fn empty_record_is_incomplete_and_names_missing_steps() {
        let record = PreflightRecord::default();
        assert!(!record.is_complete());
        assert_eq!(
            record.missing_steps(),
            vec![
                "enumerate listeners (netstat or equivalent)",
                "probe 2-3 candidate base paths",
                "validate auth with one canary request",
            ]
        );
    }

    #[test]
    fn complete_record_passes() {
        assert!(complete_record().is_complete());
        assert!(complete_record().missing_steps().is_empty());
    }

    #[test]
    fn failed_canary_is_not_complete() {
        let mut record = complete_record();
        record.canary = Some(CanaryResult {
            url: "http://127.0.0.1:80/api/agent/copy".to_string(),
            status: 401,
        });
        assert!(!record.is_complete());
        assert!(
            record
                .missing_steps()
                .contains(&"canary must return 2xx (auth not validated)")
        );
    }

    #[test]
    fn first_identity_needs_complete_preflight() {
        let mut gate = PreflightGate::new();
        assert!(!gate.can_mint_first_identity());
        assert!(gate.mint_identity(1).is_err());
        gate.record(complete_record());
        assert!(gate.can_mint_first_identity());
        assert!(gate.mint_identity(1).is_ok());
        assert_eq!(gate.identities_minted, 1);
    }

    #[test]
    fn second_identity_needs_operator_allowance() {
        let mut gate = PreflightGate::new();
        gate.record(complete_record());
        assert!(gate.mint_identity(1).is_ok());
        let err = gate.mint_identity(2).unwrap_err();
        assert!(err.contains("second identity refused"));
        assert!(err.contains("operator"));
        assert_eq!(gate.identities_minted, 1);
    }

    #[test]
    fn second_identity_allowed_by_operator_proceeds() {
        let mut record = complete_record();
        record.second_identity_allowed = true;
        let mut gate = PreflightGate::new();
        gate.record(record);
        assert!(gate.mint_identity(1).is_ok());
        assert!(gate.mint_identity(2).is_ok());
        assert_eq!(gate.identities_minted, 2);
    }

    #[test]
    fn zero_is_never_an_identity() {
        let mut gate = PreflightGate::new();
        gate.record(complete_record());
        assert!(!gate.can_mint_identity(0));
        assert!(gate.mint_identity(0).is_err());
    }
}
