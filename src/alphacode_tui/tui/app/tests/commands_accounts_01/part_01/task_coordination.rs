//! Task coordination regression scenarios.
use super::*;

#[test]
fn test_goals_command_opens_overview_in_side_panel() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).expect("project dir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    crate::goal::create_goal(
        crate::goal::GoalCreateInput {
            title: "Ship mobile MVP".to_string(),
            scope: crate::goal::GoalScope::Project,
            ..crate::goal::GoalCreateInput::default()
        },
        Some(&project),
    )
    .expect("create goal");

    let mut app = create_test_app();
    app.session.working_dir = Some(project.display().to_string());
    app.input = "/goals".to_string();
    app.submit_input();

    assert_eq!(app.side_panel.focused_page_id.as_deref(), Some("goals"));
    let msg = app
        .display_messages()
        .last()
        .expect("missing goals message");
    assert!(msg.content.contains("Opened initiatives overview"));

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_mission_and_goal_commands_are_disabled() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.input = "/mission make browser control reliable".to_string();
    app.submit_input();
    assert!(!app.is_processing, "/mission must not start a turn");
    assert!(
        !app.pending_queued_dispatch,
        "/mission must not queue dispatch"
    );
    assert!(
        app.queued_messages.is_empty(),
        "/mission must not queue prompts"
    );
    assert!(
        crate::mission::load(&app.session.id)
            .expect("load mission")
            .is_none(),
        "/mission must not create a mission"
    );

    app.input = "/goal status".to_string();
    app.submit_input();
    assert!(!app.is_processing, "/goal must not start a turn");
    assert!(
        !app.pending_queued_dispatch,
        "/goal must not queue dispatch"
    );
    assert!(
        app.queued_messages.is_empty(),
        "/goal must not queue prompts"
    );

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_goal_unknown_subcommand_is_disabled() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.input = "/goal totally-unknown-subcommand".to_string();
    app.submit_input();
    assert!(!app.is_processing, "/goal unknown subcommand must not start a turn");
    assert!(!app.pending_queued_dispatch);
    assert!(app.queued_messages.is_empty());

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_goals_legacy_alias_is_not_captured_by_goal_mission_alias() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).expect("project dir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.session.working_dir = Some(project.display().to_string());
    app.input = "/goals".to_string();
    app.submit_input();

    assert_eq!(app.side_panel.focused_page_id.as_deref(), Some("goals"));
    let mission = crate::mission::load(&app.session.id).expect("load mission");
    assert!(
        mission.is_none(),
        "/goals should not create a mission named `s`"
    );

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_goals_show_command_focuses_goal_page() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).expect("project dir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let goal = crate::goal::create_goal(
        crate::goal::GoalCreateInput {
            title: "Ship mobile MVP".to_string(),
            scope: crate::goal::GoalScope::Project,
            ..crate::goal::GoalCreateInput::default()
        },
        Some(&project),
    )
    .expect("create goal");

    let mut app = create_test_app();
    app.session.working_dir = Some(project.display().to_string());
    app.input = format!("/goals show {}", goal.id);
    app.submit_input();

    assert_eq!(
        app.side_panel.focused_page_id.as_deref(),
        Some(format!("goal.{}", goal.id).as_str())
    );

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}
