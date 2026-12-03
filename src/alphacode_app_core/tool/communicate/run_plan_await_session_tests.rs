use super::run_plan_await_sessions;

#[test]
fn awaits_existing_and_new_workers_without_duplicates() {
    let workers = run_plan_await_sessions(
        vec!["existing".into(), "shared".into()],
        vec!["new".into(), "shared".into()],
    );
    assert_eq!(workers, ["existing", "shared", "new"]);
}
