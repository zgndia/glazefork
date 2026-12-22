use anyhow::Context;

use super::{
  activate_workspace, focus_workspace, move_workspace_to_monitor,
};
use crate::{
  commands::window::move_window_to_workspace,
  models::{Monitor, WindowContainer, Workspace, WorkspaceTarget},
  traits::CommonGetters,
  user_config::UserConfig,
  wm_state::WmState,
};

/// Summons the special workspace to the focused monitor and focuses it,
/// or goes back to the previous workspace when it is already focused.
pub fn focus_special_workspace(
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let focused_workspace = state
    .focused_container()
    .and_then(|focused| focused.workspace())
    .context("No workspace is currently focused.")?;

  let target_name = toggle_target(&focused_workspace, state, config)?;

  if !focused_workspace.is_special() {
    let monitor = focused_workspace.monitor().context("No monitor.")?;
    summon_special_workspace(&monitor, state, config)?;
  }

  focus_workspace(WorkspaceTarget::Name(target_name), state, config)
}

/// Moves `window` to the special workspace, or back out of it to the
/// previous workspace. Focus stays where it is.
pub fn move_window_to_special_workspace(
  window: WindowContainer,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let workspace = window.workspace().context("No workspace.")?;
  let target_name = toggle_target(&workspace, state, config)?;

  move_window_to_workspace(
    window,
    WorkspaceTarget::Name(target_name),
    state,
    config,
  )
}

/// Name of the workspace a toggle from `workspace` goes to: out of the
/// special workspace to the workspace before it, else into it.
fn toggle_target(
  workspace: &Workspace,
  state: &WmState,
  config: &UserConfig,
) -> anyhow::Result<String> {
  if !workspace.is_special() {
    return Ok(config.value.special_workspace.name.clone());
  }

  let monitor = workspace.monitor().context("No monitor.")?;
  state
    .workspace_before_special(&monitor)
    .context("No workspace to go back to from the special workspace.")
}

/// Activates the special workspace on `monitor`, or moves it there from
/// another monitor.
pub fn summon_special_workspace(
  monitor: &Monitor,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let name = &config.value.special_workspace.name;

  match state.workspace_by_name(name) {
    None => {
      activate_workspace(Some(name), Some(monitor.clone()), state, config)
    }
    Some(workspace)
      if workspace
        .monitor()
        .is_some_and(|other| other.id() != monitor.id()) =>
    {
      move_workspace_to_monitor(&workspace, monitor, state, config)
    }
    Some(_) => Ok(()),
  }
}

#[cfg(test)]
mod tests {
  use tokio::sync::mpsc;
  use wm_common::{ParsedConfig, WorkspaceConfig};
  use wm_platform::Dispatcher;

  use super::{focus_special_workspace, move_window_to_special_workspace};
  use crate::{
    commands::{
      container::set_focused_descendant, window::move_window_to_workspace,
    },
    models::{
      Container, Monitor, TilingWindow, Workspace, WorkspaceTarget,
    },
    traits::CommonGetters,
    user_config::UserConfig,
    wm_state::WmState,
  };

  fn config() -> UserConfig {
    UserConfig::from_parsed_for_test(ParsedConfig {
      workspaces: vec![
        WorkspaceConfig {
          name: "1".to_string(),
          display_name: None,
          bind_to_monitor: None,
          keep_alive: false,
          tiling_layout: None,
        },
        WorkspaceConfig {
          name: "2".to_string(),
          display_name: None,
          bind_to_monitor: None,
          keep_alive: false,
          tiling_layout: None,
        },
      ],
      ..ParsedConfig::default()
    })
  }

  fn setup(window: Option<&TilingWindow>) -> (WmState, Monitor) {
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let (exit_tx, _exit_rx) = mpsc::unbounded_channel();
    let state = WmState::new(Dispatcher::mock(), event_tx, exit_tx);

    let first = Workspace::mock()
      .name("1".to_string())
      .tiling_containers(
        window.map(|w| w.clone().into()).into_iter().collect(),
      )
      .call();
    let monitor = Monitor::mock().workspaces(vec![first.clone()]).call();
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

    let focus_target: Container =
      window.map_or_else(|| first.into(), |w| w.clone().into());
    set_focused_descendant(&focus_target, None);

    (state, monitor)
  }

  fn focused_workspace(state: &WmState) -> Workspace {
    state
      .focused_container()
      .and_then(|focused| focused.workspace())
      .expect("focused workspace")
  }

  #[test]
  fn focus_toggles_special_workspace_and_preserves_recent() {
    let config = config();
    let (mut state, monitor) = setup(None);

    focus_special_workspace(&mut state, &config).unwrap();
    let special = focused_workspace(&state);
    assert!(special.is_special());
    assert_eq!(special.config().name, "special");
    assert_eq!(special.monitor().map(|m| m.id()), Some(monitor.id()));
    assert_eq!(state.recent_workspace_name.as_deref(), Some("1"));

    focus_special_workspace(&mut state, &config).unwrap();
    assert_eq!(focused_workspace(&state).config().name, "1");
    assert_eq!(state.recent_workspace_name.as_deref(), Some("1"));
  }

  #[test]
  fn move_sends_window_to_special_and_back_and_rule_is_idempotent() {
    let config = config();
    let window = TilingWindow::mock().call();
    let (mut state, _) = setup(Some(&window));

    move_window_to_special_workspace(
      window.clone().into(),
      &mut state,
      &config,
    )
    .unwrap();
    assert!(window.workspace().is_some_and(|w| w.is_special()));
    assert_eq!(focused_workspace(&state).config().name, "1");

    // Direct move by name is idempotent.
    move_window_to_workspace(
      window.clone().into(),
      WorkspaceTarget::Name("special".to_string()),
      &mut state,
      &config,
    )
    .unwrap();
    assert!(window.workspace().is_some_and(|w| w.is_special()));

    move_window_to_special_workspace(
      window.clone().into(),
      &mut state,
      &config,
    )
    .unwrap();
    assert_eq!(
      window.workspace().map(|w| w.config().name).as_deref(),
      Some("1")
    );
  }
}
