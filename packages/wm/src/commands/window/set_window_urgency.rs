use std::time::{Duration, Instant};

use tracing::info;
use wm_common::WmEvent;

use crate::{
  models::WindowContainer,
  traits::{CommonGetters, WindowGetters},
  wm_state::WmState,
};

/// How long to wait before an already-urgent window can broadcast another
/// attention request.
const ALERT_DEBOUNCE: Duration = Duration::from_secs(3);

/// Marks a window as urgent (or clears it), broadcasting the change.
pub fn set_window_urgency(
  window: &WindowContainer,
  is_urgent: bool,
  state: &mut WmState,
) -> anyhow::Result<()> {
  let alert_at = window.urgency_alert_at();

  if is_urgent {
    // A focused window isn't waiting for attention.
    if window.has_focus(None) {
      return Ok(());
    }

    // Leave existing timestamp in place so a continuously flashing window
    // broadcasts once per debounce interval.
    if alert_at.is_some_and(|at| at.elapsed() < ALERT_DEBOUNCE) {
      return Ok(());
    }

    window.set_urgency_alert_at(Some(Instant::now()));
    info!("Window requested attention: {window}");
  } else {
    if alert_at.is_none() {
      return Ok(());
    }

    window.set_urgency_alert_at(None);
    info!("Window urgency cleared: {window}");
  }

  state.emit_event(WmEvent::WindowUrgencyChanged {
    updated_window: window.to_dto()?,
    workspace_name: window
      .workspace()
      .map(|workspace| workspace.config().name),
  });

  Ok(())
}

#[cfg(test)]
mod tests {
  use tokio::sync::mpsc;
  use wm_common::{TilingDirection, WmEvent};
  use wm_platform::Dispatcher;

  use super::set_window_urgency;
  use crate::{
    commands::container::set_focused_descendant,
    models::{Monitor, TilingWindow, WindowContainer, Workspace},
    traits::{CommonGetters, WindowGetters},
    wm_state::WmState,
  };

  fn setup() -> (
    WmState,
    mpsc::UnboundedReceiver<WmEvent>,
    WindowContainer,
    WindowContainer,
  ) {
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (exit_tx, _exit_rx) = mpsc::unbounded_channel();
    let mut state = WmState::new(Dispatcher::mock(), event_tx, exit_tx);
    state.mark_initialized_for_test();

    let focused = TilingWindow::mock().call();
    let other = TilingWindow::mock().call();
    let ws = Workspace::mock()
      .tiling_direction(TilingDirection::Horizontal)
      .tiling_containers(vec![
        focused.clone().into(),
        other.clone().into(),
      ])
      .call();
    let monitor = Monitor::mock().workspaces(vec![ws]).call();
    state
      .root_container
      .borrow_children_mut()
      .push_back(monitor.clone().into());
    *monitor.borrow_parent_mut() =
      Some(state.root_container.clone().into());
    state
      .root_container
      .borrow_child_focus_order_mut()
      .push_back(monitor.id());
    set_focused_descendant(&focused.clone().into(), None);

    (state, event_rx, focused.into(), other.into())
  }

  #[test]
  fn skips_focused_window_and_debounces_repeat_alerts() {
    let (mut state, mut event_rx, focused, other) = setup();

    set_window_urgency(&focused, true, &mut state).expect("focused");
    assert!(!focused.is_urgent());
    assert!(event_rx.try_recv().is_err());

    set_window_urgency(&other, true, &mut state).expect("first alert");
    assert!(other.is_urgent());
    assert!(matches!(
      event_rx.try_recv(),
      Ok(WmEvent::WindowUrgencyChanged { .. })
    ));

    // Immediate repeat alert is debounced.
    set_window_urgency(&other, true, &mut state).expect("repeat alert");
    assert!(event_rx.try_recv().is_err());

    // Clearing broadcasts once; second clear is a no-op.
    set_window_urgency(&other, false, &mut state).expect("clear");
    assert!(!other.is_urgent());
    assert!(matches!(
      event_rx.try_recv(),
      Ok(WmEvent::WindowUrgencyChanged { .. })
    ));
    set_window_urgency(&other, false, &mut state).expect("clear again");
    assert!(event_rx.try_recv().is_err());
  }

  #[test]
  fn focusing_workspace_clears_urgency_on_all_windows() {
    use crate::{
      commands::workspace::focus_workspace, models::WorkspaceTarget,
      user_config::UserConfig,
    };

    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let (exit_tx, _exit_rx) = mpsc::unbounded_channel();
    let mut state = WmState::new(Dispatcher::mock(), event_tx, exit_tx);
    state.mark_initialized_for_test();

    let win1_a = TilingWindow::mock().call();
    let ws1 = Workspace::mock()
      .name("1".to_string())
      .tiling_direction(TilingDirection::Horizontal)
      .tiling_containers(vec![win1_a.clone().into()])
      .call();

    let win2_last = TilingWindow::mock().call();
    let win2_other = TilingWindow::mock().call();
    let ws2 = Workspace::mock()
      .name("2".to_string())
      .tiling_direction(TilingDirection::Horizontal)
      .tiling_containers(vec![
        win2_last.clone().into(),
        win2_other.clone().into(),
      ])
      .call();
    ws2
      .borrow_child_focus_order_mut()
      .push_front(win2_last.id());

    let monitor = Monitor::mock()
      .workspaces(vec![ws1.clone(), ws2.clone()])
      .call();
    state
      .root_container
      .borrow_children_mut()
      .push_back(monitor.clone().into());
    *monitor.borrow_parent_mut() =
      Some(state.root_container.clone().into());
    state
      .root_container
      .borrow_child_focus_order_mut()
      .push_back(monitor.id());
    set_focused_descendant(&win1_a.into(), None);

    let win2_other_c: WindowContainer = win2_other.into();
    let win2_last_c: WindowContainer = win2_last.into();
    set_window_urgency(&win2_other_c, true, &mut state).expect("urgent");
    assert!(win2_other_c.is_urgent());

    let config =
      UserConfig::from_parsed_for_test(wm_common::ParsedConfig::default());
    focus_workspace(
      WorkspaceTarget::Name("2".to_string()),
      &mut state,
      &config,
    )
    .expect("focus ws2");
    assert!(!win2_other_c.is_urgent());
    assert!(!win2_last_c.is_urgent());
  }
}
