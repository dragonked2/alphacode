use super::*;

#[test]
fn recovers_full_capacity_after_rate_limit_burst() {
    let mut controller = AdaptiveConcurrency::new(16);
    for _ in 0..RATE_LIMIT_BACKOFF_THRESHOLD {
        controller.record_rate_limit_hit();
    }
    assert_eq!(controller.max_concurrent(), 8);
    for _ in 0..(RATE_LIMIT_RECOVERY_LOOPS * 16) {
        controller.tick_recovery();
        assert!(controller.max_concurrent() <= 16);
    }
    assert_eq!(controller.max_concurrent(), 16);
    assert_eq!(controller.recovery_loops_remaining, 0);
}
