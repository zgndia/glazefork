use anyhow::Context;
use tracing::info;
#[cfg(target_os = "windows")]
use wm_common::WindowState;
use wm_common::{DisplayState, WindowRuleEvent, WmEvent};
use wm_platform::NativeWindow;
#[cfg(target_os = "windows")]
use wm_platform::NativeWindowWindowsExt;

#[cfg(target_os = "windows")]
use crate::{
  commands::general::{
    confirm_fullscreen_taskbar, is_native_borderless_fullscreen,
  },
  traits::PositionGetters,
};
use crate::{
  commands::{
    container::set_focused_descendant, window::run_window_rules,
    workspace::focus_workspace,
  },
  models::WorkspaceTarget,
  traits::{CommonGetters, WindowGetters},
  user_config::UserConfig,
  wm_state::WmState,
};

#[allow(clippy::too_many_lines)]
pub fn handle_window_focused(
  native_window: &NativeWindow,
  state: &mut WmState,
  config: &mut UserConfig,
) -> anyhow::Result<()> {
  #[cfg(target_os = "windows")]
  if native_window.class_name().is_ok_and(|class_name| {
    crate::commands::window::is_browser_transition_window(&class_name)
  }) {
    return Ok(());
  }

  crate::grab::note_focused(state, native_window);

  let found_window = state.window_from_native(native_window);
  let focused_container =
    state.focused_container().context("No focused container.")?;

  // Keep the Windows taskbar hidden behind fullscreen and borderless
  // fullscreen windows (including ignored/unmanaged ones) whenever they
  // become the foreground window.
  #[cfg(target_os = "windows")]
  {
    let monitor_rect = state
      .nearest_monitor(native_window)
      .and_then(|m| m.to_rect().ok());
    let is_explicit_fs = found_window.as_ref().is_some_and(|w| {
      matches!(w.state(), WindowState::Fullscreen(ref s) if !s.maximized)
        && w.display_state() != DisplayState::Hiding
    });
    let is_borderless = monitor_rect.as_ref().is_some_and(|mr| {
      is_native_borderless_fullscreen(native_window, mr)
    });

    if is_explicit_fs || is_borderless {
      confirm_fullscreen_taskbar(
        native_window.clone(),
        monitor_rect,
        is_explicit_fs,
      );
      if let Some(w) = &found_window {
        w.set_has_marked_fullscreen(true);
      }
    }
  }

  // Update the focus sync state. If the OS focused window is not same as
  // the WM's focused container, then the focus is not synced.
  state.is_focus_synced = match focused_container.as_window_container() {
    Ok(window) => *window.native() == *native_window,
    _ => native_window.is_desktop_window().unwrap_or(false),
  };

  // Ignore stale echoes of earlier WM focus requests when the WM has
  // already moved focus elsewhere.
  let now = std::time::Instant::now();
  let is_own_request = state.focus_requests.take(native_window.id(), now);
  if is_own_request
    && found_window
      .as_ref()
      .is_some_and(|w| w.id() != focused_container.id())
  {
    return Ok(());
  }

  // If the owner of our pending focus target took focus before the
  // target's activation event landed, re-focus the target instead of
  // treating it as the user clicking the owner.
  #[cfg(target_os = "windows")]
  if let Ok(target) = focused_container.as_window_container() {
    let native_target = target.native();
    if native_target.owner_window_id() == Some(native_window.id())
      && state.focus_requests.is_pending(native_target.id(), now)
    {
      info!("Focus went to the owner of {target}, focusing it again.");
      state.pending_sync.queue_focus_change();
      return Ok(());
    }
  }

  // Handle overriding focus on close/minimize. After a window is closed
  // or minimized, the OS or the closed application might automatically
  // switch focus to a different window. To force focus to go to the WM's
  // target focus container, we reassign any focus events 100ms after
  // close/minimize. This will cause focus to briefly flicker to the OS
  // focus target and then to the WM's focus target.
  if should_override_focus(state) {
    state.pending_sync.queue_focus_change();
    return Ok(());
  }

  // Ignore the focus event if window is being hidden by the WM.
  if let Some(window) = &found_window {
    if window.display_state() == DisplayState::Hiding {
      return Ok(());
    }
  }

  // Focus effect should be updated for any change in focus that shouldn't
  // be overwritten. The incoming focus event at this point is either:
  //  1. WM's focus container (window or workspace). This is the desktop
  //     window in the case of a workspace.
  //  2. An ignored window.
  //  3. A window that received manual focus.
  state.pending_sync.queue_focused_effect_update();

  if let Some(window) = found_window {
    let workspace = window.workspace().context("No workspace")?;

    // Native focus has been synced to the WM's focused container.
    if focused_container == window.clone().into() {
      state.is_focus_synced = true;
      crate::commands::window::set_window_urgency(&window, false, state)?;
      state.pending_sync.queue_workspace_to_reorder(workspace);
      return Ok(());
    }

    info!("Window manually focused: {window}");

    // Handle focus events from windows on hidden workspaces. For example,
    // if Discord is forcefully shown by the OS when it's on a hidden
    // workspace, switch focus to Discord's workspace.
    if window.display_state() == DisplayState::Hidden {
      info!("Focusing off-screen window: {window}");

      focus_workspace(
        WorkspaceTarget::Name(workspace.config().name),
        state,
        config,
      )?;
    }

    // Update the WM's focus state.
    set_focused_descendant(&window.clone().into(), None);
    crate::commands::window::set_window_urgency(&window, false, state)?;

    // Run window rules for focus events.
    run_window_rules(
      window.clone(),
      &WindowRuleEvent::Focus,
      state,
      config,
    )?;

    state.is_focus_synced = true;
    state.pending_sync.queue_workspace_to_reorder(workspace);

    // Broadcast the focus change event.
    state.emit_event(WmEvent::FocusChanged {
      focused_container: window.to_dto()?,
    });
  } else if !state.ignored_windows.contains(native_window)
    && !native_window.is_desktop_window().unwrap_or(false)
  {
    // Adopt visible manageable windows that slipped past
    // `EVENT_OBJECT_SHOW` (e.g. WinUI 3 / Windows Terminal briefly cloaked
    // on spawn) or were transiently unmanaged.
    crate::commands::window::manage_window(
      native_window.clone(),
      None,
      state,
      config,
    )?;
  }

  Ok(())
}

/// Returns true if focus should be reassigned to the WM's focus container.
fn should_override_focus(state: &WmState) -> bool {
  let has_recent_unmanage = state
    .unmanaged_or_minimized_timestamp
    .is_some_and(|time| time.elapsed().as_millis() < 100);

  has_recent_unmanage && !state.is_focus_synced
}
