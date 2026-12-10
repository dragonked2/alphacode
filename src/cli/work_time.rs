//! A stable stderr footer, including recoverable panics and early returns.
use std::time::Instant;

pub(super) struct WorkTime {
    started: Instant,
    outcome: &'static str,
    enabled: bool,
}

impl WorkTime {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            started: Instant::now(),
            outcome: "stopped",
            enabled,
        }
    }

    pub(super) fn set_outcome(&mut self, outcome: &'static str) {
        self.outcome = outcome;
    }
}

impl Drop for WorkTime {
    fn drop(&mut self) {
        if !self.enabled {
            return;
        }
        let outcome = if std::thread::panicking() {
            "crashed"
        } else {
            self.outcome
        };
        let milliseconds = self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let duration = crate::alphacode_message_types::Message::format_duration(milliseconds);
        // A closed stderr must never cause a second panic during unwinding.
        let _ = std::io::Write::write_all(
            &mut std::io::stderr().lock(),
            format!("Worked for {duration} ({outcome})\n").as_bytes(),
        );
    }
}
