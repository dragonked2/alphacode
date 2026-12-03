use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn rate_limit_returns_to_the_agent_without_nested_retries() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/generate", listener.local_addr().unwrap());
    let server = crate::alphacode_provider_core::request_audit::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        assert!(socket.read(&mut bytes).await.unwrap() > 0);
        socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 30\r\nContent-Length: 19\r\nConnection: close\r\n\r\nrate limit exceeded").await.unwrap();
    });
    let provider = GeminiProvider {
        client: reqwest::Client::builder().no_proxy().build().unwrap(),
        model: Arc::new(RwLock::new("lab".into())),
        state: Arc::new(Mutex::new(None)),
        fetched_models: Arc::new(RwLock::new(Vec::new())),
        code_assist_unsupported: Arc::new(AtomicBool::new(false)),
        antigravity_fallback: Arc::new(Mutex::new(None)),
        antigravity_gemini_models: Arc::new(RwLock::new(Vec::new())),
    };
    let error = tokio::time::timeout(
        Duration::from_secs(2),
        provider.send_with_retry(|client| client.post(&url), &url),
    )
    .await
    .expect("provider must return the first 429 instead of sleeping in an inner retry loop")
    .unwrap_err();
    assert!(error.to_string().contains("429"));
    let hint = crate::alphacode_provider_core::retry_after::retry_after_from_error(&error).unwrap();
    assert!(hint >= Duration::from_secs(25));
    server.await.unwrap();
}

#[test]
fn detects_google_code_assist_individual_retirement_errors() {
    let err = anyhow::anyhow!(
        "HTTP 400 Bad Request: This client is no longer supported for Gemini Code Assist for individuals. To continue using Gemini, please migrate to the Antigravity suite of products: https://antigravity.google"
    );
    assert!(is_gemini_code_assist_unsupported_error(&err));

    let retired = code_assist_retired_error(err);
    assert!(is_gemini_code_assist_unsupported_error(&retired));
    assert_eq!(
        crate::alphacode_provider_core::classify_failover_error_message(&retired.to_string()),
        crate::alphacode_provider_core::FailoverDecision::RetryAndMarkUnavailable
    );
    assert!(
        retired
            .to_string()
            .to_ascii_lowercase()
            .contains("antigravity")
    );
}

#[test]
fn maps_retired_gemini_models_to_antigravity_equivalents() {
    let catalog = vec![
        "claude-sonnet-4-6".to_string(),
        "gemini-3.1-pro-high".to_string(),
        "gemini-3.1-pro-low".to_string(),
        "gemini-3-flash".to_string(),
        "gemini-2.5-pro".to_string(),
    ];

    assert_eq!(
        map_gemini_model_for_antigravity("gemini-2.5-pro", &catalog),
        "gemini-2.5-pro"
    );
    assert_eq!(
        map_gemini_model_for_antigravity("gemini-3.1-pro-preview", &catalog),
        "gemini-3.1-pro-high"
    );
    assert_eq!(
        map_gemini_model_for_antigravity("gemini-3-flash-preview", &catalog),
        "gemini-3-flash"
    );
    assert_eq!(
        map_gemini_model_for_antigravity("gemini-2.0-flash", &catalog),
        "gemini-3-flash"
    );
}

#[test]
fn filters_antigravity_catalog_to_gemini_models_in_preferred_order() {
    let filtered = filter_antigravity_gemini_models(vec![
        "claude-opus-4-6-thinking".to_string(),
        "gpt-oss-120b-medium".to_string(),
        "chat_20706".to_string(),
        "gemini-2.5-pro".to_string(),
        "gemini-3-flash".to_string(),
        "gemini-3.1-pro-high".to_string(),
    ]);
    assert_eq!(
        filtered,
        vec![
            "gemini-3.1-pro-high".to_string(),
            "gemini-3-flash".to_string(),
            "gemini-2.5-pro".to_string(),
        ]
    );
}
