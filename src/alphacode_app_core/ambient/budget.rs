//! Daily token-budget enforcement for ambient cycles.
//!
//! `ambient.api_daily_budget` used to be dead config: parsed, documented,
//! and never read. The runner now checks it before every cycle and records
//! each headless cycle's token usage against the current UTC day in the
//! persisted [`AmbientState`], so the budget survives restarts and resets
//! at UTC midnight.
//!
//! Behaviour is deliberately simple and predictable:
//! - unset or `0` — no budget, cycles run as before;
//! - below 80% of the budget — cycles run;
//! - at or above 80% — cycles still run, with a warning in the log and the
//!   ambient status;
//! - at or above 100% — no new cycle starts until the next UTC day; the
//!   runner reports `Paused` with the reason instead of silently idling.
//!
//! A cycle already running is never interrupted mid-flight: enforcement is
//! at cycle boundaries, so one cycle can overshoot the budget, and the
//! overshoot is what stops the next one. Visible (TUI) cycles run in a
//! separate process whose token usage the runner cannot see; they are
//! gated by the same pre-cycle check but do not add to the recorded total.

use super::AmbientState;
use chrono::Utc;

/// Fraction of the budget at which cycles start warning (4/5 = 80%).
const WARN_NUMERATOR: u128 = 4;
const WARN_DENOMINATOR: u128 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetVerdict {
    /// No budget configured (unset or zero).
    Unlimited,
    /// Within budget, below the warning threshold.
    Within { used: u64, limit: u64 },
    /// At or above 80% but below the limit: run, but warn.
    Warn { used: u64, limit: u64 },
    /// At or above the limit: do not start another cycle today.
    Exhausted { used: u64, limit: u64 },
}

impl BudgetVerdict {
    pub fn allows_cycle(self) -> bool {
        !matches!(self, Self::Exhausted { .. })
    }

    /// Human-readable status line, used for the paused reason and logs.
    pub fn describe(self) -> String {
        match self {
            Self::Unlimited => "no daily token budget configured".to_string(),
            Self::Within { used, limit } => {
                format!("daily token budget: {used} of {limit} tokens used today")
            }
            Self::Warn { used, limit } => format!(
                "daily token budget warning: {used} of {limit} tokens used today (over 80%); \
                 ambient cycles stop at the limit until tomorrow (UTC)"
            ),
            Self::Exhausted { used, limit } => format!(
                "daily token budget exhausted: {used} of {limit} tokens used today; \
                 ambient cycles resume tomorrow (UTC) or when api_daily_budget is raised"
            ),
        }
    }
}

/// Pure verdict for a configured limit and today's recorded usage.
pub fn budget_verdict(limit: Option<u64>, used_today: u64) -> BudgetVerdict {
    let Some(limit) = limit.filter(|limit| *limit > 0) else {
        return BudgetVerdict::Unlimited;
    };
    if used_today >= limit {
        BudgetVerdict::Exhausted {
            used: used_today,
            limit,
        }
    } else if u128::from(used_today) * WARN_DENOMINATOR >= u128::from(limit) * WARN_NUMERATOR {
        BudgetVerdict::Warn {
            used: used_today,
            limit,
        }
    } else {
        BudgetVerdict::Within {
            used: used_today,
            limit,
        }
    }
}

/// UTC day key (`YYYY-MM-DD`) the budget bucket belongs to.
pub fn today_key() -> String {
    Utc::now().format("%Y-%m-%d").to_string()
}

impl AmbientState {
    /// Tokens recorded against `day`; a stale bucket from an earlier day
    /// counts as zero (the reset is lazy, on first read/write of a new day).
    pub fn budget_tokens_used_on(&self, day: &str) -> u64 {
        if self.budget_day == day {
            self.budget_tokens_used
        } else {
            0
        }
    }

    /// Add a finished cycle's tokens to `day`'s bucket, rolling the bucket
    /// over first when the day changed.
    pub fn record_budget_tokens(&mut self, day: &str, tokens: u64) {
        if self.budget_day != day {
            self.budget_day = day.to_string();
            self.budget_tokens_used = 0;
        }
        self.budget_tokens_used = self.budget_tokens_used.saturating_add(tokens);
    }

    /// Verdict for the configured limit against today's recorded usage.
    pub fn budget_verdict_today(&self, limit: Option<u64>) -> BudgetVerdict {
        budget_verdict(limit, self.budget_tokens_used_on(&today_key()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_or_zero_budget_is_unlimited() {
        assert_eq!(budget_verdict(None, u64::MAX), BudgetVerdict::Unlimited);
        assert_eq!(budget_verdict(Some(0), 10), BudgetVerdict::Unlimited);
        assert!(BudgetVerdict::Unlimited.allows_cycle());
    }

    #[test]
    fn warn_at_eighty_percent_stop_at_limit() {
        assert_eq!(
            budget_verdict(Some(100_000), 79_999),
            BudgetVerdict::Within {
                used: 79_999,
                limit: 100_000
            }
        );
        assert_eq!(
            budget_verdict(Some(100_000), 80_000),
            BudgetVerdict::Warn {
                used: 80_000,
                limit: 100_000
            }
        );
        assert!(budget_verdict(Some(100_000), 99_999).allows_cycle());
        let exhausted = budget_verdict(Some(100_000), 100_000);
        assert_eq!(
            exhausted,
            BudgetVerdict::Exhausted {
                used: 100_000,
                limit: 100_000
            }
        );
        assert!(!exhausted.allows_cycle());
        assert!(exhausted.describe().contains("exhausted"));
        // Overshoot from a cycle that started within budget also stops.
        assert!(!budget_verdict(Some(100_000), 250_000).allows_cycle());
    }

    #[test]
    fn daily_bucket_rolls_over_and_accumulates() {
        let mut state = AmbientState::default();
        assert_eq!(state.budget_tokens_used_on("2026-12-24"), 0);
        state.record_budget_tokens("2026-12-24", 40_000);
        state.record_budget_tokens("2026-12-24", 45_000);
        assert_eq!(state.budget_tokens_used_on("2026-12-24"), 85_000);
        // Next day reads as zero before anything is recorded...
        assert_eq!(state.budget_tokens_used_on("2026-12-25"), 0);
        // ...and recording rolls the bucket instead of adding to yesterday.
        state.record_budget_tokens("2026-12-25", 1_000);
        assert_eq!(state.budget_tokens_used_on("2026-12-25"), 1_000);
        assert_eq!(state.budget_tokens_used_on("2026-12-24"), 0);
    }
}
