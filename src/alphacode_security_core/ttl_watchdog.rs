//! TTL watchdog for hunt sessions backed by an expiring copy.
//!
//! Measured failure (AlphaBench post-mortem, 2026-12-08): the platform
//! copy silently expired mid-investigation (`ttl_sec: 14399` returned at
//! registration was never parsed), and a 410 body from the expired copy
//! masqueraded as a finding. The watchdog makes expiry visible:
//!
//! * It parses `expires_at` (epoch seconds, epoch milliseconds, or
//!   RFC 3339) and `ttl_sec` (seconds from the reply's receipt) out of
//!   API replies — registration replies first of all.
//! * It warns once when the remaining lifetime drops under
//!   [`WARN_THRESHOLD_SECS`] (15 minutes), so renewal can happen
//!   before the copy dies.
//! * After expiry, every in-flight result is INVALID: a measurement
//!   taken from an expired copy proves nothing about the target.
//!
//! The watchdog is a pure record of what the platform said. Renewal
//! itself is the session's refresh flow (the probe runtime already
//! refreshes once on 401); the watchdog only guarantees the expiry is
//! never silent again.

use serde::{Deserialize, Serialize};

/// Warn when less than this many seconds of copy lifetime remain.
/// Fifteen minutes: enough to finish the current probe and renew.
pub const WARN_THRESHOLD_SECS: i64 = 15 * 60;

/// The watchdog's view of one expiring session.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TtlWatchdog {
    /// When the copy expires, as a Unix timestamp in seconds.
    /// `None` until a reply carries an expiry.
    pub expires_at_secs: Option<i64>,
    /// Whether the T-15 minute warning has already fired.
    pub warned: bool,
    /// The last expiry source observed, for the ledger
    /// (e.g. `"expires_at"`, `"ttl_sec"`).
    pub source: Option<String>,
}

impl TtlWatchdog {
    /// An empty watchdog: no expiry observed yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe one API reply body (already parsed JSON). Returns `true`
    /// when the reply carried an expiry the watchdog did not have (or a
    /// later one). `now_secs` is the receipt time in Unix seconds; a
    /// `ttl_sec` value is relative to it.
    ///
    /// Field shapes accepted, in priority order:
    /// * `expires_at`: epoch seconds, epoch milliseconds, or RFC 3339.
    /// * `ttl_sec`: seconds from `now_secs`.
    pub fn observe_reply(&mut self, body: &serde_json::Value, now_secs: i64) -> bool {
        let mut found: Option<(i64, &'static str)> = None;
        if let Some(value) = body.get("expires_at")
            && let Some(when) = parse_expires_at(value)
        {
            found = Some((when, "expires_at"));
        }
        if found.is_none()
            && let Some(ttl) = body.get("ttl_sec").and_then(number_as_i64)
            && ttl > 0
        {
            found = Some((now_secs + ttl, "ttl_sec"));
        }
        // OAuth's standard lifetime field. A reply that reports only
        // `expires_in` used to leave the watchdog with no expiry at all, so
        // an expiring copy was silent again — the exact failure this module
        // exists to prevent. `expires_in` is relative to receipt, like
        // `ttl_sec`.
        if found.is_none()
            && let Some(ttl) = body.get("expires_in").and_then(number_as_i64)
            && ttl > 0
        {
            found = Some((now_secs + ttl, "expires_in"));
        }
        let Some((when, source)) = found else {
            return false;
        };
        let changed = self.expires_at_secs != Some(when);
        if changed {
            self.expires_at_secs = Some(when);
            self.source = Some(source.to_string());
            // A fresh (later) expiry re-arms the warning.
            if self.warned && when > now_secs + WARN_THRESHOLD_SECS {
                self.warned = false;
            }
        }
        changed
    }

    /// Seconds of copy lifetime remaining at `now_secs`. `None` when no
    /// expiry has been observed — the watchdog cannot vouch for a
    /// session whose lifetime it has never seen.
    pub fn remaining_secs(&self, now_secs: i64) -> Option<i64> {
        self.expires_at_secs.map(|exp| exp - now_secs)
    }

    /// Whether the copy is expired at `now_secs`. Unknown expiry is
    /// not expiry: the watchdog refuses to guess.
    pub fn is_expired(&self, now_secs: i64) -> bool {
        self.remaining_secs(now_secs)
            .is_some_and(|remaining| remaining <= 0)
    }

    /// Whether the T-15 minute warning is due at `now_secs`. Fires
    /// once per expiry: callers that act on it should record that the
    /// warning was delivered.
    pub fn warn_due(&mut self, now_secs: i64) -> bool {
        let Some(remaining) = self.remaining_secs(now_secs) else {
            return false;
        };
        if self.warned || remaining <= 0 || remaining > WARN_THRESHOLD_SECS {
            return false;
        }
        self.warned = true;
        true
    }

    /// The verdict on results produced at `now_secs`: valid while the
    /// copy lives, INVALID once it has expired.
    pub fn results_verdict(&self, now_secs: i64) -> TtlVerdict {
        if self.is_expired(now_secs) {
            TtlVerdict::InvalidExpired
        } else {
            TtlVerdict::Valid
        }
    }
}

/// Whether results produced at a moment may be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TtlVerdict {
    /// The copy was live: results stand.
    Valid,
    /// The copy had expired: results are INVALID, never findings.
    InvalidExpired,
}

/// Parse an `expires_at` value: epoch seconds, epoch milliseconds, or
/// RFC 3339. Returns seconds since the Unix epoch.
fn parse_expires_at(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => {
            // A timestamp that arrives as a float must not be dropped: an
            // unobserved expiry silently disables the watchdog, which is the
            // failure it was built for. Integral floats are exact here (the
            // range is far inside 2^53); non-integral values are floored,
            // which errs toward treating the copy as expiring sooner.
            let raw = match n.as_i64() {
                Some(raw) => raw,
                None => {
                    let float = n.as_f64()?;
                    if !float.is_finite() {
                        return None;
                    }
                    float.trunc() as i64
                }
            };
            // Milliseconds since epoch are ~1e12; seconds are ~1e9.
            // Anything above 1e11 is milliseconds.
            if raw.abs() > 100_000_000_000 {
                Some(raw / 1000)
            } else {
                Some(raw)
            }
        }
        serde_json::Value::String(s) => {
            // RFC 3339 first, then numeric strings: some APIs serialize
            // timestamps as strings, and a string epoch used to be ignored.
            if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(s) {
                return Some(parsed.timestamp());
            }
            let raw: i64 = s.trim().parse().ok()?;
            if raw.abs() > 100_000_000_000 {
                Some(raw / 1000)
            } else {
                Some(raw)
            }
        }
        _ => None,
    }
}

/// Read an integer out of a JSON number that may be int or float.
///
/// `as_i64` is `None` for every float, so a lifetime published as `3600.0`
/// used to be treated as absent.
fn number_as_i64(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| {
            let float = n.as_f64()?;
            float.is_finite().then(|| float.trunc() as i64)
        }),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> i64 {
        1_800_000_000
    }

    #[test]
    fn ttl_sec_sets_expiry_relative_to_receipt() {
        let mut watch = TtlWatchdog::new();
        let body = serde_json::json!({"ok": true, "ttl_sec": 14399});
        assert!(watch.observe_reply(&body, now()));
        assert_eq!(watch.expires_at_secs, Some(now() + 14399));
        assert_eq!(watch.source.as_deref(), Some("ttl_sec"));
        assert_eq!(watch.remaining_secs(now()), Some(14399));
        assert!(!watch.is_expired(now()));
        assert_eq!(watch.results_verdict(now()), TtlVerdict::Valid);
    }

    #[test]
    fn expires_at_epoch_seconds_wins_over_ttl() {
        let mut watch = TtlWatchdog::new();
        let body = serde_json::json!({"expires_at": now() + 3600, "ttl_sec": 60});
        assert!(watch.observe_reply(&body, now()));
        assert_eq!(watch.expires_at_secs, Some(now() + 3600));
        assert_eq!(watch.source.as_deref(), Some("expires_at"));
    }

    #[test]
    fn expires_at_epoch_millis_is_normalised() {
        let mut watch = TtlWatchdog::new();
        let body = serde_json::json!({"expires_at": (now() + 600) * 1000});
        assert!(watch.observe_reply(&body, now()));
        assert_eq!(watch.expires_at_secs, Some(now() + 600));
    }

    #[test]
    fn expires_at_rfc3339_parses() {
        let mut watch = TtlWatchdog::new();
        // 1_800_000_000 == 2027-01-15T08:00:00Z
        let body = serde_json::json!({"expires_at": "2027-01-15T08:00:00Z"});
        assert!(watch.observe_reply(&body, now()));
        assert_eq!(watch.expires_at_secs, Some(1_800_000_000));
    }

    #[test]
    fn reply_without_expiry_changes_nothing() {
        let mut watch = TtlWatchdog::new();
        let body = serde_json::json!({"ok": true});
        assert!(!watch.observe_reply(&body, now()));
        assert_eq!(watch.expires_at_secs, None);
        assert_eq!(watch.remaining_secs(now()), None);
        assert!(!watch.is_expired(now()));
    }

    #[test]
    fn warning_fires_once_inside_fifteen_minutes() {
        let mut watch = TtlWatchdog::new();
        watch.observe_reply(&serde_json::json!({"ttl_sec": 3600}), now());
        assert!(!watch.warn_due(now()));
        assert!(watch.warn_due(now() + 3600 - 899));
        assert!(!watch.warn_due(now() + 3600 - 898));
    }

    #[test]
    fn expired_results_are_invalid() {
        let mut watch = TtlWatchdog::new();
        watch.observe_reply(&serde_json::json!({"ttl_sec": 60}), now());
        assert_eq!(watch.results_verdict(now() + 59), TtlVerdict::Valid);
        assert!(watch.is_expired(now() + 60));
        assert_eq!(
            watch.results_verdict(now() + 61),
            TtlVerdict::InvalidExpired
        );
        assert!(!watch.warn_due(now() + 61));
    }

    #[test]
    fn renewal_re_arms_the_warning() {
        let mut watch = TtlWatchdog::new();
        watch.observe_reply(&serde_json::json!({"ttl_sec": 3600}), now());
        assert!(watch.warn_due(now() + 3600 - 899));
        watch.observe_reply(&serde_json::json!({"ttl_sec": 14399}), now() + 3600);
        assert!(watch.warn_due(now() + 3600 + 14399 - 899));
    }

    #[test]
    fn non_positive_ttl_is_ignored() {
        let mut watch = TtlWatchdog::new();
        assert!(!watch.observe_reply(&serde_json::json!({"ttl_sec": 0}), now()));
        assert!(!watch.observe_reply(&serde_json::json!({"ttl_sec": -5}), now()));
        assert_eq!(watch.expires_at_secs, None);
    }

    #[test]
    fn oauth_expires_in_is_observed() {
        // Regression: only `ttl_sec` was read, so a standard OAuth reply that
        // publishes `expires_in` left the watchdog with no expiry and an
        // expiring session went silent again.
        let mut watch = TtlWatchdog::new();
        assert!(watch.observe_reply(&serde_json::json!({"expires_in": 3600}), now()));
        assert_eq!(watch.expires_at_secs, Some(now() + 3600));
        assert_eq!(watch.source.as_deref(), Some("expires_in"));
        assert!(watch.is_expired(now() + 3601));
    }

    #[test]
    fn float_timestamps_are_not_silently_dropped() {
        // Regression: `as_i64` is `None` for every float, so a fractional
        // epoch was ignored and the expiry became invisible.
        let mut watch = TtlWatchdog::new();
        assert!(watch.observe_reply(
            &serde_json::json!({"expires_at": (now() + 600) as f64 + 0.5}),
            now()
        ));
        assert_eq!(watch.expires_at_secs, Some(now() + 600));
        assert!(watch.observe_reply(&serde_json::json!({"ttl_sec": 120.0}), now()));
        assert_eq!(watch.source.as_deref(), Some("ttl_sec"));
    }

    #[test]
    fn numeric_string_timestamps_are_observed() {
        let mut watch = TtlWatchdog::new();
        assert!(watch.observe_reply(
            &serde_json::json!({"expires_at": (now() + 900).to_string()}),
            now()
        ));
        assert_eq!(watch.expires_at_secs, Some(now() + 900));
    }
}
