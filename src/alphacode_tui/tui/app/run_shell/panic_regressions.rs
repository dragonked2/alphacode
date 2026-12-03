use super::*;

#[tokio::test]
async fn absent_optional_inputs_leave_redraw_live() {
    let (_sender, mut bus) = broadcast::channel(1);
    let mut redraw = tokio::time::interval(Duration::from_millis(1));
    let event = tokio::time::timeout(
        Duration::from_secs(1),
        next_background_event(None, &mut redraw, None, &mut bus, None),
    )
    .await
    .expect("redraw must remain live without optional clients");
    assert!(matches!(event, ShellEvent::Redraw));
}
