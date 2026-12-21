use super::*;

fn browser_input(value: Value) -> BrowserInput {
    serde_json::from_value(value).expect("valid BrowserInput")
}

#[path = "tests/tab_lifecycle.rs"]
mod tab_lifecycle;

#[path = "tests/interaction_contract.rs"]
mod interaction_contract;

#[path = "tests/script_execution.rs"]
mod script_execution;

#[path = "tests/readiness_and_cookies.rs"]
mod readiness_and_cookies;

#[path = "tests/media_transfer.rs"]
mod media_transfer;

#[path = "tests/readable_content.rs"]
mod readable_content;

#[path = "tests/extraction_recovery.rs"]
mod extraction_recovery;
