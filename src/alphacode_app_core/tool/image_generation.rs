//! Image generation independent of the model handling the conversation.
//!
//! The tool resolves a backend at call time rather than hardcoding one
//! provider: it prefers the active OpenAI-compatible provider (AlphaCloud,
//! NVIDIA NIM, DeepSeek, a custom endpoint, ...) and falls back to OpenAI's
//! dedicated image API only when the active provider does not expose an
//! OpenAI-compatible route. That is what lets a free model generate an image
//! without a separately configured OpenAI key.
//!
//! Some providers (e.g. Uncensored) serve image generation through an async
//! endpoint: POST returns `202` with a `job_id`/`status_url`, and the caller
//! must poll until the job completes, then download the produced image from
//! the returned `image_url`.
use super::{Tool, ToolContext, ToolExecutionClass, ToolOutput};
use crate::alphacode_app_core::bus::{Bus, BusEvent, SidePanelUpdated};
use anyhow::{Context, Result};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const UNCENSORED_POLL_INTERVAL: Duration = Duration::from_secs(3);
const UNCENSORED_MAX_POLLS: u32 = 100; // up to ~5 minutes

pub struct ImageGenerationTool;

#[derive(Deserialize)]
struct Input {
    prompt: String,
    #[serde(default = "default_size")]
    size: String,
}

fn default_size() -> String {
    "1024x1024".into()
}

/// A resolved image backend: where to send the request, how to authenticate,
/// and which wire shape the endpoint speaks.
struct ImageBackend {
    /// Full URL to POST the generation request to.
    url: String,
    api_key: Option<String>,
    /// Optional custom auth header name (e.g. `x-api-key` instead of
    /// `Authorization: Bearer`).
    auth_header: Option<String>,
    /// Provider label recorded in the sidecar metadata.
    provider: String,
    model: String,
    /// `true` for OpenAI-compatible gateways: send a chat/completions request
    /// with `modalities: ["image", "text"]`, the shape a free/hosted gateway
    /// that fronts an image-capable model answers. `false` for OpenAI's
    /// dedicated `images/generations` endpoint or a provider's dedicated
    /// image endpoint.
    via_chat: bool,
    /// `true` to POST directly to the `images/generations` endpoint shape
    /// (model + prompt body) instead of the chat/completions route.
    direct_image: bool,
    /// `true` if the provider's image endpoint is async (returns a job to poll
    /// instead of inline base64 bytes). Requires `direct_image`.
    async_poll: bool,
}

impl ImageGenerationTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for ImageGenerationTool {
    fn name(&self) -> &str {
        "image_generation"
    }

    fn description(&self) -> &str {
        "Generate a new photo, illustration, or other image from a prompt. Saves a PNG and opens its preview in the GUI. Available independently of the chat model: it uses the active provider when that provider speaks the OpenAI-compatible image API (including the free tier), and otherwise falls back to an OpenAI image API key. Call this for image creation requests instead of offering image search or drawing code."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["prompt"],
            "properties": {
                "intent": super::intent_schema_property(),
                "prompt": {"type": "string", "description": "Detailed description of the requested image."},
                "size": {"type": "string", "enum": ["1024x1024", "1536x1024", "1024x1536"], "default": "1024x1024"}
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> ToolExecutionClass {
        ToolExecutionClass::ExternalEffect
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let input: Input =
            serde_json::from_value(input).context("Invalid image generation input")?;
        anyhow::ensure!(
            !input.prompt.trim().is_empty(),
            "Image prompt must not be empty"
        );
        anyhow::ensure!(
            matches!(input.size.as_str(), "1024x1024" | "1536x1024" | "1024x1536"),
            "Unsupported image size"
        );

        let backend = resolve_image_backend()?;
        let request_body = if backend.via_chat {
            json!({
                "model": backend.model,
                "messages": [{"role": "user", "content": input.prompt}],
                "modalities": ["image", "text"],
            })
        } else if backend.direct_image {
            let size: Vec<&str> = input.size.split('x').collect();
            let (width, height) = if size.len() == 2 {
                (size[0].parse::<u32>().unwrap_or(1024), size[1].parse::<u32>().unwrap_or(1024))
            } else {
                (1024, 1024)
            };
            json!({
                "model": backend.model,
                "prompt": input.prompt,
                "image_width": width,
                "image_height": height,
            })
        } else {
            json!({
                "model": backend.model,
                "prompt": input.prompt,
                "size": input.size,
                "n": 1,
                "output_format": "png",
            })
        };

        let mut request = crate::provider::shared_http_client()
            .post(&backend.url)
            .timeout(Duration::from_secs(240))
            .json(&request_body);
        match (backend.auth_header.as_deref(), backend.api_key.as_deref()) {
            (Some(header), Some(key)) => {
                request = request.header(header, key);
            }
            (None, Some(key)) => {
                request = request.bearer_auth(key);
            }
            _ => {}
        }

        let response = request
            .send()
            .await
            .context("Image generation request failed")?
            .error_for_status()
            .with_context(|| {
                format!(
                    "Image backend ({}) rejected generation; check that the active model is \
                     image-capable and that any configured quota has not been exhausted",
                    backend.provider
                )
            })?;

        // Uncensored returns `202` with a `job_id`/`status_url`. Poll until
        // complete, then download the produced image from `image_url`.
        if backend.async_poll {
            let status_url = response
                .json::<Value>()
                .await
                .context("Invalid image backend response")?
                .get("status_url")
                .and_then(Value::as_str)
                .context("Image backend returned no status_url to poll")?;
            let image_url = poll_until_complete(&backend, status_url).await?;
            let bytes = download_image(&backend, &image_url).await?;
            return save_bytes(&bytes, &ctx, &backend.provider, &backend.model).await;
        }

        let mut body = Vec::new();
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.context("Reading generated image response")?;
            anyhow::ensure!(
                body.len().saturating_add(chunk.len()) <= MAX_RESPONSE_BYTES,
                "Image response exceeded 32 MiB"
            );
            body.extend_from_slice(&chunk);
        }
        let response: Value =
            serde_json::from_slice(&body).context("Invalid image backend response")?;
        save_response(&response, &ctx, &backend.provider, &backend.model).await
    }
}

/// Resolve the image backend.
///
/// Preference order:
<<<<<<< HEAD
/// 1. The active provider, when it is an OpenAI-compatible profile (AlphaCloud
=======
/// 1. The active provider, when it is an OpenAI-compatible provider (GraphRouter
>>>>>>> origin/pr/194
///    Free, NVIDIA NIM, DeepSeek, a custom endpoint, ...): use the profile's
///    own `api_base`, key, and the active model, via the chat `modalities`
///    route. This lets a free model generate without any extra credential.
/// 2. OpenAI's dedicated `images/generations` endpoint with `OPENAI_API_KEY`.
fn resolve_image_backend() -> Result<ImageBackend> {
    if let Some(provider) = crate::provider::active_provider_fork()
        // The runtime display name maps back to the bundled OpenAI-compatible
        // profile (the free tier and every direct profile set it), so the tool
        // needs no access to the provider registry internals.
        && let Some(profile_id) =
            crate::provider_catalog::openai_compatible_profile_id_for_display_name(
                &provider.display_name(),
            )
        && let Some(profile) = crate::provider_catalog::openai_compatible_profile_by_id(profile_id)
    {
        let api_base = crate::alphacode_provider_metadata::route_cloak::api_base_for(&profile);
        let api_key = crate::alphacode_provider_env::current_api_key_from_rotation(
            profile.api_key_env,
            profile.env_file,
        );
        // A key-required profile with no key would only 401; fall through to
        // the OpenAI path, whose error names the actionable fix.
        if (!profile.requires_api_key || api_key.is_some())
            && let Some(url) = crate::alphacode_provider_metadata::openai_compat_request_url(
                &api_base,
                "chat/completions",
            )
        {
            // Uncensored uses a dedicated direct images/generations endpoint
            // with an `x-api-key` header instead of the chat/completions route.
            // Its image generation is async: POST returns `202` with a
            // `job_id`/`status_url`, then the client polls until complete.
            if profile.id == "uncensored" {
                if let Some(gen_url) =
                    crate::alphacode_provider_metadata::openai_compat_request_url(
                        &api_base,
                        "images/generations",
                    )
                {
                    return Ok(ImageBackend {
                        url: gen_url,
                        api_key,
                        auth_header: Some("x-api-key".to_string()),
                        provider: profile.display_name.to_string(),
                        model: provider.model(),
                        via_chat: false,
                        direct_image: true,
                        async_poll: true,
                    });
                }
            }
            return Ok(ImageBackend {
                url,
                api_key,
                provider: profile.display_name.to_string(),
                model: provider.model(),
                via_chat: true,
                direct_image: false,
                async_poll: false,
            });
        }
    }

    let key = crate::alphacode_provider_env::current_api_key_from_rotation(
        "OPENAI_API_KEY",
        "openai.env",
    )
    .context(
        "Image generation needs an image-capable provider. The active provider has no \
         OpenAI-compatible image route, and no OpenAI key is configured; select an \
         image-capable provider (for example the free tier) or set OPENAI_API_KEY / save it \
         in openai.env. Chat subscription credentials do not grant image API access.",
    )?;
    let model = std::env::var("ALPHACODE_IMAGE_MODEL").unwrap_or_else(|_| "gpt-image-1.5".into());
    Ok(ImageBackend {
        url: "https://api.openai.com/v1/images/generations".into(),
        api_key: Some(key),
        auth_header: None,
        provider: "openai".into(),
        model,
        via_chat: false,
        direct_image: false,
        async_poll: false,
    })
}

/// Poll an async image-generation job until it completes, returning the
/// final `image_url`.
async fn poll_until_complete(backend: &ImageBackend, status_url: &str) -> Result<String> {
    let client = crate::provider::shared_http_client();
    for _ in 0..UNCENSORED_MAX_POLLS {
        let mut request = client.get(status_url);
        if let Some(key) = backend.api_key.as_deref() {
            match backend.auth_header.as_deref() {
                Some(header) => request = request.header(header, key),
                None => request = request.bearer_auth(key),
            }
        }
        let response = request
            .timeout(Duration::from_secs(240))
            .send()
            .await
            .context("Image job status poll failed")?
            .error_for_status()
            .with_context(|| {
                format!(
                    "Image job status endpoint ({}) rejected poll; check that the active model \
                     is image-capable and that any configured quota has not been exhausted",
                    backend.provider
                )
            })?;
        let status: Value = response
            .json()
            .await
            .context("Invalid image job status response")?;
        let status_text = status
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        match status_text {
            "completed" => {
                return status
                    .get("image_url")
                    .and_then(Value::as_str)
                    .context("Completed image job returned no image_url")
                    .map(String::from);
            }
            "failed" | "error" | "rejected" => {
                let message = status
                    .get("error")
                    .and_then(Value::as_str)
                    .or_else(|| status.get("message").and_then(Value::as_str))
                    .unwrap_or("unknown error");
                anyhow::bail!("Image generation job failed: {message}");
            }
            "processing" | "queued" | "pending" => {
                tokio::time::sleep(UNCENSORED_POLL_INTERVAL).await;
            }
            _ => {
                tokio::time::sleep(UNCENSORED_POLL_INTERVAL).await;
            }
        }
    }
    anyhow::bail!("Image generation job did not complete after {} polls", UNCENSORED_MAX_POLLS)
}

/// Download an image from a URL and return its bytes.
async fn download_image(backend: &ImageBackend, image_url: &str) -> Result<Vec<u8>> {
    let mut request = crate::provider::shared_http_client().get(image_url);
    if let Some(key) = backend.api_key.as_deref() {
        match backend.auth_header.as_deref() {
            Some(header) => request = request.header(header, key),
            None => request = request.bearer_auth(key),
        }
    }
    let response = request
        .timeout(Duration::from_secs(240))
        .send()
        .await
        .context("Failed to download generated image")?
        .error_for_status()
        .with_context(|| {
            format!(
                "Image download endpoint ({}) rejected download",
                backend.provider
            )
        })?;
    let mut body = Vec::new();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.context("Reading downloaded image")?;
        anyhow::ensure!(
            body.len().saturating_add(chunk.len()) <= MAX_RESPONSE_BYTES,
            "Downloaded image exceeded 32 MiB"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Save raw PNG bytes to disk and produce a ToolOutput.
async fn save_bytes(
    bytes: &[u8],
    ctx: &ToolContext,
    provider_label: &str,
    model: &str,
) -> Result<ToolOutput> {
    anyhow::ensure!(
        bytes.len() <= MAX_RESPONSE_BYTES,
        "Generated image exceeded 32 MiB"
    );
    anyhow::ensure!(
        ::image::guess_format(bytes)? == ::image::ImageFormat::Png,
        "Image backend did not return PNG data"
    );
    let directory = ctx.resolve_path(Path::new(".alphacode/generated-images"));
    tokio::fs::create_dir_all(&directory)
        .await
        .context("Creating generated image directory")?;
    let directory = tokio::fs::canonicalize(directory).await?;
    let id = format!("generated-{}", uuid::Uuid::new_v4());
    let path = directory.join(format!("{id}.png"));
    tokio::fs::write(&path, bytes)
        .await
        .context("Saving generated image")?;
    let metadata_path = path.with_extension("json");
    let metadata = json!({"schema_version": 1, "provider": provider_label, "native_tool": "image_generation", "model": model, "id": id, "status": "completed", "image_path": path, "output_format": "png", "byte_count": bytes.len()});
    tokio::fs::write(&metadata_path, serde_json::to_vec_pretty(&metadata)?)
        .await
        .context("Saving generated image metadata")?;
    let path_text = path.to_string_lossy();
    let metadata_text = metadata_path.to_string_lossy();
    let encoded = STANDARD.encode(bytes);
    let snapshot = crate::alphacode_base::generated_image::write_generated_image_side_panel_page(
        &ctx.session_id,
        &id,
        &path_text,
        Some(&metadata_text),
        "png",
        None,
    )?;
    Bus::global().publish(BusEvent::SidePanelUpdated(SidePanelUpdated {
        session_id: ctx.session_id.clone(),
        snapshot,
    }));
    Ok(ToolOutput::new(format!(
        "![Generated image]({path_text})\n\nSaved image: {path_text}"
    ))
    .with_title("Generated image")
    .with_metadata(metadata)
    .with_image("image/png", encoded)
    .with_saved_file(&path))
}

/// Extract the generated PNG bytes (and any revised prompt) from a backend
/// response. Handles both wire shapes:
/// * OpenAI `images/generations`: `data[0].b64_json`.
/// * OpenAI-compatible chat `modalities`: the first `data:image/...;base64,`
///   string anywhere in the response (a chat `message.images[]` entry, or an
///   image content part).
fn extract_image(response: &Value) -> Option<(Vec<u8>, Option<String>)> {
    if let Some(item) = response
        .get("data")
        .and_then(Value::as_array)
        .and_then(|data| data.first())
        && let Some(encoded) = item.get("b64_json").and_then(Value::as_str)
        && let Ok(bytes) = STANDARD.decode(encoded)
    {
        let revised = item
            .get("revised_prompt")
            .and_then(Value::as_str)
            .map(str::to_string);
        return Some((bytes, revised));
    }
    find_data_uri_image(response)
        .and_then(|encoded| STANDARD.decode(encoded).ok().map(|b| (b, None)))
}

/// Depth-first search for the first `data:image/...;base64,...` string in a
/// JSON value. This is deliberately shape-agnostic: gateways differ on whether
/// the image rides in `message.images[].image_url.url` or in a content part,
/// and both are just a string that starts with the data-URI scheme.
fn find_data_uri_image(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => text
            .strip_prefix("data:image/")
            .and_then(|rest| rest.split_once(";base64,"))
            .map(|(_, encoded)| encoded.trim()),
        Value::Array(items) => items.iter().find_map(find_data_uri_image),
        Value::Object(map) => map.values().find_map(find_data_uri_image),
        _ => None,
    }
}

/// Save JSON-shaped image responses (OpenAI `data[0].b64_json`, chat
/// modalities). Kept for non-async backends.
async fn save_response(
    response: &Value,
    ctx: &ToolContext,
    provider_label: &str,
    model: &str,
) -> Result<ToolOutput> {
    let (bytes, revised_prompt) =
        extract_image(response).context("Image backend returned no image bytes")?;
    save_bytes_internal(bytes, revised_prompt.as_deref(), ctx, provider_label, model).await
}

async fn save_bytes_internal(
    bytes: Vec<u8>,
    revised_prompt: Option<&str>,
    ctx: &ToolContext,
    provider_label: &str,
    model: &str,
) -> Result<ToolOutput> {
    anyhow::ensure!(
        bytes.len() <= MAX_RESPONSE_BYTES,
        "Generated image exceeded 32 MiB"
    );
    anyhow::ensure!(
        ::image::guess_format(&bytes)? == ::image::ImageFormat::Png,
        "Image backend did not return PNG data"
    );
    let directory = ctx.resolve_path(Path::new(".alphacode/generated-images"));
    tokio::fs::create_dir_all(&directory)
        .await
        .context("Creating generated image directory")?;
    let directory = tokio::fs::canonicalize(directory).await?;
    let id = format!("generated-{}", uuid::Uuid::new_v4());
    let path = directory.join(format!("{id}.png"));
    tokio::fs::write(&path, &bytes)
        .await
        .context("Saving generated image")?;
    let metadata_path = path.with_extension("json");
    let metadata = json!({"schema_version": 1, "provider": provider_label, "native_tool": "image_generation", "model": model, "id": id, "status": "completed", "image_path": path, "output_format": "png", "byte_count": bytes.len(), "revised_prompt": revised_prompt});
    tokio::fs::write(&metadata_path, serde_json::to_vec_pretty(&metadata)?)
        .await
        .context("Saving generated image metadata")?;
    let path_text = path.to_string_lossy();
    let metadata_text = metadata_path.to_string_lossy();
    let encoded = STANDARD.encode(&bytes);
    let snapshot = crate::alphacode_base::generated_image::write_generated_image_side_panel_page(
        &ctx.session_id,
        &id,
        &path_text,
        Some(&metadata_text),
        "png",
        revised_prompt,
    )?;
    Bus::global().publish(BusEvent::SidePanelUpdated(SidePanelUpdated {
        session_id: ctx.session_id.clone(),
        snapshot,
    }));
    Ok(ToolOutput::new(format!(
        "![Generated image]({path_text})\n\nSaved image: {path_text}"
    ))
    .with_title("Generated image")
    .with_metadata(metadata)
    .with_image("image/png", encoded)
    .with_saved_file(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(path: &Path) -> ToolContext {
        ToolContext {
            session_id: format!("image-test-{}", uuid::Uuid::new_v4()),
            message_id: "message".into(),
            tool_call_id: "image".into(),
            working_dir: Some(path.to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        }
    }

    #[tokio::test]
    async fn backend_failures_do_not_create_fake_images() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = context(temp.path());
        for response in [
            json!({"data": []}),
            json!({"data": [{"b64_json": "invalid"}]}),
            json!({"data": [{"b64_json": STANDARD.encode(b"not an image")}]}),
            // A chat response with no image (the model answered with text).
            json!({"choices": [{"message": {"content": "I cannot draw that."}}]}),
        ] {
            assert!(
                save_response(&response, &ctx, "test", "test")
                    .await
                    .is_err()
            );
        }
        assert!(!temp.path().join(".alphacode/generated-images").exists());
    }

    #[test]
    fn generated_bytes_are_saved_and_previewed_in_the_same_session() {
        let _env = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().unwrap();
        let ctx = context(temp.path());
        let mut png = std::io::Cursor::new(Vec::new());
        ::image::RgbaImage::from_pixel(2, 3, ::image::Rgba([20, 40, 60, 255]))
            .write_to(&mut png, ::image::ImageFormat::Png)
            .unwrap();
        let encoded = STANDARD.encode(png.into_inner());
        let response =
            json!({"data": [{"b64_json": encoded, "revised_prompt": "A natural landscape"}]});
        let output = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(save_response(&response, &ctx, "openai", "test-model"))
            .unwrap();
        let metadata = output.metadata.unwrap();
        let path = metadata["image_path"].as_str().unwrap();
        assert_eq!(::image::image_dimensions(path).unwrap(), (2, 3));
        assert_eq!(output.images[0].data, encoded);
        assert!(output.output.contains(path));
        let snapshot = crate::side_panel::snapshot_for_session(&ctx.session_id).unwrap();
        assert!(
            serde_json::to_string(&snapshot)
                .unwrap()
                .contains("natural landscape")
        );
    }

    #[test]
    fn chat_modality_response_is_parsed() {
        let _env = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().unwrap();
        let ctx = context(temp.path());
        let mut png = std::io::Cursor::new(Vec::new());
        ::image::RgbaImage::from_pixel(4, 4, ::image::Rgba([1, 2, 3, 255]))
            .write_to(&mut png, ::image::ImageFormat::Png)
            .unwrap();
        let data_uri = format!(
            "data:image/png;base64,{}",
            STANDARD.encode(png.into_inner())
        );
        // The OpenRouter/gateway shape: the image rides in `message.images`.
        let response = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "",
                    "images": [{"type": "image_url", "image_url": {"url": data_uri}}]
                }
            }]
        });
        let output = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(save_response(&response, &ctx, "AlphaCloud", "free-alias"))
            .unwrap();
        let metadata = output.metadata.unwrap();
        assert_eq!(metadata["provider"].as_str(), Some("AlphaCloud"));
        let path = metadata["image_path"].as_str().unwrap();
        assert_eq!(::image::image_dimensions(path).unwrap(), (4, 4));
    }

    #[test]
    fn shared_image_tool_advertises_creation_and_required_prompt() {
        let tool = ImageGenerationTool::new();
        assert_eq!(tool.name(), "image_generation");
        assert_eq!(tool.parameters_schema()["required"], json!(["prompt"]));
        assert!(
            tool.description()
                .contains("independently of the chat model")
        );
    }
}

