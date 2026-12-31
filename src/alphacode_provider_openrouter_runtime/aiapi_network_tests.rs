use super::*;

#[test]
fn title_header_goes_only_to_aiapi_network() {
    let client = reqwest::Client::new();
    let headers_for = |api_base: &str| {
        apply_aiapi_network_provider_headers(client.post(api_base), api_base)
            .build()
            .expect("request")
            .headers()
            .clone()
    };

    let headers = headers_for("https://api.aiapi.network/v1");
    assert_eq!(headers.len(), 1);
    assert_eq!(headers["X-Title"], "Alphacode");

    for other in [
        "https://api.aiapi.network.example.net/v1",
        "https://openrouter.ai/api/v1",
        "http://127.0.0.1:8080/v1",
    ] {
        assert!(headers_for(other).is_empty(), "{other}");
    }
}

/// The documented `GET /v1/models` shape. Only the `type` says that a row such
/// as `example-t2v` cannot chat.
#[test]
fn live_catalog_type_is_parsed() {
    let models = parse_openai_compatible_models_response(
        r#"{"object":"list","data":[
            {"id":"example-text","object":"model","created":0,"name":"Example","type":"text","context_length":128000,"max_output_tokens":16000,"price_usd":{"input_per_1m":1},"features":["tools"]},
            {"id":"example-t2v","object":"model","created":0,"name":"Example video","type":"video","price_usd":{"per_unit":1,"unit":"second"}}
        ]}"#,
    )
    .expect("catalog should parse");

    assert_eq!(models[0].context_length, Some(128_000));
    assert_eq!(models[0].endpoint_capabilities, ["text"]);
    assert_eq!(models[1].endpoint_capabilities, ["video"]);
}
