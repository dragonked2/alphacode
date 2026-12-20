//! Minimal MCP stdio server exposing AlphaCode's guarded desktop tool to CLI
//! providers that manage their own tool loop.

use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::task::JoinSet;

pub(crate) async fn run_stdio() -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    let stdout = Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));
    let active_calls = Arc::new(Mutex::new(HashMap::<
        String,
        crate::alphacode_agent_runtime::InterruptSignal,
    >::new()));
    let mut calls = JoinSet::new();

    loop {
        let line = tokio::select! {
            line = lines.next_line() => line?,
            completed = calls.join_next(), if !calls.is_empty() => {
                let _ = completed;
                continue;
            }
        };
        let Some(line) = line else { break };
        let request =
            match serde_json::from_str::<Value>(&line) {
                Ok(request) => request,
                Err(error) => {
                    write_response(&stdout, json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Invalid JSON: {error}") },
                })).await?;
                    continue;
                }
            };
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "notifications/cancelled" {
            if let Some(request_id) = request.pointer("/params/requestId") {
                let key = serde_json::to_string(request_id)?;
                if let Some(signal) = active_calls
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&key)
                {
                    signal.fire();
                }
            }
            continue;
        }
        if method == "tools/call" && request.get("id").is_some() {
            let request_id = request.get("id").cloned().unwrap_or(Value::Null);
            let key = serde_json::to_string(&request_id)?;
            let signal = crate::alphacode_agent_runtime::InterruptSignal::new();
            let duplicate = {
                let mut active_calls = active_calls
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if active_calls.contains_key(&key) {
                    true
                } else {
                    active_calls.insert(key.clone(), signal.clone());
                    false
                }
            };
            if duplicate {
                write_response(&stdout, json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": { "code": -32600, "message": "A request with this ID is already in flight." },
                })).await?;
                continue;
            }
            let active_calls = Arc::clone(&active_calls);
            let stdout = Arc::clone(&stdout);
            calls.spawn(async move {
                let response = call_tool(request, signal).await;
                active_calls
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&key);
                let _ = write_response(&stdout, response).await;
            });
            continue;
        }
        let response = handle_request(request).await;
        if let Some(response) = response {
            write_response(&stdout, response).await?;
        }
    }
    for signal in active_calls
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
    {
        signal.fire();
    }
    while calls.join_next().await.is_some() {}
    Ok(())
}

async fn write_response(
    stdout: &Arc<tokio::sync::Mutex<tokio::io::Stdout>>,
    response: Value,
) -> Result<()> {
    let mut stdout = stdout.lock().await;
    stdout
        .write_all(serde_json::to_string(&response)?.as_bytes())
        .await?;
    stdout.write_all(b"\n").await?;
    stdout.flush().await?;
    Ok(())
}

async fn handle_request(request: Value) -> Option<Value> {
    // JSON-RPC notifications (including MCP lifecycle and future extension
    // notifications) must not receive a response, even when the method is
    // unknown to this minimal server.
    let id = request.get("id").cloned()?;
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let reply = |result: Value| json!({ "jsonrpc": "2.0", "id": id.clone(), "result": result });
    let error = |code: i32, message: String| json!({ "jsonrpc": "2.0", "id": id.clone(), "error": { "code": code, "message": message } });

    match method {
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(reply(json!({}))),
        "initialize" => {
            let protocol_version = request
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            Some(reply(json!({
                "protocolVersion": protocol_version,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "alphacode-desktop",
                    "version": crate::alphacode_build_meta::version(),
                },
            })))
        }
        "tools/list" => {
            use crate::alphacode_app_core::tool::Tool;
            let desktop = crate::alphacode_app_core::tool::desktop::DesktopTool::new();
            Some(reply(json!({ "tools": [{
                "name": desktop.name(),
                "description": desktop.description(),
                "inputSchema": desktop.parameters_schema(),
            }] })))
        }
        _ => Some(error(-32601, format!("Unknown MCP method '{method}'"))),
    }
}

async fn call_tool(
    request: Value,
    cancellation_signal: crate::alphacode_agent_runtime::InterruptSignal,
) -> Value {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let name = request
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    if name != "desktop" {
        return json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32602, "message": format!("Unknown AlphaCode desktop tool '{name}'") },
        });
    }
    let input = request
        .pointer("/params/arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let call_id = format!("claude-mcp-{}", uuid::Uuid::new_v4());
    let context = crate::alphacode_tool_core::ToolContext {
        session_id: "claude-cli-mcp".to_string(),
        message_id: call_id.clone(),
        tool_call_id: call_id,
        working_dir: std::env::current_dir().ok(),
        stdin_request_tx: None,
        graceful_shutdown_signal: Some(cancellation_signal),
        execution_mode: crate::alphacode_tool_core::ToolExecutionMode::AgentTurn,
    };
    use crate::alphacode_app_core::tool::Tool;
    let desktop = crate::alphacode_app_core::tool::desktop::DesktopTool::new();
    match desktop.execute(input, context).await {
        Ok(output) => {
            let mut content = vec![json!({ "type": "text", "text": output.output })];
            content.extend(output.images.into_iter().map(|image| {
                json!({
                    "type": "image",
                    "data": image.data,
                    "mimeType": image.media_type,
                })
            }));
            json!({ "jsonrpc": "2.0", "id": id, "result": { "content": content } })
        }
        Err(error) => json!({
            "jsonrpc": "2.0", "id": id,
            "result": {
                "content": [{ "type": "text", "text": format!("{error:#}") }],
                "isError": true,
            },
        }),
    }
}
