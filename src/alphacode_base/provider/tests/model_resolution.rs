

// --- Migrated from the OpenRouter runtime tests: these exercise MultiProvider
// --- routing/identity with a real OpenRouter runtime via the registry.

struct OrEnvVarGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl OrEnvVarGuard {
    fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let previous = std::env::var_os(key);
        crate::alphacode_core::env::set_var(key, value);
        Self { key, previous }
    }

    fn remove(key: &'static str) -> Self {
        let previous = std::env::var_os(key);
        crate::alphacode_core::env::remove_var(key);
        Self { key, previous }
    }
}

impl Drop for OrEnvVarGuard {
    fn drop(&mut self) {
        if let Some(previous) = &self.previous {
            crate::alphacode_core::env::set_var(self.key, previous);
        } else {
            crate::alphacode_core::env::remove_var(self.key);
        }
    }
}

fn isolate_openrouter_autodetect_env_or() -> Vec<OrEnvVarGuard> {
    let mut guards = vec![
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_API_BASE"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_API_KEY_NAME"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_ENV_FILE"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_MODEL"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_CACHE_NAMESPACE"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_TRANSPORT_STATE"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_PROVIDER_FEATURES"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_MODEL_CATALOG"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_AUTH_HEADER"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_AUTH_HEADER_NAME"),
        OrEnvVarGuard::remove("ALPHACODE_OPENROUTER_STATIC_MODELS"),
        OrEnvVarGuard::remove("ALPHACODE_ACTIVE_PROVIDER"),
        OrEnvVarGuard::remove("ALPHACODE_RUNTIME_PROVIDER"),
        OrEnvVarGuard::remove("ALPHACODE_NAMED_PROVIDER_PROFILE"),
        OrEnvVarGuard::remove("ALPHACODE_PROVIDER_PROFILE_NAME"),
        OrEnvVarGuard::remove("ALPHACODE_PROVIDER_PROFILE_ACTIVE"),
        OrEnvVarGuard::remove("ALPHACODE_OPENAI_COMPAT_API_BASE"),
        OrEnvVarGuard::remove("ALPHACODE_OPENAI_COMPAT_API_KEY_NAME"),
        OrEnvVarGuard::remove("ALPHACODE_OPENAI_COMPAT_ENV_FILE"),
        OrEnvVarGuard::remove("ALPHACODE_OPENAI_COMPAT_SETUP_URL"),
        OrEnvVarGuard::remove("ALPHACODE_OPENAI_COMPAT_DEFAULT_MODEL"),
        OrEnvVarGuard::remove("ALPHACODE_OPENAI_COMPAT_LOCAL_ENABLED"),
        OrEnvVarGuard::remove("OPENROUTER_API_KEY"),
    ];
    guards.extend(
        crate::provider_catalog::openai_compatible_profiles()
            .iter()
            .map(|profile| OrEnvVarGuard::remove(profile.api_key_env)),
    );
    guards
}

fn spawn_single_response_chat_server_or() -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fake provider server");
    let addr = listener.local_addr().expect("fake provider addr");
    let (request_tx, request_rx) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept fake provider request");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .expect("set read timeout");
        let mut request = vec![0u8; 16384];
        let n = stream.read(&mut request).unwrap_or(0);
        let request = String::from_utf8_lossy(&request[..n]).into_owned();
        let _ = request_tx.send(request);

        let body = "data: [DONE]\n\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .expect("write fake provider response");
    });

    (format!("http://{addr}/v1"), request_rx)
}

#[path = "model_resolution/model_selection.rs"]
mod model_selection;

#[path = "model_resolution/onboarding_and_auth.rs"]
mod onboarding_and_auth;

#[path = "model_resolution/input_and_commands.rs"]
mod input_and_commands;
