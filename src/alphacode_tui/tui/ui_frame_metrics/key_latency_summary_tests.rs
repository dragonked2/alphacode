use super::*;

#[test]
fn latency_percentiles_report_tail_and_warmup_without_hiding_outliers() {
    let samples: VecDeque<f64> = (1..=100).rev().map(|n| n as f64).collect();
    let summary = summarize_key_to_paint(&samples);
    assert_eq!(summary["p50_ms"], 50.0);
    assert_eq!(summary["p95_ms"], 95.0);
    assert_eq!(summary["p99_ms"], 99.0);
    assert_eq!(summary["max_ms"], 100.0);
    assert_eq!(summary["p99_warm"], true);
    assert_eq!(summary["sample_unit"], "frames_with_input");
    let cold = summarize_key_to_paint(&VecDeque::from([1.0, 999.0]));
    assert_eq!(cold["p99_ms"], 999.0);
    assert_eq!(cold["p99_warm"], false);
    assert!(summarize_key_to_paint(&VecDeque::new()).is_null());
}

#[test]
fn latency_history_is_bounded_and_keeps_the_latest_samples() {
    let mut samples = VecDeque::new();
    for n in 0..KEY_TO_PAINT_CAPACITY * 2 {
        push_key_to_paint_sample(&mut samples, n as f64);
    }
    assert_eq!(samples.len(), KEY_TO_PAINT_CAPACITY);
    assert_eq!(samples.front(), Some(&(KEY_TO_PAINT_CAPACITY as f64)));
    assert_eq!(
        samples.back(),
        Some(&((KEY_TO_PAINT_CAPACITY * 2 - 1) as f64))
    );
}
