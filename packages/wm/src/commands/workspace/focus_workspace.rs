use anyhow::Context;
use tracing::info;
use wm_common::{DisplayState, WindowState};

use super::activate_workspace;
use crate::{
  animations::WorkspaceSlide,
  commands::{
    container::set_focused_descendant,
    general::{workspace_has_active_fullscreen, workspace_has_fullscreen},
    workspace::deactivate_workspace,
  },
  models::WorkspaceTarget,
  traits::{CommonGetters, WindowGetters},
  user_config::UserConfig,
  wm_state::WmState,
};

/// Focuses a workspace by a given target.
///
/// This target can be a workspace name, the most recently focused
/// workspace, the next workspace, the previous workspace, or the workspace
/// in a given direction from the currently focused workspace.
///
/// The workspace will be activated if it isn't already active.
pub fn focus_workspace(
  target: WorkspaceTarget,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let focused_workspace = state
    .focused_container()
    .and_then(|focused| focused.workspace())
    .context("No workspace is currently focused.")?;

  let (target_workspace_name, target_workspace) =
    state.workspace_by_target(&focused_workspace, target, config)?;

  // Retrieve or activate the target workspace by its name.
  let target_workspace = match target_workspace {
    Some(_) => anyhow::Ok(target_workspace),
    _ => match target_workspace_name {
      Some(name) => {
        activate_workspace(Some(&name), None, state, config)?;

        Ok(state.workspace_by_name(&name))
      }
      _ => Ok(None),
    },
  }?;

  if let Some(target_workspace) = target_workspace {
    info!("Focusing workspace: {target_workspace}");

    // Get the currently displayed workspace on the same monitor that the
    // workspace to focus is on.
    let displayed_workspace = target_workspace
      .monitor()
      .and_then(|monitor| monitor.displayed_workspace())
      .context("No workspace is currently displayed.")?;

    // Set focus to whichever window last had focus in workspace. If the
    // workspace has no windows, then set focus to the workspace itself.
    let container_to_focus = target_workspace
      .descendant_focus_order()
      .next()
      .unwrap_or_else(|| target_workspace.clone().into());

    set_focused_descendant(&container_to_focus, None);
    state.pending_sync.queue_focus_change();

    for window in target_workspace
      .descendants()
      .filter_map(|container| container.as_window_container().ok())
      .filter(|window| window.is_urgent())
    {
      crate::commands::window::set_window_urgency(&window, false, state)?;
    }

    // Animate the outgoing workspace out first, then slide in the newly
    // displayed workspace from the side of the switch. Skip all slide
    // animations when leaving or entering a workspace with a fullscreen or
    // borderless fullscreen window, or when switching to or from an empty
    // workspace.
    let is_switching_workspace =
      displayed_workspace.id() != target_workspace.id();
    let has_outgoing_fullscreen = is_switching_workspace
      && workspace_has_active_fullscreen(&displayed_workspace);
    let has_incoming_fullscreen = is_switching_workspace
      && workspace_has_fullscreen(&target_workspace);

    if has_outgoing_fullscreen {
      state.pending_workspace_slide = None;
      state.pending_sync.queue_leaving_fullscreen();
    } else if !displayed_workspace.has_children()
      || !target_workspace.has_children()
      || has_incoming_fullscreen
    {
      // Switching to or from an empty workspace, or to a fullscreen
      // workspace, skips the transition.
      state.pending_workspace_slide = None;
    } else {
      let has_outgoing_windows = displayed_workspace
        .descendants()
        .filter_map(|container| container.as_window_container().ok())
        .any(|window| {
          matches!(
            window.display_state(),
            DisplayState::Shown | DisplayState::Showing
          ) && matches!(
            window.state(),
            WindowState::Tiling | WindowState::Floating(_)
          )
        });

      state.pending_workspace_slide = if has_outgoing_windows {
        WorkspaceSlide::new(
          displayed_workspace.id(),
          target_workspace.id(),
          config
            .workspace_config_index(&displayed_workspace.config().name),
          config.workspace_config_index(&target_workspace.config().name),
          true,
        )
      } else {
        None
      };
    }

    // Display the workspace to switch focus to.
    state
      .pending_sync
      .queue_container_to_redraw(displayed_workspace)
      .queue_container_to_redraw(target_workspace);

    // Get empty workspace to destroy (if one is found). Cannot destroy
    // empty workspaces if they're the only workspace on the monitor.
    let workspace_to_destroy =
      state.workspaces().into_iter().find(|workspace| {
        !workspace.config().keep_alive
          && !workspace.has_children()
          && !workspace.is_displayed()
      });

    if let Some(workspace) = workspace_to_destroy {
      deactivate_workspace(workspace, state)?;
    }

    // Save the currently focused workspace as recent (never the special
    // scratchpad workspace).
    if !focused_workspace.is_special() {
      state.recent_workspace_name = Some(focused_workspace.config().name);
    }
    state.pending_sync.queue_cursor_jump();
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use tokio::sync::mpsc;
  use wm_common::{
    DisplayState, FullscreenStateConfig, WindowState, WorkspaceConfig,
  };
  use wm_platform::Dispatcher;

  use super::focus_workspace;
  use crate::{
    commands::container::{attach_container, set_focused_descendant},
    models::{Monitor, TilingWindow, Workspace, WorkspaceTarget},
    traits::{CommonGetters, WindowGetters},
    user_config::UserConfig,
    wm_state::WmState,
  };

  fn test_state_and_config() -> (WmState, UserConfig) {
    let temp_config = std::env::temp_dir().join(format!(
      "glazewm-test-focus-ws-{}.yaml",
      uuid::Uuid::new_v4()
    ));
    let mut config =
      UserConfig::new(Some(temp_config.clone())).expect("default config");
    let _ = std::fs::remove_file(temp_config);
    config.value.workspaces = vec![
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
    ];
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let (exit_tx, _exit_rx) = mpsc::unbounded_channel();
    (WmState::new(Dispatcher::mock(), event_tx, exit_tx), config)
  }

  #[test]
  fn skips_workspace_slide_when_switching_away_from_fullscreen() {
    let (mut state, config) = test_state_and_config();

    let bg_tile = TilingWindow::mock().call();
    bg_tile.set_display_state(DisplayState::Shown);
    let fs_window = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig::default()),
      None,
    );
    fs_window.set_display_state(DisplayState::Shown);

    let ws1 = Workspace::mock()
      .name("1".to_string())
      .tiling_containers(vec![bg_tile.into()])
      .non_tiling_windows(vec![fs_window.clone()])
      .call();

    let ws2_tile = TilingWindow::mock().call();
    ws2_tile.set_display_state(DisplayState::Hidden);
    let ws2 = Workspace::mock()
      .name("2".to_string())
      .tiling_containers(vec![ws2_tile.into()])
      .call();

    let monitor = Monitor::mock()
      .workspaces(vec![ws1.clone(), ws2.clone()])
      .call();
    attach_container(
      &monitor.into(),
      &state.root_container.clone().into(),
      None,
    )
    .expect("attach monitor");
    // Focus `ws2` first so `ws1` ends up as the displayed workspace on
    // the monitor when `fs_window` is focused next.
    set_focused_descendant(&ws2.into(), None);
    set_focused_descendant(&fs_window.into(), None);

    focus_workspace(
      WorkspaceTarget::Name("2".to_string()),
      &mut state,
      &config,
    )
    .expect("focus workspace 2");

    assert!(
      state.pending_workspace_slide.is_none(),
      "workspace switch away from fullscreen must not queue a slide"
    );
    assert!(
      state.pending_sync.is_leaving_fullscreen(),
      "workspace switch away from fullscreen must mark leaving fullscreen"
    );
  }

  #[test]
  fn queues_workspace_slide_when_switching_from_normal_workspace() {
    let (mut state, config) = test_state_and_config();

    let tile = TilingWindow::mock().call();
    tile.set_display_state(DisplayState::Shown);
    let ws1 = Workspace::mock()
      .name("1".to_string())
      .tiling_containers(vec![tile.clone().into()])
      .call();

    let ws2_tile = TilingWindow::mock().call();
    ws2_tile.set_display_state(DisplayState::Hidden);
    let ws2 = Workspace::mock()
      .name("2".to_string())
      .tiling_containers(vec![ws2_tile.into()])
      .call();

    let monitor = Monitor::mock()
      .workspaces(vec![ws1.clone(), ws2.clone()])
      .call();
    attach_container(
      &monitor.into(),
      &state.root_container.clone().into(),
      None,
    )
    .expect("attach monitor");
    set_focused_descendant(&ws2.into(), None);
    set_focused_descendant(&tile.into(), None);

    focus_workspace(
      WorkspaceTarget::Name("2".to_string()),
      &mut state,
      &config,
    )
    .expect("focus workspace 2");

    assert!(state.pending_workspace_slide.is_some());
    assert!(!state.pending_sync.is_leaving_fullscreen());
  }

  /// Builds a state where workspace "1" (displayed, focused) and "2"
  /// are on one monitor; returns the state, config and focus target of
  /// "1".
  fn two_workspaces(
    ws1_has_window: bool,
    ws2_has_window: bool,
  ) -> (WmState, UserConfig, crate::models::Container) {
    let (state, config) = test_state_and_config();

    let mk = |name: &str, has_window: bool| {
      let tiles = if has_window {
        let tile = TilingWindow::mock().call();
        tile.set_display_state(DisplayState::Shown);
        vec![tile.into()]
      } else {
        vec![]
      };
      Workspace::mock()
        .name(name.to_string())
        .tiling_containers(tiles)
        .call()
    };
    let ws1 = mk("1", ws1_has_window);
    let ws2 = mk("2", ws2_has_window);

    let monitor = Monitor::mock()
      .workspaces(vec![ws1.clone(), ws2.clone()])
      .call();
    attach_container(
      &monitor.into(),
      &state.root_container.clone().into(),
      None,
    )
    .expect("attach monitor");
    set_focused_descendant(&ws2.into(), None);
    let focus: crate::models::Container = ws1
      .descendant_focus_order()
      .next()
      .unwrap_or_else(|| ws1.clone().into());
    set_focused_descendant(&focus, None);
    (state, config, focus)
  }

  #[test]
  fn skips_workspace_slide_when_switching_to_empty_workspace() {
    let (mut state, config, _) = two_workspaces(true, false);

    focus_workspace(
      WorkspaceTarget::Name("2".to_string()),
      &mut state,
      &config,
    )
    .expect("focus workspace 2");

    assert!(state.pending_workspace_slide.is_none());
  }

  #[test]
  fn skips_workspace_slide_when_switching_from_empty_workspace() {
    let (mut state, config, _) = two_workspaces(false, true);

    focus_workspace(
      WorkspaceTarget::Name("2".to_string()),
      &mut state,
      &config,
    )
    .expect("focus workspace 2");

    assert!(state.pending_workspace_slide.is_none());
  }

  #[test]
  fn skips_workspace_slide_when_switching_from_minimized_only_workspace() {
    let (mut state, config) = test_state_and_config();

    let minimized = TilingWindow::mock()
      .call()
      .to_non_tiling(WindowState::Minimized, None);
    minimized.set_display_state(DisplayState::Hidden);
    let ws1 = Workspace::mock()
      .name("1".to_string())
      .non_tiling_windows(vec![minimized.clone()])
      .call();

    let ws2_tile = TilingWindow::mock().call();
    ws2_tile.set_display_state(DisplayState::Hidden);
    let ws2 = Workspace::mock()
      .name("2".to_string())
      .tiling_containers(vec![ws2_tile.into()])
      .call();

    let monitor = Monitor::mock()
      .workspaces(vec![ws1.clone(), ws2.clone()])
      .call();
    attach_container(
      &monitor.into(),
      &state.root_container.clone().into(),
      None,
    )
    .expect("attach monitor");
    set_focused_descendant(&ws2.into(), None);
    set_focused_descendant(&minimized.into(), None);

    focus_workspace(
      WorkspaceTarget::Name("2".to_string()),
      &mut state,
      &config,
    )
    .expect("focus workspace 2");

    assert!(state.pending_workspace_slide.is_none());
  }

  #[test]
  fn skips_workspace_slide_when_switching_to_fullscreen_workspace() {
    let (mut state, config) = test_state_and_config();

    let tile = TilingWindow::mock().call();
    tile.set_display_state(DisplayState::Shown);
    let ws1 = Workspace::mock()
      .name("1".to_string())
      .tiling_containers(vec![tile.clone().into()])
      .call();

    let ws2_bg = TilingWindow::mock().call();
    ws2_bg.set_display_state(DisplayState::Hidden);
    let ws2_fs = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig::default()),
      None,
    );
    ws2_fs.set_display_state(DisplayState::Hidden);
    let ws2 = Workspace::mock()
      .name("2".to_string())
      .tiling_containers(vec![ws2_bg.into()])
      .non_tiling_windows(vec![ws2_fs])
      .call();

    let monitor = Monitor::mock()
      .workspaces(vec![ws1.clone(), ws2.clone()])
      .call();
    attach_container(
      &monitor.into(),
      &state.root_container.clone().into(),
      None,
    )
    .expect("attach monitor");
    set_focused_descendant(&ws2.into(), None);
    set_focused_descendant(&tile.into(), None);

    focus_workspace(
      WorkspaceTarget::Name("2".to_string()),
      &mut state,
      &config,
    )
    .expect("focus workspace 2");

    assert!(state.pending_workspace_slide.is_none());
    assert!(!state.pending_sync.is_leaving_fullscreen());
  }
}
