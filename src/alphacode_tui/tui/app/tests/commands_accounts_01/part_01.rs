

fn submit_git_command_and_wait_for_response(app: &mut App) {
    let expected_session_id = if app.is_remote {
        app.remote_session_id
            .clone()
            .unwrap_or_else(|| app.session.id.clone())
    } else {
        app.session.id.clone()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut bus_rx = crate::bus::Bus::global().subscribe();
    while bus_rx.try_recv().is_ok() {}

    app.input = "/git".to_string();
    app.submit_input();

    rt.block_on(async {
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(2), bus_rx.recv())
                .await
                .expect("timed out waiting for git status bus event")
                .expect("bus should stay open");
            let saw_completion_for_app = matches!(
                &event,
                crate::bus::BusEvent::GitStatusCompleted(completed)
                    if completed.session_id == expected_session_id
            );
            local::handle_bus_event(app, Ok(event));
            if saw_completion_for_app {
                break;
            }
        }
    });
}

#[path = "part_01/session_lifecycle.rs"]
mod commands_accounts_01_part_01_session_lifecycle;

#[path = "part_01/input_and_commands.rs"]
mod commands_accounts_01_part_01_input_and_commands;

#[path = "part_01/model_selection.rs"]
mod commands_accounts_01_part_01_model_selection;

#[path = "part_01/task_coordination.rs"]
mod commands_accounts_01_part_01_task_coordination;
