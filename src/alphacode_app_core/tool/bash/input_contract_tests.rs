use super::*;
use serde_json::json;

#[test]
fn bash_notify_null_uses_the_same_default_as_omission() {
    for value in [
        json!({"command": "echo ok"}),
        json!({"command": "echo ok", "notify": null}),
    ] {
        let input: BashInput = serde_json::from_value(value).unwrap();
        assert!(input.notify);
    }
}

#[test]
fn shell_descriptions_carry_the_standalone_commit_hint() {
    // `git_attribution::with_alphacode_co_author` only rewrites a lone
    // `git commit` line; compound commands are deliberately left alone so
    // the rewrite can never corrupt a quoted message. The tool
    // descriptions must steer the model to the form the rewrite covers.
    // Each shell description only exists on its target platform, so the
    // loop is assembled per-cfg rather than listing all three constants.
    let descriptions: &[&str] = &[
        #[cfg(not(windows))]
        BASH_TOOL_DESCRIPTION,
        #[cfg(windows)]
        WINDOWS_SHELL_TOOL_DESCRIPTION,
        #[cfg(windows)]
        WINDOWS_CMD_SHELL_TOOL_DESCRIPTION,
    ];
    for description in descriptions {
        assert!(
            description.contains("Run `git commit` as its own command"),
            "shell tool description lost the standalone-commit hint"
        );
    }
    // The hint and the rewrite stay in agreement: the hinted form is
    // attributed, the discouraged compound form is not.
    assert!(super::super::git_attribution::with_alphacode_co_author("git commit -m x").is_some());
    assert!(
        super::super::git_attribution::with_alphacode_co_author("git commit -m x && git push")
            .is_none()
    );
}

#[test]
fn bash_optional_nulls_match_the_advertised_tool_interface() {
    let input: BashInput = serde_json::from_value(json!({
        "command": "echo ok",
        "intent": null,
        "timeout": null,
        "run_in_background": null,
        "auto_background": null,
        "notify": null,
        "wake": null,
        "justification": null
    }))
    .unwrap();
    assert!(input.notify);
    assert_eq!(input.run_in_background, None);
    assert_eq!(input.auto_background, None);
    assert_eq!(input.wake, None);
    assert_eq!(input.timeout, None);
}

#[test]
fn bash_notify_preserves_explicit_boolean_values() {
    for notify in [false, true] {
        let input: BashInput = serde_json::from_value(json!({
            "command": "echo ok", "notify": notify
        }))
        .unwrap();
        assert_eq!(input.notify, notify);
    }
}

#[test]
fn bash_notify_rejects_invalid_types_instead_of_guessing() {
    for notify in [json!("false"), json!(0), json!([]), json!({})] {
        assert!(
            serde_json::from_value::<BashInput>(json!({
                "command": "echo ok", "notify": notify
            }))
            .is_err()
        );
    }
}
