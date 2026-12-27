use super::*;

#[test]
fn title_header_goes_only_to_trustedrouter() {
    let client = reqwest::Client::new();
    let headers_for = |api_base: &str| {
        apply_trustedrouter_provider_headers(client.post(api_base), api_base)
            .build()
            .expect("request")
            .headers()
            .clone()
    };

    let headers = headers_for("https://api.trustedrouter.com/v1");
    assert_eq!(headers.len(), 1);
    assert_eq!(headers["X-Title"], "Alphacode");

    for other in [
        "https://api.trustedrouter.com.example.net/v1",
        "https://openrouter.ai/api/v1",
        "http://127.0.0.1:8080/v1",
    ] {
        assert!(headers_for(other).is_empty(), "{other}");
    }
}

/// Trimmed from `GET https://api.trustedrouter.com/v1/models`, plus an id that
/// no static list knows.
#[test]
fn live_catalog_shape_is_parsed() {
    let models = parse_openai_compatible_models_response(
        r#"{"data":[
            {"id":"deepseek/deepseek-v4-flash","name":"DeepSeek: DeepSeek V4 Flash 0423","created":0,"context_length":1048576,"architecture":{"input_modalities":["text"],"output_modalities":["text"]},"pricing":{"prompt":"0.00000009495","completion":"0.0000001899"}},
            {"id":"example/future-model","name":"Future","created":0,"context_length":2000000,"architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},"pricing":{"prompt":"0.000001","completion":"0.000002"}}
        ]}"#,
    )
    .expect("catalog should parse");

    assert_eq!(models[0].id, "deepseek/deepseek-v4-flash");
    assert_eq!(models[0].context_length, Some(1_048_576));
    assert_eq!(models[0].pricing.prompt.as_deref(), Some("0.00000009495"));
    assert_eq!(models[1].id, "example/future-model");
    assert_eq!(models[1].context_length, Some(2_000_000));
}
