//! Image generation independent of the model handling the conversation.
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
        "Generate a new photo, illustration, or other image from a prompt. Saves a PNG and opens its preview in the GUI. Available independently of the chat model; requires an OpenAI image API key (OPENAI_API_KEY or saved openai.env). Call this for image creation requests instead of offering image search or drawing code."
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
        let key = crate::provider_catalog::load_api_key_from_env_or_config("OPENAI_API_KEY", "openai.env")
            .context("Image generation needs an image API key. Configure OPENAI_API_KEY or save it in openai.env; chat subscription credentials do not grant image API access.")?;
        let model =
            std::env::var("ALPHACODE_IMAGE_MODEL").unwrap_or_else(|_| "gpt-image-1.5".into());
        let response = crate::provider::shared_http_client()
            .post("https://api.openai.com/v1/images/generations")
            .bearer_auth(key)
            .timeout(Duration::from_secs(240))
            .json(&json!({"model": model, "prompt": input.prompt, "size": input.size, "n": 1, "output_format": "png"}))
            .send().await.context("Image generation request failed")?
            .error_for_status().context("Image backend rejected generation; check image API access and quota")?;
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
        save_response(&response, &ctx, &model).await
    }
}

async fn save_response(response: &Value, ctx: &ToolContext, model: &str) -> Result<ToolOutput> {
    let item = response
        .get("data")
        .and_then(Value::as_array)
        .and_then(|data| data.first())
        .context("Image backend returned no image")?;
    let encoded = item
        .get("b64_json")
        .and_then(Value::as_str)
        .context("Image backend returned no image bytes")?;
    let bytes = STANDARD
        .decode(encoded)
        .context("Image backend returned invalid base64")?;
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
    let metadata = json!({"schema_version": 1, "provider": "openai", "native_tool": "image_generation", "model": model, "id": id, "status": "completed", "image_path": path, "output_format": "png", "byte_count": bytes.len(), "revised_prompt": item.get("revised_prompt")});
    tokio::fs::write(&metadata_path, serde_json::to_vec_pretty(&metadata)?)
        .await
        .context("Saving generated image metadata")?;
    let path_text = path.to_string_lossy();
    let metadata_text = metadata_path.to_string_lossy();
    let snapshot = crate::alphacode_base::generated_image::write_generated_image_side_panel_page(
        &ctx.session_id,
        &id,
        &path_text,
        Some(&metadata_text),
        "png",
        item.get("revised_prompt").and_then(Value::as_str),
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
    .with_image("image/png", encoded))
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
        ] {
            assert!(save_response(&response, &ctx, "test").await.is_err());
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
            .block_on(save_response(&response, &ctx, "test-model"))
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
