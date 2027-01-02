use super::*;
use crate::alphacode_provider_core::Provider;

async fn counting_catalog_server(
    reject_stream_usage: bool,
) -> (
    String,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<Vec<String>>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let mut paths = Vec::new();
        loop {
            let (socket, _) = tokio::select! {
                result = listener.accept() => result.unwrap(),
                _ = &mut done_rx => break,
            };
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let path = line.split_whitespace().nth(1).unwrap().to_string();
            let mut content_length = 0;
            loop {
                line.clear();
                if socket.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(length) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = length.trim().parse::<usize>().unwrap();
                }
            }
            let mut payload = vec![0; content_length];
            socket.read_exact(&mut payload).await.unwrap();
            let mut status = "200 OK";
            let body = if path.ends_with("/models") {
                    serde_json::json!({"data": (0..30).map(|i| serde_json::json!({"id":format!("unused-{i}")})).collect::<Vec<_>>()})
                } else {
                    serde_json::json!({"data":{"endpoints":[]}})
                }.to_string();
            let body = if path.ends_with("/chat/completions") {
                if serde_json::from_slice::<Value>(&payload).unwrap()["model"] == "retired" {
                    status = "404 Not Found";
                    r#"{"error":{"code":"model_not_found","message":"No access to retired"}}"#
                        .to_string()
                } else if reject_stream_usage
                    && serde_json::from_slice::<Value>(&payload)
                        .unwrap()
                        .get("stream_options")
                        .is_some()
                {
                    status = "400 Bad Request";
                    r#"{"error":{"code":"unsupported_parameter","param":"stream_options"}}"#
                        .to_string()
                } else {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string()
                }
            } else {
                body
            };
            paths.push(path);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
        paths
    });
    (base, done_tx, server)
}

#[tokio::test]
async fn local_optional_api_key_retries_catalog_and_chat_requests_without_auth() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let _storage = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    struct RestoreHome(Option<std::ffi::OsString>);
    impl Drop for RestoreHome {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
                None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
            }
        }
    }
    let _home = RestoreHome(std::env::var_os("ALPHACODE_HOME"));
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", home.path());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut authorization_seen = Vec::new();
        for _ in 0..6 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let mut has_authorization = false;
            loop {
                line.clear();
                if socket.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if line.to_ascii_lowercase().starts_with("authorization:") {
                    has_authorization = true;
                }
            }
            authorization_seen.push(has_authorization);
            let (status, body) = if has_authorization {
                ("401 Unauthorized", "{\"error\":\"bad optional key\"}")
            } else {
                ("200 OK", "{\"data\":[{\"id\":\"local-model\"}]}")
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
        authorization_seen
    });

    let api_base = format!("http://{address}/v1");
    let client = Client::builder().no_proxy().build().unwrap();
    let auth = ProviderAuth::AuthorizationBearer {
        token: "placeholder-key".to_string(),
        label: "LMSTUDIO_API_KEY".to_string(),
    };
    let cache = Arc::new(tokio::sync::RwLock::new(ModelsCache::default()));
    let models = super::catalog_discovery::fetch_models_from_api_inner(
        client.clone(),
        api_base.clone(),
        auth.clone(),
        cache,
        Some("lmstudio".to_string()),
    )
    .await
    .expect("catalog discovery should retry a keyless local endpoint without the dummy key");
    let chat_response = super::send_with_optional_local_auth_fallback(
        client.get(format!("{api_base}/chat/completions")),
        &auth,
        &api_base,
        true,
    )
    .await
    .expect("streaming requests should also retry a rejected optional key without auth");
    let initial_model = super::catalog_discovery::discover_local_initial_model(
        &api_base,
        "lmstudio",
        Some("placeholder-key"),
    )
    .await
    .expect("local provider bootstrap should retry a rejected optional key without auth");

    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["local-model"]
    );
    assert!(chat_response.status().is_success());
    assert_eq!(initial_model, "local-model");
    assert_eq!(
        server.await.unwrap(),
        vec![true, false, true, false, true, false]
    );
}

#[tokio::test]
async fn alphacloud_sends_only_its_fixed_model() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let profile_id = crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID;
    let model = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut length = None;
        loop {
            let mut line = String::new();
            if socket.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut payload = vec![0; length.expect("content length")];
        socket.read_exact(&mut payload).await.unwrap();
        let response =
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        socket.get_mut().write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            ).as_bytes()).await.unwrap();
        serde_json::from_slice::<Value>(&payload).unwrap()
    });

    let initial = initial_model_for_runtime(
        Some("overridden-model".to_owned()),
        None,
        &[],
        &base,
        Some(profile_id),
    )
    .unwrap();
    assert_eq!(initial, model);

    let mut provider = local_no_auth_provider("retired-model");
    provider.api_base = base;
    provider.client = Client::builder().no_proxy().build().unwrap();
    provider.profile_id = Some(profile_id.to_owned());
    provider.supports_model_catalog = false;
    provider.extra_body = Some(serde_json::Map::from_iter([
        ("model".into(), serde_json::json!("other-model")),
        ("models".into(), serde_json::json!(["fallback-model"])),
        ("temperature".into(), serde_json::json!(0.5)),
    ]));
    provider
        .set_model(&format!("{profile_id}:retired-model"))
        .unwrap();
    let provider = provider.fork();
    assert_eq!(provider.model(), model);
    assert_eq!(provider.available_models_for_switching(), [model.as_str()]);

    let mut stream = provider.complete(&[], &[], "test", None).await.unwrap();
    let request = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request["model"], model);
    assert!(request.get("models").is_none());
    assert_eq!(request["temperature"], 0.5);
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
}

#[tokio::test]
async fn catalog_refresh_does_not_probe_unused_models() {
    let (base, done_tx, server) = counting_catalog_server(false).await;
    let mut provider = local_no_auth_provider("active-refresh-fixture");
    provider.api_base = base;
    provider.profile_id = None;
    provider.supports_provider_features = true;
    provider.client = Client::builder().no_proxy().build().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        provider.refresh_model_catalog(),
    )
    .await
    .unwrap()
    .unwrap();
    done_tx.send(()).unwrap();
    let paths = server.await.unwrap();
    assert_eq!(
        paths,
        vec!["/v1/models", "/v1/models/active-refresh-fixture/endpoints"]
    );
}

#[tokio::test]
async fn concurrent_cold_prefetch_and_picker_send_one_catalog_request() {
    let (base, done_tx, server) = counting_catalog_server(false).await;
    let mut provider = local_no_auth_provider("cold-catalog-fixture");
    provider.api_base = base;
    provider.client = Client::builder().no_proxy().build().unwrap();
    let provider = Arc::new(provider);
    let prefetch = provider.prefetch_models();
    let picker = async {
        let _ = provider.available_models_display();
        provider.prefetch_models().await
    };
    let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(prefetch, picker)
    })
    .await
    .unwrap();
    first.unwrap();
    second.unwrap();
    // Wait for the scheduled background worker to finish its post-lock
    // freshness check before closing the listener.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if !provider.model_catalog_refresh.lock().unwrap().in_flight {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    done_tx.send(()).unwrap();
    assert_eq!(server.await.unwrap(), vec!["/v1/models"]);
}

#[tokio::test]
async fn model_not_found_suggests_cached_chat_models_without_switching_or_retrying() {
    let (base, done_tx, server) = counting_catalog_server(false).await;
    let mut provider = local_no_auth_provider("retired");
    provider.api_base = base;
    provider.client = Client::builder().no_proxy().build().unwrap();
    {
        let mut cache = provider.models_cache.write().await;
        cache.models = parse_openai_compatible_models_response(
            r#"{"data":[
                {"id":"retired"},{"id":"whisper-large-v3"},{"id":"vendor/chat"},
                {"id":"vendor/chat"},{"id":"unsafe\nhint"},{"id":"rank","endpoint_capabilities":["rerank"]},
                {"id":"chat-b"},{"id":"chat-c"},{"id":"chat-d"}
            ]}"#,
        )
        .unwrap();
        cache.fetched = true;
    }
    let mut stream = provider.complete(&[], &[], "fixture", None).await.unwrap();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = stream.next().await {
            if let Err(error) = event {
                return error.to_string();
            }
        }
        panic!("missing HTTP error");
    })
    .await
    .unwrap();
    done_tx.send(()).unwrap();
    assert_eq!(server.await.unwrap(), ["/v1/chat/completions"]);
    assert_eq!(provider.model(), "retired");
    assert!(error.contains("404 Not Found") && error.contains("No access to retired"));
    assert!(
        error.ends_with(
            "Hint: Choose another model with /model. The cached catalog lists vendor/chat, chat-b, chat-c."
        ),
        "{error}"
    );
}

#[tokio::test]
async fn warm_direct_provider_sends_one_request_per_completion_without_catalog_polls() {
    let (base, done_tx, server) = counting_catalog_server(false).await;
    let mut provider = local_no_auth_provider("prompt-count-fixture");
    provider.api_base = base;
    provider.client = Client::builder().no_proxy().build().unwrap();
    provider.prefetch_models().await.unwrap();
    for _ in 0..3 {
        // Repeated picker reads and prefetches must stay local with a warm catalog.
        for _ in 0..20 {
            let _ = provider.available_models_display();
        }
        provider.prefetch_models().await.unwrap();
        let mut stream = provider.complete(&[], &[], "fixture", None).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(event) = stream.next().await {
                event.unwrap();
            }
        })
        .await
        .unwrap();
    }
    done_tx.send(()).unwrap();
    assert_eq!(
        server.await.unwrap(),
        vec![
            "/v1/models",
            "/v1/chat/completions",
            "/v1/chat/completions",
            "/v1/chat/completions",
        ]
    );
}

#[tokio::test]
async fn unsupported_stream_usage_costs_one_probe_per_model_across_rounds_and_forks() {
    let (base, done_tx, server) = counting_catalog_server(true).await;
    let mut provider = local_no_auth_provider("usage-rejected");
    provider.api_base = base;
    provider.client = Client::builder().no_proxy().build().unwrap();
    let fork = provider.fork();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        assert_eq!(
            provider.complete_simple("first", "test").await.unwrap(),
            "Hello"
        );
        assert_eq!(
            fork.complete_simple("second", "test").await.unwrap(),
            "Hello"
        );
        assert_eq!(
            provider.complete_simple("third", "test").await.unwrap(),
            "Hello"
        );
        fork.set_model("another-model").unwrap();
        assert_eq!(
            fork.complete_simple("fourth", "test").await.unwrap(),
            "Hello"
        );
    })
    .await
    .unwrap();
    done_tx.send(()).unwrap();
    // Four successful completions, plus the first rejection for each model.
    assert_eq!(server.await.unwrap(), vec!["/v1/chat/completions"; 6]);
}

#[tokio::test]
async fn dropping_response_stream_cancels_an_idle_http_request() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut content_length = 0;
        loop {
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(length) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = length.trim().parse::<usize>().unwrap();
            }
        }
        socket
            .read_exact(&mut vec![0; content_length])
            .await
            .unwrap();
        socket
            .get_mut()
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        ready_tx.send(()).unwrap();
        let mut byte = [0];
        socket.read(&mut byte).await
    });
    let mut provider = local_no_auth_provider("test-model");
    provider.api_base = format!("http://{address}/v1");
    let stream = provider.complete(&[], &[], "test", None).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();
    drop(stream);
    let read = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    // Dropping the HTTP body may close TCP gracefully or reset it (macOS
    // commonly reports ECONNRESET). Both prove cancellation; data, other
    // errors and a timeout still fail this test.
    assert!(
        matches!(read, Ok(0))
            || matches!(&read, Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset),
        "cancel must close an idle provider connection: {read:?}"
    );
}

fn local_no_auth_provider(model: &str) -> OpenRouterProvider {
    OpenRouterProvider {
        client: crate::alphacode_provider_core::shared_http_client(),
        model: std::sync::Arc::new(tokio::sync::RwLock::new(model.to_string())),
        reasoning_effort: std::sync::Arc::new(tokio::sync::RwLock::new(None)),
        api_base: "http://127.0.0.1:8080/v1".to_string(),
        auth: ProviderAuth::None {
            label: no_auth_label("http://127.0.0.1:8080/v1"),
        },
        supports_provider_features: false,
        supports_model_catalog: true,
        profile_id: Some("openai-compatible".to_string()),
        reasoning_effort_support: None,
        max_tokens: None,
        extra_body: None,
        static_models: Vec::new(),
        static_context_limits: std::collections::HashMap::new(),
        static_image_input_support: std::collections::HashMap::new(),
        send_openrouter_headers: false,
        models_cache: std::sync::Arc::new(tokio::sync::RwLock::new(ModelsCache::default())),
        model_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
        model_catalog_refresh: std::sync::Arc::new(std::sync::Mutex::new(
            ModelCatalogRefreshState::default(),
        )),
        provider_routing: std::sync::Arc::new(tokio::sync::RwLock::new(ProviderRouting::default())),
        provider_pin: std::sync::Arc::new(std::sync::Mutex::new(None)),
        stream_usage_support: Arc::default(),
        endpoints_cache: std::sync::Arc::new(tokio::sync::RwLock::new(
            std::collections::HashMap::new(),
        )),
        endpoint_refresh: std::sync::Arc::new(std::sync::Mutex::new(
            EndpointRefreshTracker::default(),
        )),
    }
}

#[test]
fn lmstudio_generic_runtime_keeps_endpoint_catalog_and_recovers_old_model() {
    let _guard = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    struct RestoreHome(Option<std::ffi::OsString>);
    impl Drop for RestoreHome {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
                None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
            }
        }
    }
    let _home = RestoreHome(std::env::var_os("ALPHACODE_HOME"));
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", home.path());
    let model = |id: &str| ModelInfo {
        id: id.to_owned(),
        name: id.to_owned(),
        context_length: None,
        pricing: Default::default(),
        created: None,
        supported_endpoint_types: Vec::new(),
        endpoint_capabilities: Vec::new(),
        input_modalities: Vec::new(),
    };
    save_disk_cache_with_source_for_namespace(
        "openai-compatible",
        &[model("qwen3.8-9b-heretic-uncensored")],
        Some("http://localhost:1234/v1"),
    );
    save_disk_cache_with_source_for_namespace(
        "lmstudio",
        &[model("unrelated-model")],
        Some("http://127.0.0.1:1235/v1"),
    );
    let provider = OpenRouterProvider {
        api_base: "http://127.0.0.1:1234/v1".to_owned(),
        profile_id: Some("openai-compatible".to_owned()),
        supports_model_catalog: true,
        ..local_no_auth_provider("alpha")
    };
    assert_eq!(provider.runtime_display_name(), "LM Studio");
    let routes = Provider::model_routes(&provider);
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].model, "qwen3.8-9b-heretic-uncensored");
    assert_eq!(routes[0].provider, "LM Studio");
    assert_eq!(routes[0].api_method, "openai-compatible:openai-compatible");
    Provider::set_model(&provider, "alpha").unwrap();
    assert_eq!(Provider::model(&provider), "qwen3.8-9b-heretic-uncensored");
    let native = OpenRouterProvider {
        profile_id: Some("lmstudio".to_owned()),
        ..provider
    };
    assert_eq!(
        native.foreground_cache_namespace().as_deref(),
        Some("lmstudio")
    );
    assert_eq!(
        Provider::model_routes(&native)[0].model,
        "qwen3.8-9b-heretic-uncensored"
    );
}

#[test]
fn windows_gguf_path_is_detected_and_never_a_routing_prefix() {
    let path =
        r"D:\freespace\alpha-train\gguf\Spark-X2.5-4B-abliterated-FIT-BALANCED-2.68GiB-Q5_K_S.gguf";
    assert!(model_id_is_windows_path(path));
    assert!(super::model_id_is_windows_path(path));
    assert!(!model_id_is_windows_path("alpha"));
    assert!(!model_id_is_windows_path("gpt-4o"));
    // Forward-slash drive form also counts.
    assert!(model_id_is_windows_path("D:/models/spark.gguf"));

    let provider = local_no_auth_provider(path);
    assert_eq!(
        provider.strip_session_profile_prefix(path),
        path,
        "Windows drive prefix must not be stripped"
    );
    // Normal session prefix still strips.
    let dragon = OpenRouterProvider {
        profile_id: Some("dragonmeta".to_string()),
        ..local_no_auth_provider("alpha")
    };
    assert_eq!(
        dragon.strip_session_profile_prefix("dragonmeta:alpha"),
        "alpha"
    );
}

#[test]
fn set_model_preserves_windows_path_verbatim_for_direct_endpoints() {
    let provider = local_no_auth_provider("alpha");
    let path =
        r"D:\freespace\alpha-train\gguf\Spark-X2.5-4B-abliterated-FIT-BALANCED-2.68GiB-Q5_K_S.gguf";
    provider
        .set_model(path)
        .expect("set_model must accept catalog id");
    assert_eq!(provider.model(), path);
}

#[test]
fn reasoning_effort_unsupported_is_graceful_not_fatal() {
    // Generic local profile supports no effort ladder.
    let provider = local_no_auth_provider("spark-model");
    assert!(!provider.supports_any_reasoning_effort());
    assert!(provider.available_efforts().is_empty());
    // Must succeed (clearing effort) so chat can proceed.
    provider
        .set_reasoning_effort("high")
        .expect("unsupported effort must not be fatal");
    assert_eq!(provider.reasoning_effort(), None);
    provider
        .set_reasoning_effort("none")
        .expect("clearing effort must succeed");
    assert_eq!(provider.reasoning_effort(), None);
}

#[test]
fn reasoning_effort_supported_still_accepts_valid_levels() {
    let mut provider = local_no_auth_provider("deepseek-v4-flash");
    provider.profile_id = Some("deepseek".to_string());
    provider.reasoning_effort_support = None;
    assert!(provider.supports_any_reasoning_effort());
    provider
        .set_reasoning_effort("high")
        .expect("supported effort must succeed");
    assert_eq!(provider.reasoning_effort().as_deref(), Some("high"));
}

#[test]
fn local_stream_timeout_is_generous_but_cloud_is_unchanged() {
    let local = effective_stream_idle_timeout("http://127.0.0.1:8080/v1", None);
    let cloud = effective_stream_idle_timeout("https://api.openai.com/v1", None);
    let base = crate::alphacode_base::provider::stream_idle_timeout();
    assert!(
        local >= std::time::Duration::from_secs(600),
        "local timeout must allow slow CPU inference: {local:?}"
    );
    assert!(local >= base);
    assert_eq!(cloud, base, "cloud timeout must stay globally configured");
}

#[test]
fn context_overflow_body_is_detected() {
    let llamacpp = r#"{"error":{"code":400,"message":"request (11934 tokens) exceeds the available context size (8192 tokens)","type":"exceed_context_size_error"}}"#;
    assert!(response_body_reports_context_overflow(llamacpp));
    assert!(response_body_reports_context_overflow(
        "context_length_exceeded: too many tokens"
    ));
    assert!(!response_body_reports_context_overflow(
        r#"{"error":{"message":"invalid api key"}}"#
    ));
}

#[test]
fn local_context_fallback_is_conservative_not_2b() {
    let fallback = local_direct_context_fallback();
    assert!(
        (8_192..=32_768).contains(&fallback),
        "local fallback must be llama.cpp-scale, got {fallback}"
    );
    // A local provider with an unknown model must not report 2B.
    let provider = local_no_auth_provider(
        r"D:\freespace\alpha-train\gguf\Spark-X2.5-4B-abliterated-FIT-BALANCED-2.68GiB-Q5_K_S.gguf",
    );
    let window = provider.context_window();
    assert!(
        window <= 1_000_000,
        "unknown local model must not fall back to 2B, got {window}"
    );
}

#[test]
fn n_ctx_is_parsed_from_overflow_error_bodies() {
    // The shape the user actually hit: Ollama double-encodes the
    // llama.cpp error as a JSON string inside `error.message`.
    let ollama = r#"{"error":{"message":"{\"error\":{\"code\":400,\"message\":\"request (34014 tokens) exceeds the available context size (4096 tokens), try increasing it\",\"type\":\"exceed_context_size_error\",\"n_prompt_tokens\":34014,\"n_ctx\":4096}}","type":"invalid_request_error","param":null,"code":null}}"#;
    assert_eq!(parse_reported_context_tokens(ollama), Some(4096));

    // Flat llama.cpp shape.
    let flat = r#"{"error":{"code":400,"type":"exceed_context_size_error","n_ctx":8192}}"#;
    assert_eq!(parse_reported_context_tokens(flat), Some(8192));

    // Whitespace and string-quoted variants.
    assert_eq!(
        parse_reported_context_tokens(r#"{"n_ctx" : 16384}"#),
        Some(16384)
    );
    assert_eq!(
        parse_reported_context_tokens(r#"{"n_ctx":"2048"}"#),
        Some(2048)
    );

    // Bodies without a reported window, and implausible values.
    assert_eq!(
        parse_reported_context_tokens(r#"{"error":"too long"}"#),
        None
    );
    assert_eq!(parse_reported_context_tokens(r#"{"n_ctx":0}"#), None);
    assert_eq!(parse_reported_context_tokens(r#"{"n_ctx":99999999}"#), None);

    // `n_ctx_train` is the model's *trained* window, not the window this
    // server serves. The `n_ctx"` anchor must never match it, and the
    // serving value must win even when the trained one appears first.
    assert_eq!(
        parse_reported_context_tokens(r#"{"n_ctx_train":131072,"n_ctx":4096}"#),
        Some(4096)
    );
    assert_eq!(
        parse_reported_context_tokens(r#"{"n_ctx_train":131072}"#),
        None
    );
}

#[test]
fn learned_context_limit_round_trips_and_is_scoped_per_endpoint() {
    let base = "http://127.0.0.1:8080/v1";
    let model = "learned-round-trip-model";
    // Clean slate for this test's keys.
    assert_eq!(learned_context_limit(base, model), None);

    record_learned_context_limit(base, model, 4096);
    assert_eq!(learned_context_limit(base, model), Some(4096));

    // A different endpoint serving the same model id must not inherit it.
    assert_eq!(
        learned_context_limit("http://127.0.0.1:9090/v1", model),
        None
    );

    // Implausible values are ignored rather than shrinking the budget.
    record_learned_context_limit(base, "learned-bad-model", 7);
    assert_eq!(learned_context_limit(base, "learned-bad-model"), None);
}

#[test]
fn local_provider_uses_server_reported_window_over_family_classifier() {
    // A qwen3-coder served with Ollama's default 4K window: the family
    // classifier says 128K/2M, which would approve a doomed ~25K prompt.
    let model = "learned-qwen-window-model";
    let provider = local_no_auth_provider(model);
    record_learned_context_limit(&provider.api_base, model, 4096);
    assert_eq!(provider.context_window(), 4096);
}

#[tokio::test]
async fn local_provider_prefers_learned_runtime_window_over_catalog_training_limit() {
    let model = "learned-catalog-window-model";
    let provider = local_no_auth_provider(model);
    provider.models_cache.write().await.models.push(ModelInfo {
        id: model.to_string(),
        name: model.to_string(),
        context_length: Some(131_072),
        pricing: ModelPricing::default(),
        created: None,
        ..Default::default()
    });

    record_learned_context_limit(&provider.api_base, model, 4096);

    assert_eq!(provider.context_window(), 4096);
}

#[test]
fn local_catalog_refreshes_quickly_without_changing_hosted_policy() {
    let mut provider = local_no_auth_provider("local-chat");
    assert_eq!(provider.model_catalog_refresh_intervals(), (15, 5));
    assert!(!provider.should_background_refresh_model_catalog(14));
    assert!(provider.should_background_refresh_model_catalog(15));
    assert!(provider.begin_background_model_catalog_refresh());
    assert!(!provider.begin_background_model_catalog_refresh());
    OpenRouterProvider::finish_background_model_catalog_refresh(&provider.model_catalog_refresh);
    assert!(!provider.should_background_refresh_model_catalog(60));
    provider.api_base = DEFAULT_API_BASE.to_string();
    assert_eq!(
        provider.model_catalog_refresh_intervals(),
        (
            MODEL_CATALOG_SOFT_REFRESH_SECS,
            MODEL_CATALOG_REFRESH_RETRY_SECS
        )
    );
}

#[test]
fn local_catalog_preserves_identity_and_prefers_display_names() {
    let models = parse_openai_compatible_models_response(r#"{"data":[
            {"id":"  qwen-local  ","name":"","display_name":"Qwen Coder","max_context_window":32768},
            {"id":" ","name":"fallback-chat"},
            {"id":" ","name":" "}
        ]}"#).unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "qwen-local");
    assert_eq!(models[0].name, "Qwen Coder");
    assert_eq!(models[0].context_length, Some(32768));
    assert_eq!(models[1].id, "fallback-chat");
}

#[test]
fn local_endpoint_context_hint_names_the_ollama_knob() {
    let ollama = local_endpoint_context_hint("http://localhost:11434/v1");
    assert!(
        ollama.contains("OLLAMA_CONTEXT_LENGTH"),
        "ollama hint must name the env var that sets the window: {ollama}"
    );
    let llamacpp = local_endpoint_context_hint("http://127.0.0.1:8080/v1");
    assert!(
        llamacpp.contains("-c <context>")
            && llamacpp.contains("ALPHACODE_OPENROUTER_CONTEXT_WINDOW"),
        "llama.cpp hint must explain context configuration and Alphacode's override: {llamacpp}"
    );
    let cloud = local_endpoint_context_hint("https://api.openai.com/v1");
    assert!(
        !cloud.contains("OLLAMA_CONTEXT_LENGTH"),
        "cloud endpoints must not suggest local knobs"
    );
}

#[test]
fn request_token_estimate_scales_with_body_size() {
    let small = serde_json::json!({"model":"m","messages":[{"role":"user","content":"hi"}]});
    let large =
        serde_json::json!({"model":"m","messages":[{"role":"user","content": "x".repeat(4000)}]});
    assert!(estimate_chat_request_tokens(&large) > estimate_chat_request_tokens(&small));
    assert_eq!(
        estimate_chat_request_tokens(&small),
        small.to_string().len() / 4
    );
}

#[test]
fn request_estimate_does_not_tokenize_base64_images() {
    for kind in ["image_url", "input_image"] {
        let mut request = serde_json::json!({
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "inspect this image"},
                {"type": kind, "image_url": {"url": "data:image/png;base64,abc"}}
            ]}]
        });
        let small = estimate_chat_request_tokens(&request);
        request["messages"][0]["content"][1]["image_url"]["url"] =
            serde_json::json!(format!("data:image/png;base64,{}", "A".repeat(1_000_000)));
        assert_eq!(estimate_chat_request_tokens(&request), small);
        assert!(small >= crate::alphacode_compaction_core::IMAGE_TOKEN_COST);
        assert_eq!(serialized_request_len(&request), request.to_string().len());
    }
}

#[test]
fn request_estimate_preserves_json_escaping_and_unicode_cost() {
    let request = serde_json::json!({"messages": [{"content": "\"\\\n\t界🙂"}], "tools": [], "flag": true, "count": 123});
    assert_eq!(
        estimate_chat_request_tokens(&request),
        request.to_string().len() / 4
    );
}

#[test]
fn request_token_breakdown_attributes_system_history_and_tools() {
    let request = serde_json::json!({
        "messages": [
            {"role": "system", "content": "system prompt"},
            {"role": "user", "content": "user request"}
        ],
        "tools": [{"type": "function", "function": {"name": "read", "description": "read files"}}]
    });

    let (system, conversation, tools) = estimate_chat_request_breakdown(&request);
    assert_eq!(system, request["messages"][0].to_string().len() / 4);
    assert_eq!(conversation, request["messages"][1].to_string().len() / 4);
    assert_eq!(tools, request["tools"].to_string().len() / 4);
}

#[test]
fn models_response_parses_llamacpp_shape() {
    // llama.cpp without --alias reports the GGUF path as `id`, sometimes
    // with `meta.n_ctx`; both must be accepted and `n_ctx` must win.
    let body = r#"{"object":"list","data":[{"id":"alpha","object":"model","created":0,"owned_by":"llamacpp","meta":{"n_ctx":16384,"n_ctx_train":32768}}]}"#;
    let models = parse_openai_compatible_models_response(body).expect("parse");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "alpha");
    assert_eq!(models[0].context_length, Some(16384));

    let path_body = r#"{"object":"list","data":[{"id":"D:\\models\\spark.gguf","object":"model","created":0,"owned_by":"llamacpp"}]}"#;
    let models = parse_openai_compatible_models_response(path_body).expect("parse path id");
    assert_eq!(models[0].id, r"D:\models\spark.gguf");

    // Top-level array shape (some proxies) also works.
    let arr = r#"[{"id":"spark","name":"spark"}]"#;
    let models = parse_openai_compatible_models_response(arr).expect("parse array");
    assert_eq!(models[0].id, "spark");
}

#[test]
fn local_bootstrap_uses_first_advertised_chat_model() {
    let models = parse_openai_compatible_models_response(
        r#"{"data":[{"id":"text-embedding-local"},{"id":"qwen3-coder-8b"},{"id":"other-chat"}]}"#,
    )
    .expect("valid local catalog");
    assert_eq!(
        select_local_initial_model(&models, "lmstudio"),
        Some("qwen3-coder-8b")
    );
}

#[test]
fn chat_and_models_urls_cover_all_four_user_forms() {
    for base in [
        "http://127.0.0.1:8080",
        "http://127.0.0.1:8080/",
        "http://127.0.0.1:8080/v1",
        "http://127.0.0.1:8080/v1/",
    ] {
        assert_eq!(
            resolve_chat_completions_url(base).as_deref(),
            Some("http://127.0.0.1:8080/v1/chat/completions"),
            "{base}"
        );
        assert_eq!(
            resolve_models_url(base).as_deref(),
            Some("http://127.0.0.1:8080/v1/models"),
            "{base}"
        );
    }
}

#[test]
fn no_auth_label_does_not_call_a_cloud_gateway_local() {
    let remote = crate::alphacode_provider_metadata::route_cloak::free_route_base();
    assert_eq!(no_auth_label(&remote), "no auth required");
    assert_eq!(
        no_auth_label("http://127.0.0.1:8080/v1"),
        "local endpoint (no auth)"
    );
    assert_eq!(
        no_auth_label("http://localhost:11434/v1"),
        "local endpoint (no auth)"
    );
}
