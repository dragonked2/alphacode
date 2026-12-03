use super::format_token_value_usd;

#[test]
fn token_value_uses_ten_dollars_per_million_tokens() {
    assert_eq!(format_token_value_usd(0), "$0.00");
    assert_eq!(format_token_value_usd(1), "$0.00001");
    assert_eq!(format_token_value_usd(100), "$0.001");
    assert_eq!(format_token_value_usd(1_000_000), "$10.00");
    assert_eq!(format_token_value_usd(2_500_000), "$25.00");
}
