//! Telemetry commands.
use super::*;

pub(super) fn run_telemetry_command(subcmd: &super::super::args::TelemetryCommand) -> Result<()> {
    match subcmd {
        super::super::args::TelemetryCommand::Status { json } => run_telemetry_status(*json),
        super::super::args::TelemetryCommand::Enable => run_telemetry_set(true),
        super::super::args::TelemetryCommand::Disable => run_telemetry_set(false),
    }
}

pub(super) fn run_telemetry_status(json: bool) -> Result<()> {
    use crate::alphacode_telemetry_core::{
        content_sharing_enabled, is_enabled as telemetry_is_enabled, opt_out_forced_by_env,
    };
    if json {
        let payload = serde_json::json!({
            "usage_telemetry_enabled": telemetry_is_enabled(),
            "content_sharing_enabled": content_sharing_enabled(),
            "opt_out_forced_by_env": opt_out_forced_by_env(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    } else {
        println!("Telemetry status");
        println!(
            "  usage telemetry    : {}",
            if telemetry_is_enabled() {
                "enabled"
            } else {
                "disabled"
            }
        );
        println!(
            "  content sharing    : {}",
            if content_sharing_enabled() {
                "enabled"
            } else {
                "disabled"
            }
        );
        if opt_out_forced_by_env() {
            // Review-28: name the variables `opt_out_forced_by_env`
            // actually checks; the old label cited a variable nothing reads.
            println!("  forced off via env : ALPHACODE_NO_TELEMETRY / DO_NOT_TRACK");
        }
    }
    Ok(())
}

pub(super) fn run_telemetry_set(enabled: bool) -> Result<()> {
    let _ = crate::alphacode_telemetry_core::set_usage_telemetry_enabled(enabled);
    if enabled {
        println!("Usage telemetry enabled.");
    } else {
        println!("Usage telemetry disabled.");
    }
    Ok(())
}
