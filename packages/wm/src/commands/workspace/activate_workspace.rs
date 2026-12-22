use anyhow::Context;
use tracing::info;
use wm_common::{TilingDirection, WmEvent, WorkspaceConfig};

use super::sort_workspaces;
use crate::{
  commands::container::attach_container,
  models::{Monitor, Workspace},
  traits::{CommonGetters, PositionGetters},
  user_config::UserConfig,
  wm_state::WmState,
};

/// Activates a workspace on the target monitor.
///
/// If no workspace name is provided, the first suitable workspace defined
/// in the user's config will be used.
///
/// If no target monitor is provided, the workspace is activated on
/// whichever monitor it is bound to, or the currently focused monitor.
pub fn activate_workspace(
  workspace_name: Option<&str>,
  target_monitor: Option<Monitor>,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let workspace_config = workspace_config(
    workspace_name,
    target_monitor.clone(),
    state,
    config,
  )?;

  let target_monitor = target_monitor
    .or_else(|| {
      workspace_config
        .bind_to_monitor
        .and_then(|index| {
          state
            .monitors()
            .into_iter()
            .find(|monitor| monitor.index() == index as usize)
        })
        .or_else(|| {
          state
            .focused_container()
            .and_then(|focused| focused.monitor())
        })
    })
    .context("Failed to get a target monitor for the workspace.")?;

  let monitor_rect = target_monitor.to_rect()?;

  let tiling_direction = if monitor_rect.height() > monitor_rect.width() {
    TilingDirection::Vertical
  } else {
    TilingDirection::Horizontal
  };

  let is_special =
    workspace_config.name == config.value.special_workspace.name;
  let workspace = Workspace::new_with_special(
    workspace_config.clone(),
    config.value.gaps.clone(),
    tiling_direction,
    is_special,
  );

  // Attach the created workspace to the specified monitor.
  attach_container(
    &workspace.clone().into(),
    &target_monitor.clone().into(),
    None,
  )?;

  sort_workspaces(&target_monitor, config)?;

  info!("Activating workspace: {workspace}");

  state.emit_event(WmEvent::WorkspaceActivated {
    activated_workspace: workspace.to_dto()?,
  });

  Ok(())
}

/// Gets config for the workspace to activate.
fn workspace_config(
  workspace_name: Option<&str>,
  target_monitor: Option<Monitor>,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<WorkspaceConfig> {
  let active_workspaces = state.workspaces();
  let found_config = match workspace_name {
    Some(workspace_name) => {
      if workspace_name == config.value.special_workspace.name
        && !active_workspaces
          .iter()
          .any(|ws| ws.config().name == workspace_name)
      {
        Ok(config.special_workspace_config())
      } else if let Some(cfg) = config
        .inactive_workspace_configs(&active_workspaces)
        .into_iter()
        .find(|config| config.name == workspace_name)
      {
        Ok(cfg.clone())
      } else if config.value.general.dynamic_workspaces
        && !active_workspaces
          .iter()
          .any(|ws| ws.config().name == workspace_name)
      {
        Ok(config.dynamic_workspace_config(workspace_name))
      } else {
        Err(anyhow::anyhow!(
          "Workspace with name '{workspace_name}' doesn't exist or is already active."
        ))
      }
    }
    None => target_monitor
      .and_then(|target_monitor| {
        config.workspace_config_for_monitor(
          &target_monitor,
          &active_workspaces,
        )
      })
      .or_else(|| {
        config.next_inactive_workspace_config(&active_workspaces)
      })
      .cloned()
      .or_else(|| {
        config.value.general.dynamic_workspaces.then(|| {
          let name =
            config.next_dynamic_workspace_name(&active_workspaces);
          config.dynamic_workspace_config(&name)
        })
      })
      .context("No workspace config available to activate workspace."),
  };

  found_config
}
