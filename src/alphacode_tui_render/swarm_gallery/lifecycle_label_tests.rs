use super::{card_status_label, format_model};

#[test]
fn queued_and_network_wait_are_not_reported_as_working() {
    assert_eq!(card_status_label("queued"), "Queued");
    assert_eq!(card_status_label("waiting_network"), "Waiting for network");
    assert_eq!(card_status_label("unrecognized"), "Unknown");
}

#[test]
fn model_variants_remain_distinguishable() {
    assert_eq!(format_model("openai:gpt-5.6-sol"), "GPT-5.6-sol");
    assert_eq!(format_model("openai:gpt-5.6-luna"), "GPT-5.6-luna");
}
