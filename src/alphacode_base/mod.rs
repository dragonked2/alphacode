//! `alphacode-base`: foundational layer of the alphacode application core.
//!
//! This crate holds the downward-closed set of modules that the upper
//! server/tool/agent layer (`alphacode-app-core`) depends on: provider, auth,
//! config, session, message, memory, telemetry, and their supporting leaves.
//! Splitting it out lets the two halves compile as separate rustc units so the
//! largest compilation unit (and its peak memory) is roughly halved.
//!
//! `alphacode-app-core` re-exports this crate via `pub use crate::alphacode_base::*`, so every
//! existing `crate::<module>` path in the upper layers keeps resolving.

#![allow(
    unknown_lints,
    clippy::collapsible_match,
    clippy::manual_checked_ops,
    clippy::unnecessary_sort_by,
    clippy::useless_conversion
)]

pub mod auth;
pub mod background;
pub mod browser;
pub mod bundled_skills;
pub mod bus;
pub mod cache_invalidation;
pub mod cache_tracker;
pub mod claude_live;
pub mod client_input;
pub mod compaction;
pub mod config;
pub mod console;
pub mod copilot_usage;
pub mod dictation;
pub mod embedding_backend;
#[cfg(not(feature = "embeddings"))]
pub mod embedding_stub;
pub mod env;
pub mod extensibility;
pub mod gateway;
pub mod generated_image;
pub mod github;
pub mod gmail;
pub mod goal;
pub mod hooks;
pub mod id;
pub mod import;
pub mod live_tests;
pub mod logging;
pub mod login_qr;
pub mod mcp;
pub mod memory;
pub mod memory_agent;
pub mod memory_graph;
pub mod memory_judge_metrics;
pub mod memory_log;
pub mod memory_rerank;
pub mod memory_types;
pub mod message;
pub mod model_pricing;
pub mod output_language;
pub mod output_style;
pub mod plan;
pub mod platform;
pub mod power_inhibit;
pub mod process_memory;
pub mod process_title;
pub mod prompt;
pub mod protocol;
pub mod provider;
pub mod provider_activity;
pub mod provider_catalog;
pub mod registry;
pub mod runtime_memory_log;
pub mod safety;
pub mod secret_input;
pub mod session;
pub mod session_list_cache;
pub mod session_metrics;
pub mod side_panel;
pub mod sidecar;
pub mod skill;
pub mod skill_packs;
pub mod soft_interrupt_store;
pub mod sponsors;
pub mod stdin_detect;
pub mod storage;
pub mod subscription_api;
pub mod subscription_catalog;
pub mod telegram;
pub mod telemetry {
    pub use crate::alphacode_telemetry_core::*;
}
pub mod terminal_launch;
pub mod todo;
pub mod transport;
pub mod usage;
pub mod usage_ledger;
pub mod util;

// Embedding facade: the heavy ONNX/tokenizer backend (`embedding.rs` +
// `crate::alphacode_embedding`) is compiled only with `--features embeddings`
// (default builds use the no-op stub, keeping cold builds free of the tract /
// tokenizers dependency stack). Both expose the same public API.
#[cfg(feature = "embeddings")]
pub mod embedding;
#[cfg(not(feature = "embeddings"))]
pub use embedding_stub as embedding;
