#[cfg(target_os = "windows")]
use std::{
  collections::HashMap,
  sync::{Mutex, OnceLock},
  time::{Duration, Instant},
};

use anyhow::Context;
use uuid::Uuid;
#[cfg(target_os = "windows")]
use wm_common::{
  AccordionFocusStyle, AnimationEasing, FocusAnimationEffect,
  MoveAnimationConfig, TilingDirection, WindowEffectConfig,
  WindowFocusAnimationConfig,
};
use wm_common::{
  CursorJumpTrigger, DisplayState, HideCorner, HideMethod, TilingLayout,
  UniqueExt, WindowState, WmEvent,
};
#[cfg(target_os = "windows")]
use wm_platform::NativeWindowWindowsExt;
#[cfg(target_os = "windows")]
use wm_platform::{
  has_custom_borders, Color, CornerStyle, NativeWindow, RectDelta,
  WS_CAPTION,
};
use wm_platform::{Rect, WindowId, WindowZOrder};

#[cfg(target_os = "windows")]
use crate::animations::{
  effective_refresh_rate, focus_animation, has_transparency_focus_delta,
  move_animation_steps, settle_placement_steps, slide_start_frame,
  transparency_transition_animation, AnimationKind, FocusAnimation,
  ProxyExitSpec, ProxyMoveSpec, SlideSide,
};
use crate::{
  animations::{WindowAnimations, WorkspaceSlide},
  models::{Container, WindowContainer},
  traits::{
    CommonGetters, PositionGetters, TilingDirectionGetters, WindowGetters,
  },
  user_config::UserConfig,
  wm_state::WmState,
};
#[cfg(target_os = "windows")]
use crate::{models::DirectionContainer, traits::TilingSizeGetters};

#[cfg(target_os = "windows")]
#[allow(clippy::fn_params_excessive_bools)]
fn should_promote_borderless_fullscreen_on_sync(
  is_leaving_fullscreen: bool,
  display_state: &DisplayState,
  window_state: &WindowState,
  has_active_drag: bool,
  is_borderless_fs: bool,
) -> bool {
  !is_leaving_fullscreen
    && is_borderless_fs
    && *display_state == DisplayState::Shown
    && !has_active_drag
    && !matches!(
      window_state,
      WindowState::Fullscreen(_) | WindowState::Minimized
    )
}

#[allow(clippy::too_many_lines)]
pub fn platform_sync(
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  #[cfg(target_os = "windows")]
  for window in state.windows_to_redraw() {
    crate::commands::window::unmanage_if_embedded(window, state)?;
  }

  #[cfg(target_os = "windows")]
  if !state.pending_sync.is_leaving_fullscreen() {
    for window in state.windows_to_redraw() {
      let is_borderless_fs =
        window.monitor().and_then(|m| m.to_rect().ok()).is_some_and(
          |mr| is_native_borderless_fullscreen(&window.native(), &mr),
        );
      if should_promote_borderless_fullscreen_on_sync(
        false,
        &window.display_state(),
        &window.state(),
        window.active_drag().is_some(),
        is_borderless_fs,
      ) {
        crate::commands::window::update_window_state(
          window,
          WindowState::Fullscreen(wm_common::FullscreenStateConfig {
            maximized: false,
            ..config
              .value
              .window_behavior
              .state_defaults
              .fullscreen
              .clone()
          }),
          state,
          config,
        )?;
      }
    }
  }

  let focused_container =
    state.focused_container().context("No focused container.")?;

  let defer_focus_until_shown = state.pending_sync.needs_focus_update()
    && focused_container.as_window_container().is_ok_and(|window| {
      matches!(
        window.display_state(),
        DisplayState::Hidden | DisplayState::Hiding
      )
    });

  if state.pending_sync.needs_focus_update() && !defer_focus_until_shown {
    sync_focus(&focused_container, state)?;
  }

  // Focus might have moved within an accordion, which changes where its
  // children are placed.
  if state.pending_sync.needs_focus_update()
    || !state.pending_sync.workspaces_to_reorder().is_empty()
  {
    queue_accordion_ancestors_to_redraw(&focused_container, state);
  }

  // A workspace switch is only animated by the sync that follows it.
  let workspace_slide = state.pending_workspace_slide.take();

  #[cfg(target_os = "windows")]
  let is_transitioning_from_fullscreen =
    state.pending_sync.is_leaving_fullscreen()
      || state.prev_effects_window.as_ref().is_some_and(|prev| {
        prev.id() != focused_container.id()
          && is_fullscreen_or_borderless(prev)
      })
      || workspace_slide.as_ref().is_some_and(|slide| {
        state
          .container_by_id(slide.from_workspace_id)
          .is_some_and(|c| {
            c.as_workspace()
              .is_some_and(workspace_has_active_fullscreen)
          })
      });
  #[cfg(not(target_os = "windows"))]
  let is_transitioning_from_fullscreen = false;

  let animations_suppressed = state.pending_sync.animations_suppressed();
  let suppress_animations =
    is_transitioning_from_fullscreen || animations_suppressed;

  let instant_accordion = (!suppress_animations
    && state.pending_sync.needs_focus_update())
  .then(|| fading_accordion_id(&focused_container, state, config))
  .flatten();

  if !state.pending_sync.containers_to_redraw().is_empty()
    || !state.pending_sync.workspaces_to_reorder().is_empty()
  {
    let has_incoming_fullscreen =
      workspace_slide.as_ref().is_some_and(|slide| {
        state.container_by_id(slide.workspace_id).is_some_and(|c| {
          c.as_workspace().is_some_and(workspace_has_fullscreen)
        })
      });
    let effective_workspace_slide = workspace_slide
      .as_ref()
      .filter(|_| !suppress_animations && !has_incoming_fullscreen);

    redraw_containers(
      &focused_container,
      effective_workspace_slide,
      instant_accordion,
      suppress_animations,
      state,
      config,
    )?;
  }

  if defer_focus_until_shown {
    let is_waiting_for_slide =
      focused_container.as_window_container().is_ok_and(|window| {
        state
          .animations
          .is_waiting(window.native().id(), AnimationKind::Move)
      });

    if is_waiting_for_slide {
      // Emit FocusChanged immediately so bars (e.g. Zebar) update the
      // active workspace right away; animation `on_start` focuses the OS
      // window the moment it uncloaks for Phase 2.
      state.emit_event(WmEvent::FocusChanged {
        focused_container: focused_container.to_dto()?,
      });
    } else {
      sync_focus(&focused_container, state)?;
    }
  }

  #[cfg(target_os = "windows")]
  if state.pending_sync.needs_focus_update()
    || workspace_slide.is_some()
    || !state.pending_sync.containers_to_redraw().is_empty()
  {
    if let Ok(window) = focused_container.as_window_container() {
      if matches!(
        window.display_state(),
        DisplayState::Shown | DisplayState::Showing
      ) {
        let monitor_rect = window.monitor().and_then(|m| m.to_rect().ok());
        let is_explicit_fs = matches!(
          window.state(),
          WindowState::Fullscreen(ref s) if !s.maximized
        );
        let is_borderless = monitor_rect.as_ref().is_some_and(|mr| {
          is_native_borderless_fullscreen(&window.native(), mr)
        });

        if is_explicit_fs || is_borderless {
          confirm_fullscreen_taskbar(
            window.native().clone(),
            monitor_rect,
            is_explicit_fs,
          );
          window.set_has_marked_fullscreen(true);
        }
      }
    }
  }

  #[cfg(target_os = "windows")]
  if !is_transitioning_from_fullscreen
    && state.pending_sync.needs_focused_effect_update()
  {
    if let Err(err) =
      animate_accordion_focus(&focused_container, state, config)
    {
      tracing::warn!("Failed to animate accordion focus: {err}");
    }
  }

  if state.pending_sync.needs_cursor_jump()
    && config.value.general.cursor_jump.enabled
  {
    jump_cursor(focused_container.clone(), state, config)?;
  }

  if state.pending_sync.needs_focused_effect_update()
    || state.pending_sync.needs_all_effects_update()
  {
    let force_all_effects = state.pending_sync.needs_all_effects_update();

    // Keep reference to the previous window that had focus effects
    // applied.
    let prev_effects_window = state.prev_effects_window.clone();
    let prev_effects_window_id =
      prev_effects_window.as_ref().map(CommonGetters::id);

    if let Ok(window) = focused_container.as_window_container() {
      let has_focus_changed = prev_effects_window
        .as_ref()
        .is_none_or(|prev_window| prev_window.id() != window.id());

      apply_focused_window_effects(
        &window,
        has_focus_changed,
        force_all_effects,
        is_transitioning_from_fullscreen,
        state,
        config,
      );
      state.prev_effects_window = Some(window.clone());
    } else {
      state.prev_effects_window = None;
    }

    // Get windows that should have the unfocused border applied to them.
    // For the sake of performance, we only update the border of the
    // previously focused window. If the `reset_window_effects` flag is
    // passed, the unfocused border is applied to all unfocused windows.
    let unfocused_windows = if force_all_effects {
      state.windows()
    } else {
      prev_effects_window.into_iter().collect()
    }
    .into_iter()
    .filter(|window| {
      window.id() != focused_container.id()
        && !window.is_detached()
        && !state.ignored_windows.contains(&window.native())
    })
    .collect::<Vec<_>>();

    for window in unfocused_windows {
      apply_unfocused_window_effects(
        &window,
        prev_effects_window_id == Some(window.id()),
        force_all_effects,
        is_transitioning_from_fullscreen,
        state,
        config,
      );
    }
  }

  state.pending_sync.clear();

  Ok(())
}

fn sync_focus(
  focused_container: &Container,
  state: &mut WmState,
) -> anyhow::Result<()> {
  let native_window = focused_container.as_window_container().ok();

  // Sets focus to the appropriate target:
  // - If the container is a window, focuses that window.
  // - If the container is a workspace, "resets" focus by focusing the
  //   desktop window.
  //
  // In either case, a `PlatformEvent::WindowFocused` event is subsequently
  // triggered.
  let result = if let Some(window) = native_window {
    tracing::info!("Setting focus to window: {window}");
    crate::commands::window::set_window_urgency(&window, false, state)?;
    #[cfg(target_os = "windows")]
    if !window.native().is_foreground() {
      state
        .focus_requests
        .record(window.native().id(), std::time::Instant::now());
    }
    window.native().focus()
  } else {
    tracing::info!("Setting focus to the desktop window.");
    state.dispatcher.reset_focus()
  };

  if let Err(err) = result {
    tracing::warn!("Failed to set focus: {}", err);
  }

  state.emit_event(WmEvent::FocusChanged {
    focused_container: focused_container.to_dto()?,
  });

  Ok(())
}

/// Queues the children of every accordion that contains the focused
/// tiling window for redraw.
///
/// The focused child of an accordion is inset from its siblings, so its
/// siblings need to be repositioned when focus moves between them.
fn queue_accordion_ancestors_to_redraw(
  focused_container: &Container,
  state: &mut WmState,
) {
  if !focused_container.is_tiling_window() {
    return;
  }

  let accordions = focused_container
    .ancestors()
    .filter_map(|ancestor| ancestor.as_direction_container().ok())
    .filter(|ancestor| ancestor.tiling_layout() == TilingLayout::Accordion)
    .collect::<Vec<_>>();

  for accordion in accordions {
    state
      .pending_sync
      .queue_containers_to_redraw(accordion.tiling_children());
  }
}

/// A focus switch between two windows of the same accordion.
#[cfg(target_os = "windows")]
struct AccordionSwitch {
  /// The accordion that both windows are in.
  accordion: DirectionContainer,

  /// Whether the newly focused window comes after the previously focused
  /// one, in which case it was peeking out on the far side.
  is_forward: bool,
}

/// Gets the accordion switch that focusing `window` makes, or `None` if
/// focus didn't move to it from a sibling in the same accordion.
#[cfg(target_os = "windows")]
fn accordion_switch(
  window: &impl CommonGetters,
  prev_window: Option<&WindowContainer>,
) -> Option<AccordionSwitch> {
  let prev_window = prev_window?;

  if prev_window.id() == window.id() {
    return None;
  }

  let accordion = window
    .direction_container()
    .filter(|parent| parent.tiling_layout() == TilingLayout::Accordion)?;

  let sibling_index = |id| {
    accordion
      .tiling_children()
      .position(|child| child.id() == id)
  };

  let index = sibling_index(window.id())?;
  let prev_index = sibling_index(prev_window.id())?;

  Some(AccordionSwitch {
    accordion,
    is_forward: index > prev_index,
  })
}

/// Gets the ID of the accordion that focus just moved within, if its
/// newly focused window fades in (`accordion_focus` with `style: fade`).
///
/// The windows of that accordion are repositioned instantly instead of
/// sliding, so that the switch doesn't move anything around.
#[cfg(target_os = "windows")]
fn fading_accordion_id(
  focused_container: &Container,
  state: &WmState,
  config: &UserConfig,
) -> Option<Uuid> {
  let accordion_config = &config.value.animations.accordion_focus;

  if !accordion_config.enabled
    || accordion_config.style != AccordionFocusStyle::Fade
  {
    return None;
  }

  let window = focused_container.as_window_container().ok()?;

  accordion_switch(&window, state.prev_effects_window.as_ref())
    .map(|switch| switch.accordion.id())
}

/// Gets the ID of the accordion that focus just moved within, if its
/// newly focused window fades in. Animations are exclusive to Windows.
#[cfg(not(target_os = "windows"))]
fn fading_accordion_id(
  _focused_container: &Container,
  _state: &WmState,
  _config: &UserConfig,
) -> Option<Uuid> {
  None
}

/// Returns the effective target refresh rate for animations on
/// `container`.
#[cfg(target_os = "windows")]
fn window_animation_refresh_rate(
  container: &impl CommonGetters,
  config: &UserConfig,
) -> Option<f32> {
  let monitor_hz = container
    .monitor()
    .and_then(|monitor| monitor.native_properties().refresh_rate);
  effective_refresh_rate(config.value.animations.refresh_rate, monitor_hz)
}

/// Slides a window that gained focus within an accordion into place from
/// the side that it was peeking out on (`style: slide`).
///
/// Focusing the other window of a two-window accordion only changes which
/// window is on top, so the switch would otherwise have no motion. Skipped
/// if focus didn't come from a sibling, or if the window is already
/// moving (e.g. because its siblings shifted around it).
#[cfg(target_os = "windows")]
fn animate_accordion_focus(
  focused_container: &Container,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let move_config = &config.value.animations.accordion_focus;

  let Container::TilingWindow(window) = focused_container else {
    return Ok(());
  };

  if !move_config.enabled
    || move_config.style != AccordionFocusStyle::Slide
    || !matches!(window.display_state(), DisplayState::Shown)
    || state
      .animations
      .is_animating(window.native().id(), AnimationKind::Move)
  {
    return Ok(());
  }

  let Some(AccordionSwitch {
    accordion,
    is_forward,
  }) = accordion_switch(window, state.prev_effects_window.as_ref())
  else {
    return Ok(());
  };

  // Windows after the previously focused one peek out on the far side.
  let sign = if is_forward { 1 } else { -1 };
  let tiling_direction = accordion.tiling_direction();
  let offset = sign * window.accordion_padding(&tiling_direction)?;

  let (dx, dy) = match tiling_direction {
    TilingDirection::Horizontal => (offset, 0),
    TilingDirection::Vertical => (0, offset),
  };

  // The window's target frame, computed like in `reposition_window`.
  // Reading it back from the window instead could still return its old
  // position, since windows are positioned asynchronously.
  let to = window
    .to_rect()?
    .apply_delta(&window.total_border_delta()?, None);
  let from =
    Rect::from_xy(to.x() + dx, to.y() + dy, to.width(), to.height());

  state.animations.start(
    window.native().id(),
    AnimationKind::Move,
    Duration::from_millis(u64::from(move_config.duration_ms)),
    move_config.easing,
    window_animation_refresh_rate(window, config),
    move_animation_steps(
      window.native().clone(),
      from,
      to,
      false,
      Duration::ZERO,
      false,
      false,
    ),
  );

  Ok(())
}

/// Gets whether a window is always shown above all other windows.
fn is_shown_on_top(window: &WindowContainer) -> bool {
  match window.state() {
    WindowState::Floating(config) => config.shown_on_top,
    WindowState::Fullscreen(config) => config.shown_on_top,
    _ => false,
  }
}

/// Finds windows that should be brought to the top of their workspace's
/// z-order, with the z-order to give each.
///
/// Windows are brought to front if they match the focused window's state
/// (floating/tiling) and any of these conditions are met:
///  * Focus has changed to a different window.
///  * Focused window's state has changed (e.g. tiling -> floating).
///  * Focused window has moved to a different workspace.
///
/// Returns the windows of each workspace in focus order (most recently
/// focused first), each placed right after the one before it: windows
/// that overlap (e.g. in an accordion) keep the order they were last
/// focused in. Applied in this order, no window is ever placed above one
/// that ends up above it, so nothing flashes on top in between.
fn windows_to_bring_to_front(
  focused_container: &Container,
  state: &WmState,
) -> anyhow::Result<Vec<(WindowContainer, WindowZOrder)>> {
  let focused_workspace =
    focused_container.workspace().context("No workspace.")?;

  // Add focused workspace if there's been a focus change.
  let workspaces_to_reorder = state
    .pending_sync
    .workspaces_to_reorder()
    .iter()
    .chain(
      state
        .pending_sync
        .needs_focus_update()
        .then_some(&focused_workspace),
    )
    .unique_by(|workspace| workspace.id());

  // Bring forward windows that match the focused state. Only do this for
  // tiling/floating windows.
  let windows_to_bring_to_front = workspaces_to_reorder
    .flat_map(|workspace| {
      let focused_descendant = workspace
        .descendant_focus_order()
        .next()
        .and_then(|container| container.as_window_container().ok());

      let Some(focused_descendant) = focused_descendant else {
        return vec![];
      };

      // Any window missing from the focus order goes last.
      let windows = workspace
        .descendant_focus_order()
        .chain(workspace.descendants())
        .unique_by(CommonGetters::id)
        .filter_map(|descendant| descendant.as_window_container().ok())
        .filter(|window| {
          let is_floating_or_tiling = matches!(
            window.state(),
            WindowState::Floating(_) | WindowState::Tiling
          );

          is_floating_or_tiling
            && window.state().is_same_state(&focused_descendant.state())
        });

      let windows = windows.collect::<Vec<_>>();
      let z_orders = stacked_z_orders(
        windows
          .iter()
          .map(|window| (window.native().id(), is_shown_on_top(window))),
      );

      windows.into_iter().zip(z_orders).collect::<Vec<_>>()
    })
    .collect::<Vec<_>>();

  Ok(windows_to_bring_to_front)
}

/// Gets the z-orders that stack windows in the given order, from the
/// top: the first goes above all other windows that aren't shown on top,
/// and each next one right after the one before it.
///
/// Takes each window's ID and whether it's shown on top. Windows shown on
/// top are never placed after, as a window placed after one of them would
/// become topmost too.
fn stacked_z_orders(
  windows: impl IntoIterator<Item = (WindowId, bool)>,
) -> Vec<WindowZOrder> {
  let mut previous = None;

  windows
    .into_iter()
    .map(|(id, is_shown_on_top)| {
      let z_order =
        previous.map_or(WindowZOrder::Normal, WindowZOrder::AfterWindow);

      if !is_shown_on_top {
        previous = Some(id);
      }

      z_order
    })
    .collect()
}

#[allow(clippy::too_many_lines)]
fn redraw_containers(
  focused_container: &Container,
  workspace_slide: Option<&WorkspaceSlide>,
  instant_accordion: Option<Uuid>,
  suppress_animations: bool,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let windows_to_redraw = state.windows_to_redraw();
  let front_z_orders =
    windows_to_bring_to_front(focused_container, state)?;

  // Gets the z-order of a window: above all others if it's shown on top,
  // else its place among the windows brought to front, if it's one.
  let z_order_of = |window: &WindowContainer| {
    if is_shown_on_top(window) {
      return Some(WindowZOrder::TopMost);
    }

    front_z_orders
      .iter()
      .find(|(front_window, _)| front_window.id() == window.id())
      .map(|(_, z_order)| z_order.clone())
  };

  // Restack the windows brought to front first, most recently focused
  // first (see `windows_to_bring_to_front`). Redrawn windows get the same
  // z-order again with their position below, which leaves it unchanged.
  //
  // NOTE: macOS doesn't have a robust public API for setting the z-order
  // of a window. See `NativeWindow::raise` for more details.
  #[cfg(target_os = "windows")]
  for (window, _) in &front_z_orders {
    if let Some(z_order) = z_order_of(window) {
      tracing::info!("Updating window z-order: {window}");

      if let Err(err) = window.native().set_z_order(&z_order) {
        tracing::warn!("Failed to set window z-order: {}", err);
      }
    }
  }

  let windows_to_update = {
    let mut windows = windows_to_redraw
      .iter()
      .unique_by(|window| window.id())
      .collect::<Vec<_>>();

    // Skip the tree walk when there is nothing to reorder, and index
    // focus order once per pass instead of scanning linearly per window.
    if windows.len() > 1 {
      let focus_order_index: std::collections::HashMap<Uuid, usize> =
        state
          .root_container
          .descendant_focus_order()
          .enumerate()
          .map(|(i, container)| (container.id(), i))
          .collect();

      windows.sort_by_key(|window| {
        focus_order_index.get(&window.id()).copied()
      });
    }

    windows
  };

  // Get monitors by their optimal hide corner.
  let monitors_by_hide_corner = state.monitors_by_hide_corner();
  let prev_focused_id =
    state.prev_effects_window.as_ref().map(CommonGetters::id);
  #[cfg(target_os = "windows")]
  let tacky_borders_active = has_custom_borders();
  #[cfg(not(target_os = "windows"))]
  let tacky_borders_active = false;
  #[cfg(target_os = "windows")]
  let slide_started_at = workspace_slide.map(|_| Instant::now());
  #[cfg(not(target_os = "windows"))]
  let slide_started_at: Option<std::time::Instant> = None;

  for window in windows_to_update.iter().rev() {
    let workspace =
      window.workspace().context("Window has no workspace.")?;

    let monitor = window.monitor().context("No monitor.")?;
    let hide_corner = monitors_by_hide_corner
      .iter()
      .find(|(m, _)| m.id() == monitor.id())
      .map(|(_, hide_corner)| hide_corner)
      .context("Monitor not found in hide corner map.")?;

    let z_order = z_order_of(window).unwrap_or(WindowZOrder::Normal);

    // Transition display state depending on whether window will be
    // shown or hidden.
    window.set_display_state(
      match (window.display_state(), workspace.is_displayed()) {
        (DisplayState::Hidden | DisplayState::Hiding, true) => {
          DisplayState::Showing
        }
        (DisplayState::Shown | DisplayState::Showing, false) => {
          DisplayState::Hiding
        }
        _ => window.display_state(),
      },
    );

    let is_visible = matches!(
      window.display_state(),
      DisplayState::Showing | DisplayState::Shown
    );

    // Only windows that were hidden until this switch slide in, and only
    // windows that were shown until this switch slide out.
    let slide_in = workspace_slide.filter(|slide| {
      slide.workspace_id == workspace.id()
        && window.display_state() == DisplayState::Showing
    });
    let slide_out = workspace_slide.filter(|slide| {
      slide.from_workspace_id == workspace.id()
        && window.display_state() == DisplayState::Hiding
    });

    let move_hint = if suppress_animations {
      MoveHint::Instant
    } else if let Some(slide) = slide_in {
      MoveHint::SlideIn(slide)
    } else if let Some(slide) = slide_out {
      MoveHint::SlideOut(slide)
    } else if instant_accordion.is_some_and(|accordion_id| {
      window
        .ancestors()
        .any(|ancestor| ancestor.id() == accordion_id)
    }) {
      MoveHint::Instant
    } else {
      MoveHint::Default
    };

    let is_focused = if slide_out.is_some() {
      prev_focused_id == Some(window.id())
    } else {
      window.id() == focused_container.id()
    };

    if let Err(err) = reposition_window(
      window,
      *hide_corner,
      &z_order,
      is_visible,
      is_focused,
      move_hint,
      suppress_animations,
      tacky_borders_active,
      slide_started_at,
      &mut state.animations,
      config,
    ) {
      tracing::warn!("Failed to set window position: {}", err);
    }

    // Skip setting taskbar visibility if the window is hidden (has no
    // effect). Since cloaked windows are normally always visible in the
    // taskbar, we only need to set visibility if `show_all_in_taskbar` is
    // `false`. Run this before `mark_fullscreen` so `AddTab` never wipes
    // the fullscreen shell mark on workspace switches.
    #[cfg(target_os = "windows")]
    if config.value.general.hide_method == HideMethod::Cloak
      && !config.value.general.show_all_in_taskbar
      && matches!(
        window.display_state(),
        DisplayState::Showing | DisplayState::Hiding
      )
      && (is_visible
        || !state
          .animations
          .has_deferred_cloak_exit(window.native().id()))
    {
      if let Err(err) = window.native().set_taskbar_visibility(is_visible)
      {
        tracing::warn!("Failed to set taskbar visibility: {}", err);
      }
    }

    // Mark active non-maximized fullscreen windows with the shell so the
    // Windows taskbar stays behind them, and clear the mark when leaving
    // fullscreen.
    #[cfg(target_os = "windows")]
    {
      let is_non_maximized_fs = matches!(window.state(), WindowState::Fullscreen(s) if !s.maximized);

      if is_non_maximized_fs && is_visible {
        if window.id() != focused_container.id() {
          let mark_result = window.native().mark_fullscreen(true);
          if let Err(err) = mark_result {
            tracing::warn!("Failed to mark window as fullscreen: {}", err);
          } else {
            window.set_has_marked_fullscreen(true);
          }
        }
      } else if !is_non_maximized_fs && window.has_marked_fullscreen() {
        let mark_result = window.native().mark_fullscreen(false);
        if let Err(err) = mark_result {
          tracing::warn!("Failed to unmark window as fullscreen: {}", err);
        }
        window.set_has_marked_fullscreen(false);
      }
    }
  }

  Ok(())
}

#[allow(
  clippy::too_many_lines,
  clippy::too_many_arguments,
  clippy::fn_params_excessive_bools
)]
fn reposition_window(
  window: &WindowContainer,
  hide_corner: HideCorner,
  // LINT: `z_order` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  z_order: &WindowZOrder,
  is_visible: bool,
  // LINT: `is_focused` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  is_focused: bool,
  // LINT: `move_hint` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  move_hint: MoveHint<'_>,
  // LINT: `suppress_animations` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  suppress_animations: bool,
  // LINT: `tacky_borders_active` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  tacky_borders_active: bool,
  // LINT: `slide_started_at` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  slide_started_at: Option<Instant>,
  // LINT: `animations` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  animations: &mut WindowAnimations,
  config: &UserConfig,
) -> anyhow::Result<()> {
  #[cfg(target_os = "windows")]
  if is_visible
    && matches!(
      window.state(),
      WindowState::Fullscreen(ref fs) if !fs.maximized
    )
  {
    let fresh_shadows = window.native().shadow_borders().ok();
    if let Some(shadow_borders) = fresh_shadows {
      window.update_native_properties(|properties| {
        properties.shadow_borders = shadow_borders;
      });
    }
  }

  let rect = window
    .to_rect()?
    .apply_delta(&window.total_border_delta()?, None);

  // A redraw that doesn't change where the window goes (e.g. once the OS
  // confirms focus that the WM set) leaves an ongoing move animation
  // running, so that it isn't cut short. Any other ongoing move animation
  // would fight the new position, so it's cancelled.
  #[cfg(target_os = "windows")]
  let is_moving_to_rect = !suppress_animations
    && is_visible
    && animations.is_animating_to(
      window.native().id(),
      AnimationKind::Move,
      &rect,
    );

  #[cfg(target_os = "windows")]
  let interrupted_proxy_rect = (!is_moving_to_rect)
    .then(|| animations.active_proxy_visible_rect(window.native().id()))
    .flatten();

  #[cfg(target_os = "windows")]
  if !is_moving_to_rect {
    animations.cancel(window.native().id(), AnimationKind::Move);
  }

  // Phase 1 of workspace switch: animate the outgoing window via a
  // GPU-composited opaque slide proxy overlay. When possible, keep the
  // real window uncloaked (at `LWA_ALPHA = 0`) until Phase 2 enters so OS
  // focus stays on Workspace A until the first frame of Workspace B.
  #[cfg(target_os = "windows")]
  if let MoveHint::SlideOut(slide) = move_hint {
    if !is_visible
      && config.value.general.hide_method == HideMethod::Cloak
      && config.value.animations.workspace_switch.enabled
      && matches!(
        window.state(),
        WindowState::Tiling | WindowState::Floating(_)
      )
    {
      let mut deferred_cloak = false;
      let (out_duration, _) = slide.split_durations(
        config.value.animations.workspace_switch.duration_ms,
      );
      if !out_duration.is_zero() {
        let from_visible = window.native().frame().ok();
        let workspace_rect = window
          .workspace()
          .and_then(|ws| ws.max_workspace_rect().ok());
        if let (Some(from_visible), Some(workspace_rect)) =
          (from_visible, workspace_rect)
        {
          let to_visible = slide_start_frame(
            &from_visible,
            slide.outgoing_side(),
            workspace_rect.width(),
            workspace_rect.height(),
          );
          let native_clone = window.native().clone();
          // Finish any active focus fade first so it can't overwrite
          // `LWA_ALPHA = 0` mid-Phase-1.
          animations.cancel(native_clone.id(), AnimationKind::Focus);
          let layered_state = native_clone.layered_alpha_state();
          let cloak_on_finish = layered_state.is_some();
          let restore_opacity = layered_state.flatten();
          let thumb_opacity = restore_opacity.unwrap_or(u8::MAX);
          let border_color = proxy_border_color_with_tacky(
            window,
            is_focused,
            config,
            tacky_borders_active,
          );
          let hide_taskbar_on_finish =
            cloak_on_finish && !config.value.general.show_all_in_taskbar;

          let started_exit = animations.start_proxy_exit(
            native_clone.id(),
            ProxyExitSpec {
              native: native_clone,
              from_visible,
              to_visible,
              started_at: slide_started_at.unwrap_or_else(Instant::now),
              duration: out_duration,
              easing: AnimationEasing::EaseInQuad,
              top_most: matches!(z_order, WindowZOrder::TopMost),
              thumb_opacity,
              restore_opacity,
              border_color,
              cloak_on_finish,
              hide_taskbar_on_finish,
              refresh_rate: window_animation_refresh_rate(window, config),
            },
          );
          deferred_cloak = started_exit && cloak_on_finish;
        }
      }
      if !deferred_cloak {
        window.native().set_cloaked(true)?;
      }
      return Ok(());
    }
  }

  // For `HideMethod::PlaceInCorner`, we need to reposition hidden windows
  // to the corner of the monitor.
  if config.value.general.hide_method == HideMethod::PlaceInCorner
    && !is_visible
  {
    const VISIBLE_SLIVER: i32 = 1;

    let monitor_rect = window
      .monitor()
      .context("No monitor.")?
      .native_properties()
      .working_area;

    let frame = window.native_properties().frame;

    let position_y = monitor_rect.bottom - VISIBLE_SLIVER;
    let position_x = match hide_corner {
      HideCorner::BottomLeft => {
        monitor_rect.left + VISIBLE_SLIVER - frame.width()
      }
      HideCorner::BottomRight => monitor_rect.right - VISIBLE_SLIVER,
    };

    // Even though the window size is unchanged, `NativeWindow::set_frame`
    // is used instead of `NativeWindow::reposition` because the latter
    // resulted in occasional incorrect positionings on macOS.
    window.native().set_frame(&Rect::from_xy(
      position_x,
      position_y,
      frame.width(),
      frame.height(),
    ))?;

    return Ok(());
  }

  if window.active_drag().is_some() {
    window.native().resize(rect.width(), rect.height())?;
  } else {
    #[cfg(target_os = "macos")]
    window.native().set_frame(&rect)?;

    #[cfg(target_os = "windows")]
    {
      use wm_platform::{
        SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOSENDCHANGING, SWP_NOSIZE,
        WS_MAXIMIZEBOX,
      };

      // Restore window if it's minimized/maximized and shouldn't be. This
      // is needed to be able to move and resize it.
      let should_restore = match &window.state() {
        // Need to restore window if transitioning from maximized
        // fullscreen to non-maximized fullscreen.
        WindowState::Fullscreen(fullscreen) => {
          !fullscreen.maximized && window.native().is_maximized()?
        }
        // No need to restore window if it'll be minimized. Transitioning
        // from maximized to minimized works without having to
        // restore.
        WindowState::Minimized => false,
        _ => {
          window.native().is_minimized()?
            || window.native().is_maximized()?
        }
      };

      if should_restore {
        // Restoring to position has the same effect as `ShowWindow` with
        // `SW_RESTORE`, but doesn't cause a flicker.
        window.native().restore(Some(&rect))?;
      }

      // Whether the window stays hidden while its move animation waits.
      let mut stays_cloaked = false;

      let mut swp_flags = SWP_NOACTIVATE
        | SWP_NOCOPYBITS
        | SWP_NOSENDCHANGING
        | SWP_ASYNCWINDOWPOS;

      let has_maximize_box =
        window.native().has_window_style(WS_MAXIMIZEBOX);

      match &window.state() {
        WindowState::Minimized => {
          if !window.native().is_minimized()? {
            window.native().minimize()?;
          }
        }
        WindowState::Fullscreen(fullscreen)
          if fullscreen.maximized && has_maximize_box =>
        {
          window.set_has_pending_initial_placement(false);

          if !window.native().is_maximized()? {
            window.native().maximize()?;
          }

          window.native().set_window_pos(z_order, &rect, swp_flags)?;
        }
        // Already moving to the target, so only its z-order is updated. A
        // window still waiting to slide in stays hidden until it starts.
        _ if is_moving_to_rect => {
          stays_cloaked = animations
            .is_waiting(window.native().id(), AnimationKind::Move);

          window.native().set_window_pos(
            z_order,
            &rect,
            swp_flags | SWP_NOMOVE | SWP_NOSIZE,
          )?;
        }
        _ => {
          // Leave borderless fullscreen windows untouched only when their
          // outer frame already matches the monitor bounds exactly; if
          // undersized by 1-5px, snap them directly without animating.
          let monitor_rect =
            window.monitor().and_then(|m| m.to_rect().ok());
          let current_outer = window.native().frame_with_shadows().ok();
          let is_non_maximized_fs = matches!(
            window.state(),
            WindowState::Fullscreen(ref fs) if !fs.maximized
          );
          let is_borderless_fs = monitor_rect.as_ref().is_some_and(|mr| {
            is_native_borderless_fullscreen(&window.native(), mr)
          });
          let outer_matches_monitor =
            current_outer.is_some() && current_outer == monitor_rect;
          let is_managed_borderless_fs = should_skip_borderless_reposition(
            is_non_maximized_fs,
            should_restore,
            is_borderless_fs,
            outer_matches_monitor,
          );

          if is_managed_borderless_fs {
            window.set_has_pending_initial_placement(false);
          } else {
            let suppress_animations = suppress_animations
              || (is_non_maximized_fs && is_borderless_fs);
            let frame_unchanged = current_outer.as_ref() == Some(&rect);
            let hide_title_bar_enabled = config
              .value
              .window_effects
              .focused_window
              .hide_title_bar
              .enabled
              || config
                .value
                .window_effects
                .other_windows
                .hide_title_bar
                .enabled;

            if should_send_frame_changed(
              frame_unchanged,
              should_restore,
              hide_title_bar_enabled,
            ) {
              swp_flags |= SWP_FRAMECHANGED;
            }

            // Newly managed visible windows pop and fade in at their
            // target tile (with a settle tail) instead of gliding from
            // their OS spawn frame. Hidden initial placements are
            // positioned immediately.
            let is_initial_placement =
              window.has_pending_initial_placement();
            window.set_has_pending_initial_placement(false);
            let was_pre_hidden =
              wm_platform::take_pre_hidden(window.native().id());
            let move_hint = if suppress_animations {
              MoveHint::Instant
            } else if is_initial_placement {
              if is_visible {
                MoveHint::InitialPlacement
              } else {
                MoveHint::Instant
              }
            } else {
              move_hint
            };

            // When animated, the window starts from where it currently is
            // and smoothly interpolates position (and size, if it changed)
            // to its target frame.
            let move_start = move_animation_start(
              window,
              &rect,
              should_restore,
              move_hint,
              config,
            );

            // For visible animations, use a vblank-paced (`DwmFlush`)
            // GPU-composited DWM thumbnail proxy so Electron/Chromium
            // UI-thread stalls can't hitch frame pacing. Delayed incoming
            // workspace slides defer proxy acquisition to the driver
            // thread at `t = delay`. Position-only slides of Acrylic
            // windows keep direct `SWP_NOSIZE` moves because
            // `DwmRegisterThumbnail` bypasses Acrylic blur.
            let mut started_proxy = false;
            if let Some(ref start) = move_start {
              let has_acrylic_backdrop =
                window.native().has_acrylic_backdrop();
              if should_use_proxy_move(
                is_visible,
                start.animate_size,
                has_acrylic_backdrop,
              ) {
                let native_clone = window.native().clone();
                let restore_opacity = if was_pre_hidden {
                  Some(None)
                } else {
                  native_clone.layered_alpha_state()
                };
                if let Some(restore_opacity) = restore_opacity {
                  let shadow_borders =
                    window.native_properties().shadow_borders;
                  let from_visible =
                    interrupted_proxy_rect.clone().unwrap_or_else(|| {
                      outer_to_visible_rect(&start.from, &shadow_borders)
                    });
                  let to_visible =
                    outer_to_visible_rect(&rect, &shadow_borders);
                  let move_duration = Duration::from_millis(u64::from(
                    start.config.duration_ms,
                  ));
                  let total_duration =
                    if matches!(move_hint, MoveHint::InitialPlacement) {
                      move_duration.max(INITIAL_PLACEMENT_SETTLE_DURATION)
                    } else {
                      move_duration
                    };

                  let border_color = proxy_border_color_with_tacky(
                    window,
                    is_focused,
                    config,
                    tacky_borders_active,
                  );
                  let proxy_stays_cloaked = !start.delay.is_zero()
                    && config.value.general.hide_method
                      == HideMethod::Cloak;

                  started_proxy = animations.start_proxy_move(
                    native_clone.id(),
                    ProxyMoveSpec {
                      native: native_clone,
                      from_visible,
                      to_visible,
                      to_outer: rect.clone(),
                      delay: start.delay,
                      move_duration,
                      total_duration,
                      easing: start.config.easing,
                      top_most: matches!(z_order, WindowZOrder::TopMost),
                      thumb_opacity: restore_opacity.unwrap_or(u8::MAX),
                      restore_opacity,
                      border_color,
                      uncloak_on_start: proxy_stays_cloaked,
                      focus_on_start: proxy_stays_cloaked && is_focused,
                      // Newly managed windows fade and pop in at their
                      // target tile; incoming workspace slides stay fully
                      // opaque.
                      fade_in: matches!(
                        move_hint,
                        MoveHint::InitialPlacement
                      ),
                      started_at: matches!(
                        move_hint,
                        MoveHint::SlideIn(_)
                      )
                      .then_some(slide_started_at)
                      .flatten(),
                      refresh_rate: window_animation_refresh_rate(
                        window, config,
                      ),
                    },
                  );
                  if started_proxy {
                    stays_cloaked = proxy_stays_cloaked;
                  }
                }
              }
            }

            if started_proxy {
              // Real window is invisible behind the DWM overlay: move and
              // resize it once directly to its final frame only when
              // needed.
              if frame_unchanged && !should_restore {
                if !matches!(z_order, WindowZOrder::Normal) {
                  window.native().set_window_pos(
                    z_order,
                    &rect,
                    (swp_flags & !SWP_NOCOPYBITS)
                      | SWP_NOMOVE
                      | SWP_NOSIZE,
                  )?;
                }
              } else {
                window
                  .native()
                  .set_window_pos(z_order, &rect, swp_flags)?;
              }
            } else {
              // Avoid live SetWindowPos reflow for initial placements when
              // proxy acquisition is unavailable; snap straight to target
              // and let the settle guard hold the tile.
              let move_start = move_start.filter(|_| {
                !matches!(move_hint, MoveHint::InitialPlacement)
              });

              let initial_swp_flags = if let Some(start) = &move_start {
                // Avoid wiping client pixels when an animation is
                // starting, and skip a redundant move/resize when starting
                // in place or when size is unchanged.
                let mut flags = swp_flags & !SWP_NOCOPYBITS;
                if start.animate_size {
                  flags |= SWP_NOMOVE | SWP_NOSIZE;
                } else if current_outer.as_ref().is_some_and(|current| {
                  current.width() == rect.width()
                    && current.height() == rect.height()
                }) {
                  flags &= !SWP_FRAMECHANGED;
                  flags |= SWP_NOSIZE;
                }
                flags
              } else {
                swp_flags
              };

              window.native().set_window_pos(
                z_order,
                move_start.as_ref().map_or(&rect, |start| &start.from),
                initial_swp_flags,
              )?;

              if was_pre_hidden {
                wm_platform::restore_pre_hidden_opacity(
                  window.native().id(),
                );
              }

              let has_move_animation = move_start.is_some();
              if let Some(move_start) = move_start {
                let move_config = move_start.config;

                // A window that waits before moving (e.g. a staggered
                // slide) stays hidden until it starts.
                stays_cloaked = !move_start.delay.is_zero()
                  && config.value.general.hide_method == HideMethod::Cloak;

                let started_at =
                  if matches!(move_hint, MoveHint::SlideIn(_)) {
                    slide_started_at.unwrap_or_else(Instant::now)
                  } else {
                    Instant::now()
                  };
                animations.start_at(
                  window.native().id(),
                  AnimationKind::Move,
                  started_at,
                  Duration::from_millis(u64::from(
                    move_config.duration_ms,
                  )),
                  move_config.easing,
                  window_animation_refresh_rate(window, config),
                  move_animation_steps(
                    window.native().clone(),
                    move_start.from,
                    rect.clone(),
                    move_start.animate_size,
                    move_start.delay,
                    stays_cloaked,
                    stays_cloaked && is_focused,
                  ),
                );
              } else if window.has_pending_dpi_adjustment() {
                // When there's a mismatch between the DPI of the monitor
                // and the window, the window might be sized incorrectly
                // after the first move. If we set the position twice,
                // inconsistencies after the first move are resolved.
                window
                  .native()
                  .set_window_pos(z_order, &rect, swp_flags)?;

                // The adjustment only applies to this move. Left set, it
                // would keep later moves of the window from being
                // animated.
                window.set_has_pending_dpi_adjustment(false);
              }

              if !has_move_animation
                && !suppress_animations
                && should_settle_initial_placement(
                  is_initial_placement,
                  is_visible,
                  &window.state(),
                )
              {
                animations.start(
                  window.native().id(),
                  AnimationKind::Move,
                  INITIAL_PLACEMENT_SETTLE_DURATION,
                  AnimationEasing::Linear,
                  window_animation_refresh_rate(window, config),
                  settle_placement_steps(
                    window.native().clone(),
                    rect.clone(),
                  ),
                );
              }
            }
          }
        }
      }

      // Set visibility based on the hide method.
      if config.value.general.hide_method == HideMethod::Cloak {
        // A window waiting to slide in is still cloaked from being hidden,
        // and its animation uncloaks it once it starts. Cloaking it here
        // could land after that and hide it again.
        if !stays_cloaked {
          window.native().set_cloaked(!is_visible)?;
        }
      } else if is_visible {
        window.native().show()?;
      } else {
        window.native().hide()?;
      }
    }
  }

  Ok(())
}

/// Maximum duration for popping in a newly managed window at its target
/// tile.
#[cfg(target_os = "windows")]
const INITIAL_PLACEMENT_ANIMATION_MAX_MS: u32 = 140;

/// Initial scale factor for the in-place pop-in animation of newly
/// managed windows (centered on the target tile so they never travel
/// from their OS spawn rect).
#[cfg(target_os = "windows")]
const INITIAL_PLACEMENT_POPIN_SCALE: f32 = 0.94;

/// How long to guard a newly managed window at its target frame against
/// startup self-repositioning.
#[cfg(target_os = "windows")]
const INITIAL_PLACEMENT_SETTLE_DURATION: Duration =
  Duration::from_millis(200);

#[cfg(target_os = "windows")]
fn initial_placement_popin_rect(target: &Rect) -> Rect {
  let width = target.width();
  let height = target.height();
  if width < 4 || height < 4 {
    return target.clone();
  }

  #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
  let inset_x =
    ((width as f32) * (1.0 - INITIAL_PLACEMENT_POPIN_SCALE) * 0.5).round()
      as i32;
  #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
  let inset_y = ((height as f32)
    * (1.0 - INITIAL_PLACEMENT_POPIN_SCALE)
    * 0.5)
    .round() as i32;

  let inset_x = inset_x.max(1).min((width - 1) / 2);
  let inset_y = inset_y.max(1).min((height - 1) / 2);

  Rect::from_ltrb(
    target.left + inset_x,
    target.top + inset_y,
    target.right - inset_x,
    target.bottom - inset_y,
  )
}

#[cfg(target_os = "windows")]
fn should_send_frame_changed(
  frame_unchanged: bool,
  should_restore: bool,
  hide_title_bar_enabled: bool,
) -> bool {
  !frame_unchanged || should_restore || hide_title_bar_enabled
}

#[cfg(target_os = "windows")]
#[allow(clippy::fn_params_excessive_bools)]
fn should_skip_borderless_reposition(
  is_non_maximized_fs: bool,
  should_restore: bool,
  is_borderless_fs: bool,
  outer_matches_monitor: bool,
) -> bool {
  !should_restore
    && is_non_maximized_fs
    && is_borderless_fs
    && outer_matches_monitor
}

/// Returns whether a move animation should use a GPU-composited DWM
/// thumbnail proxy overlay.
///
/// Uses a proxy for all visible animations except position-only slides
/// of Acrylic windows (since `DwmRegisterThumbnail` bypasses Windows 11
/// Acrylic backdrop blur).
#[cfg(target_os = "windows")]
fn should_use_proxy_move(
  is_visible: bool,
  animate_size: bool,
  has_acrylic_backdrop: bool,
) -> bool {
  is_visible && (animate_size || !has_acrylic_backdrop)
}

/// Converts an outer window rect (including invisible shadow borders) to
/// its visible DWM frame rect.
#[cfg(target_os = "windows")]
fn outer_to_visible_rect(
  outer: &Rect,
  shadow_borders: &RectDelta,
) -> Rect {
  outer.apply_delta(&shadow_borders.inverse(), None)
}

/// Returns whether a newly managed window should run the in-place startup
/// settle guard at its target frame.
#[cfg(target_os = "windows")]
fn should_settle_initial_placement(
  is_initial_placement: bool,
  is_visible: bool,
  state: &WindowState,
) -> bool {
  is_initial_placement
    && is_visible
    && matches!(state, WindowState::Tiling | WindowState::Floating(_))
}

/// How a window being repositioned should move, beyond the default.
// LINT: Move animations are only used on Windows.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
enum MoveHint<'a> {
  /// Animated by `window_move` or `fullscreen` if enabled.
  Default,

  /// Slides in as part of a workspace switch (`workspace_switch`).
  SlideIn(&'a WorkspaceSlide),

  /// Slides and fades out via a proxy overlay before the incoming
  /// workspace slides in (`workspace_switch`).
  SlideOut(&'a WorkspaceSlide),

  /// Smoothly and quickly animates a newly managed window from its OS
  /// spawn frame to its target tile, with a trailing settle guard.
  InitialPlacement,

  /// Positioned instantly, without a move animation.
  Instant,
}

/// Where a window's move animation starts.
#[cfg(target_os = "windows")]
#[derive(Debug)]
struct MoveAnimationStart {
  /// Outer frame to start from.
  from: Rect,

  /// Whether the size is animated along with the position.
  animate_size: bool,

  /// Config of the animation (duration and easing).
  config: MoveAnimationConfig,

  /// How long the window waits at `from` before it starts moving.
  delay: Duration,
}

/// Gets where a window's move animation should start, or `None` if the
/// move shouldn't be animated.
///
/// Size changes animate all four edges from the window's current frame so
/// tiles expand and shrink smoothly (e.g. when a sibling is closed, added,
/// floated, minimized, or resized). Position-only changes skip per-frame
/// resizing. Entering or leaving fullscreen uses the `fullscreen` config.
/// `move_hint` can make windows of a newly displayed workspace slide in
/// (`workspace_switch`), or skip animating.
#[cfg(target_os = "windows")]
fn move_animation_start(
  window: &WindowContainer,
  target: &Rect,
  should_restore: bool,
  move_hint: MoveHint,
  config: &UserConfig,
) -> Option<MoveAnimationStart> {
  let animations_config = &config.value.animations;

  // Windows being restored, dragged or moved between monitors with
  // different DPIs are positioned right away.
  let is_positionable = !should_restore
    && window.active_drag().is_none()
    && !window.has_pending_dpi_adjustment();

  match move_hint {
    MoveHint::Instant | MoveHint::SlideOut(_) => return None,
    MoveHint::SlideIn(workspace_slide) => {
      return is_positionable
        .then(|| slide_in_start(window, target, workspace_slide, config))
        .flatten();
    }
    MoveHint::InitialPlacement => {
      if !is_positionable
        || !matches!(
          window.state(),
          WindowState::Tiling | WindowState::Floating(_)
        )
      {
        return None;
      }

      return plan_initial_placement_animation(
        target,
        &animations_config.window_move,
      );
    }
    MoveHint::Default => {}
  }

  let is_fullscreen = matches!(
    window.state(),
    WindowState::Fullscreen(fullscreen) if !fullscreen.maximized
  );

  let workspace_rect = window
    .workspace()
    .and_then(|workspace| workspace.max_workspace_rect().ok());
  let visible_frame = window.native().frame().ok();
  if is_window_leaving_fullscreen(
    is_fullscreen,
    window.has_marked_fullscreen(),
    window.prev_state().as_ref(),
    visible_frame.as_ref(),
    workspace_rect.as_ref(),
  ) {
    return None;
  }

  // Only animate windows that are already shown, since windows being
  // shown are positioned right away. Maximized windows use the OS
  // animation.
  let is_animatable = (animations_config.window_move.enabled
    || animations_config.fullscreen.enabled)
    && is_positionable
    && matches!(window.display_state(), DisplayState::Shown)
    && (is_fullscreen
      || matches!(
        window.state(),
        WindowState::Tiling | WindowState::Floating(_)
      ));

  if !is_animatable {
    return None;
  }

  // Same coordinate space as `target`, which includes shadow borders.
  let current = window.native().frame_with_shadows().ok()?;

  plan_move_animation(
    &current,
    target,
    is_fullscreen,
    &animations_config.window_move,
    &animations_config.fullscreen,
  )
}

/// Returns whether a window is currently leaving fullscreen and should
/// skip move/proxy animations.
///
/// Checks `has_marked_fullscreen` for active non-maximized/borderless
/// fullscreen windows, and uses `frame.inset(1).contains_rect(ws_rect)` so
/// a solo tiling window with a stale `prev_state` of `Fullscreen` still
/// animates normally.
#[cfg(target_os = "windows")]
fn is_window_leaving_fullscreen(
  is_fullscreen: bool,
  has_marked_fullscreen: bool,
  prev_state: Option<&WindowState>,
  frame: Option<&Rect>,
  workspace_rect: Option<&Rect>,
) -> bool {
  if is_fullscreen {
    return false;
  }

  if has_marked_fullscreen {
    return true;
  }

  matches!(prev_state, Some(WindowState::Fullscreen(_)))
    && frame.zip(workspace_rect).is_some_and(|(frame, ws_rect)| {
      frame.inset(1).contains_rect(ws_rect)
    })
}

/// Plans an in-place pop-in animation centered on `target` for a newly
/// managed window so it never visibly glides from its OS spawn position.
#[cfg(target_os = "windows")]
fn plan_initial_placement_animation(
  target: &Rect,
  window_move: &MoveAnimationConfig,
) -> Option<MoveAnimationStart> {
  if !window_move.enabled || window_move.duration_ms == 0 {
    return None;
  }

  let from = initial_placement_popin_rect(target);
  if from == *target {
    return None;
  }

  Some(MoveAnimationStart {
    from,
    animate_size: true,
    config: MoveAnimationConfig {
      duration_ms: window_move
        .duration_ms
        .min(INITIAL_PLACEMENT_ANIMATION_MAX_MS),
      ..window_move.clone()
    },
    delay: Duration::ZERO,
  })
}

/// Decides whether and how to animate a default move/resize from `current`
/// to `target`.
#[cfg(target_os = "windows")]
fn plan_move_animation(
  current: &Rect,
  target: &Rect,
  is_fullscreen_transition: bool,
  window_move: &MoveAnimationConfig,
  fullscreen: &MoveAnimationConfig,
) -> Option<MoveAnimationStart> {
  if current == target {
    return None;
  }

  let is_size_change = current.width() != target.width()
    || current.height() != target.height();

  // Entering or leaving fullscreen is animated by the `fullscreen` config
  // only, so that it happens instantly when that animation is off.
  if is_fullscreen_transition && is_size_change {
    return fullscreen.enabled.then(|| MoveAnimationStart {
      from: current.clone(),
      animate_size: true,
      config: fullscreen.clone(),
      delay: Duration::ZERO,
    });
  }

  if !window_move.enabled {
    return None;
  }

  Some(MoveAnimationStart {
    from: current.clone(),
    animate_size: is_size_change,
    config: window_move.clone(),
    delay: Duration::ZERO,
  })
}

/// Gets where a window of a newly displayed workspace starts sliding in
/// from (`workspace_switch`), or `None` if it doesn't slide in.
///
/// Every window slides into its own target frame, so the windows end up
/// exactly where the layout places them.
#[cfg(target_os = "windows")]
fn slide_in_start(
  window: &WindowContainer,
  target: &Rect,
  workspace_slide: &WorkspaceSlide,
  config: &UserConfig,
) -> Option<MoveAnimationStart> {
  let switch_config = &config.value.animations.workspace_switch;
  let hide_method = &config.value.general.hide_method;

  // With `HideMethod::PlaceInCorner`, a window only counts as shown once a
  // move event places it outside the corner, and the events of its own
  // animation are ignored.
  let is_slidable = switch_config.enabled
    && *hide_method != HideMethod::PlaceInCorner
    && matches!(
      window.state(),
      WindowState::Tiling | WindowState::Floating(_)
    );

  if !is_slidable {
    return None;
  }

  let workspace_rect = window.workspace()?.max_workspace_rect().ok()?;

  let stagger =
    Duration::from_millis(u64::from(switch_config.accordion_stagger_ms));

  let accordion_slide = accordion_slide(window, stagger);

  let side = accordion_slide
    .as_ref()
    .and_then(|accordion_slide| accordion_slide.side)
    .unwrap_or_else(|| workspace_slide.side());

  let (out_duration, in_duration) =
    workspace_slide.split_durations(switch_config.duration_ms);

  // A window waiting for its turn (or for Phase 1 outgoing exit) is kept
  // cloaked, which only works with `HideMethod::Cloak`. Otherwise it
  // would sit visibly at its start frame, so it slides in immediately.
  let accordion_delay =
    accordion_slide.map_or(Duration::ZERO, |slide| slide.delay);
  let delay = if *hide_method == HideMethod::Cloak {
    out_duration + accordion_delay
  } else {
    Duration::ZERO
  };

  let mut slide_config = switch_config.slide();
  if *hide_method == HideMethod::Cloak {
    slide_config.duration_ms = u32::try_from(in_duration.as_millis())
      .unwrap_or(switch_config.duration_ms);
  }

  Some(MoveAnimationStart {
    from: slide_start_frame(
      target,
      side,
      workspace_rect.width(),
      workspace_rect.height(),
    ),
    animate_size: false,
    config: slide_config,
    delay,
  })
}

/// Most stagger steps that an accordion's windows take to slide in. In a
/// larger accordion, the windows are spread over this many steps (closer
/// together), so that it doesn't take long to settle.
#[cfg(target_os = "windows")]
const MAX_ACCORDION_SLIDE_STEPS: u32 = 3;

/// How a window of an accordion slides in on a workspace switch.
#[cfg(target_os = "windows")]
struct AccordionSlide {
  /// Side to slide in from, or `None` for the focused window, which
  /// slides in from the side of the switch.
  side: Option<SlideSide>,

  /// How long to wait before sliding in.
  delay: Duration,
}

/// Gets how a window of an accordion slides in on a workspace switch, or
/// `None` if the window isn't in an accordion.
///
/// The windows slide in one at a time, `stagger` apart
/// (`accordion_stagger_ms`). The focused window goes first, so that it's
/// in place right away, then the others outward from it (see
/// `accordion_slide_order`), each from its own side of the focused
/// window: the windows before it come in from the left (or top) and the
/// ones after it from the right (or bottom).
#[cfg(target_os = "windows")]
fn accordion_slide(
  window: &WindowContainer,
  stagger: Duration,
) -> Option<AccordionSlide> {
  let accordion = window
    .direction_container()
    .filter(|parent| parent.tiling_layout() == TilingLayout::Accordion)?;

  let children = accordion.tiling_children().collect::<Vec<_>>();

  let position_of =
    |id: Uuid| children.iter().position(|child| child.id() == id);

  // Positions of the children, most recently focused first.
  let focus_order = accordion
    .child_focus_order()
    .filter_map(|child| position_of(child.id()))
    .collect::<Vec<_>>();

  let position = position_of(window.id())?;
  let focused_position = *focus_order.first()?;

  let is_horizontal =
    accordion.tiling_direction() == TilingDirection::Horizontal;

  let side = match position.cmp(&focused_position) {
    std::cmp::Ordering::Less if is_horizontal => Some(SlideSide::Left),
    std::cmp::Ordering::Less => Some(SlideSide::Top),
    std::cmp::Ordering::Greater if is_horizontal => Some(SlideSide::Right),
    std::cmp::Ordering::Greater => Some(SlideSide::Bottom),
    std::cmp::Ordering::Equal => None,
  };

  let slide_order = accordion_slide_order(&focus_order);
  let turn = slide_order.iter().position(|pos| *pos == position)?;

  Some(AccordionSlide {
    side,
    delay: accordion_slide_step(stagger, slide_order.len())
      * u32::try_from(turn).unwrap_or(u32::MAX),
  })
}

/// Gets the order that an accordion's children slide in, as their
/// positions, from their positions in focus order (most recently focused
/// first).
///
/// The focused child goes first, then the others by distance from it.
/// Children at the same distance (one on each side) go in focus order, so
/// that no two slide in together.
#[cfg(target_os = "windows")]
fn accordion_slide_order(focus_order: &[usize]) -> Vec<usize> {
  let Some(&focused_position) = focus_order.first() else {
    return Vec::new();
  };

  let mut order = focus_order.to_vec();

  // Stable, so children at the same distance keep their focus order.
  order.sort_by_key(|position| position.abs_diff(focused_position));
  order
}

/// Gets the time between an accordion's children starting to slide in.
///
/// That's `stagger`, unless the accordion has more children than fit in
/// `MAX_ACCORDION_SLIDE_STEPS` steps, in which case they're spread evenly
/// over those steps.
#[cfg(target_os = "windows")]
fn accordion_slide_step(
  stagger: Duration,
  child_count: usize,
) -> Duration {
  let steps =
    u32::try_from(child_count.saturating_sub(1)).unwrap_or(u32::MAX);

  if steps <= MAX_ACCORDION_SLIDE_STEPS {
    stagger
  } else {
    stagger * MAX_ACCORDION_SLIDE_STEPS / steps
  }
}

fn jump_cursor(
  focused_container: Container,
  state: &WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let cursor_jump = &config.value.general.cursor_jump;

  let jump_target = match cursor_jump.trigger {
    CursorJumpTrigger::WindowFocus => Some(focused_container),
    CursorJumpTrigger::MonitorFocus => {
      let target_monitor =
        focused_container.monitor().context("No monitor.")?;

      let cursor_monitor = state
        .dispatcher
        .cursor_position()
        .ok()
        .and_then(|pos| state.monitor_at_point(&pos));

      // Jump to the target monitor if the cursor is not already on it.
      cursor_monitor
        .filter(|monitor| monitor.id() != target_monitor.id())
        .map(|_| target_monitor.into())
    }
  };

  if let Some(jump_target) = jump_target {
    let center = jump_target.to_rect()?.center_point();

    if let Err(err) = state.dispatcher.set_cursor_position(&center) {
      tracing::warn!("Failed to set cursor position: {}", err);
    }
  }

  Ok(())
}

/// Window effects that a running animation sets, and that therefore
/// shouldn't be applied directly.
#[derive(Clone, Copy, Debug, Default)]
// LINT: The effects are only animated on Windows.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct AnimatedEffects {
  border: bool,
  transparency: bool,
}

/// Returns whether focus transitions should smoothly fade transparency
/// between `focused_window` and `other_windows`.
#[cfg(target_os = "windows")]
#[allow(clippy::needless_pass_by_value)]
fn should_animate_transparency_transition(
  display_state: DisplayState,
  window_state: &WindowState,
  is_fullscreen_or_borderless: bool,
  is_transitioning_from_fullscreen: bool,
  config: &UserConfig,
) -> bool {
  let window_focus = &config.value.animations.window_focus;

  window_focus.enabled
    && window_focus.effects.contains(&FocusAnimationEffect::Fade)
    && display_state == DisplayState::Shown
    && !matches!(window_state, WindowState::Minimized)
    && !is_fullscreen_or_borderless
    && !is_transitioning_from_fullscreen
    && has_transparency_focus_delta(&config.value.window_effects)
}

/// Applies unfocused window effects, smoothly fading out transparency when
/// focus just moved away from this window.
#[allow(clippy::too_many_lines)]
fn apply_unfocused_window_effects(
  window: &WindowContainer,
  // LINT: `was_previously_focused` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  was_previously_focused: bool,
  force_all_effects: bool,
  is_transitioning_from_fullscreen: bool,
  state: &mut WmState,
  config: &UserConfig,
) {
  #[cfg(target_os = "windows")]
  if !is_transitioning_from_fullscreen
    && sync_proxy_transparency(
      window,
      false,
      &mut state.animations,
      config,
    )
  {
    return;
  }

  #[cfg(target_os = "windows")]
  if state
    .animations
    .has_deferred_cloak_exit(window.native().id())
  {
    let target_alpha = desired_transparency_alpha(
      window,
      &config.value.window_effects.other_windows,
    );
    let deferred_border =
      (config.value.window_effects.focused_window.border.enabled
        || config.value.window_effects.other_windows.border.enabled)
        .then(|| {
          config
            .value
            .window_effects
            .other_windows
            .border
            .enabled
            .then(|| {
              config
                .value
                .window_effects
                .other_windows
                .border
                .color
                .clone()
            })
        });
    if state.animations.defer_proxy_exit_unfocus(
      window.native().id(),
      target_alpha,
      deferred_border,
    ) {
      window.set_has_applied_transparency(target_alpha.is_some());
      return;
    }
  }

  #[cfg(target_os = "windows")]
  if was_previously_focused
    && should_animate_transparency_transition(
      window.display_state(),
      &window.state(),
      is_fullscreen_or_borderless(window),
      is_transitioning_from_fullscreen,
      config,
    )
  {
    let animation = transparency_transition_animation(
      &window.native(),
      &config.value.window_effects,
      false,
      None,
    );

    if let Some(animation) = animation {
      let window_focus = &config.value.animations.window_focus;

      window.set_has_applied_transparency(
        config
          .value
          .window_effects
          .other_windows
          .transparency
          .enabled,
      );

      apply_window_effects(
        window,
        false,
        AnimatedEffects {
          border: false,
          transparency: true,
        },
        force_all_effects,
        is_transitioning_from_fullscreen,
        &mut state.animations,
        config,
      );

      state.animations.start(
        window.native().id(),
        AnimationKind::Focus,
        Duration::from_millis(u64::from(window_focus.duration_ms)),
        window_focus.easing,
        window_animation_refresh_rate(window, config),
        animation.steps,
      );

      return;
    }
  }

  apply_window_effects(
    window,
    false,
    AnimatedEffects::default(),
    force_all_effects,
    is_transitioning_from_fullscreen,
    &mut state.animations,
    config,
  );
}

/// Applies focus effects to the focused window, animating them if focus
/// has moved to it and a focus animation is configured.
#[allow(clippy::too_many_lines)]
fn apply_focused_window_effects(
  window: &WindowContainer,
  // LINT: `has_focus_changed` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  has_focus_changed: bool,
  force_all_effects: bool,
  is_transitioning_from_fullscreen: bool,
  state: &mut WmState,
  config: &UserConfig,
) {
  #[cfg(target_os = "windows")]
  if !is_transitioning_from_fullscreen
    && sync_proxy_transparency(window, true, &mut state.animations, config)
  {
    return;
  }

  #[cfg(target_os = "windows")]
  if has_focus_changed && !is_transitioning_from_fullscreen {
    let accordion_config = &config.value.animations.accordion_focus;
    let is_accordion_fade = accordion_config.enabled
      && accordion_config.style == AccordionFocusStyle::Fade
      && accordion_switch(window, state.prev_effects_window.as_ref())
        .is_some();

    if !is_accordion_fade
      && should_animate_transparency_transition(
        window.display_state(),
        &window.state(),
        is_fullscreen_or_borderless(window),
        is_transitioning_from_fullscreen,
        config,
      )
    {
      let animation = transparency_transition_animation(
        &window.native(),
        &config.value.window_effects,
        true,
        Some(&config.value.animations.window_focus),
      );

      if let Some(animation) = animation {
        let window_focus = &config.value.animations.window_focus;
        let animated_effects = AnimatedEffects {
          border: animation.animates_border,
          transparency: animation.animates_transparency,
        };

        if animation.animates_transparency {
          window.set_has_applied_transparency(
            config
              .value
              .window_effects
              .focused_window
              .transparency
              .enabled,
          );
        }

        apply_window_effects(
          window,
          true,
          animated_effects,
          force_all_effects,
          is_transitioning_from_fullscreen,
          &mut state.animations,
          config,
        );

        state.animations.start(
          window.native().id(),
          AnimationKind::Focus,
          Duration::from_millis(u64::from(window_focus.duration_ms)),
          window_focus.easing,
          window_animation_refresh_rate(window, config),
          animation.steps,
        );

        return;
      }
    }

    let animation_config = focus_animation_config(
      window,
      state.prev_effects_window.as_ref(),
      config,
    );

    if let Some((animation_config, animation)) =
      animation_config.and_then(|animation_config| {
        focus_animation_for(window, &animation_config, config)
          .map(|animation| (animation_config, animation))
      })
    {
      let animated_effects = AnimatedEffects {
        border: animation.animates_border,
        transparency: animation.animates_transparency,
      };

      if animation.animates_transparency {
        window.set_has_applied_transparency(true);
      }

      apply_window_effects(
        window,
        true,
        animated_effects,
        force_all_effects,
        is_transitioning_from_fullscreen,
        &mut state.animations,
        config,
      );

      state.animations.start(
        window.native().id(),
        AnimationKind::Focus,
        Duration::from_millis(u64::from(animation_config.duration_ms)),
        animation_config.easing,
        window_animation_refresh_rate(window, config),
        animation.steps,
      );

      return;
    }
  }

  apply_window_effects(
    window,
    true,
    AnimatedEffects::default(),
    force_all_effects,
    is_transitioning_from_fullscreen,
    &mut state.animations,
    config,
  );
}

/// Gets the focus animation config for a window that just gained focus,
/// or `None` if no focus animation is enabled for it.
///
/// Focus switches within an accordion use the `accordion_focus` fade when
/// its style is `fade`. Its timing and start opacity replace those of
/// `window_focus`, whose `glow` effect still applies if enabled. Other
/// tiling windows were already visible, so they never fade.
#[cfg(target_os = "windows")]
fn focus_animation_config(
  window: &WindowContainer,
  prev_window: Option<&WindowContainer>,
  config: &UserConfig,
) -> Option<WindowFocusAnimationConfig> {
  let animations_config = &config.value.animations;
  let accordion_config = &animations_config.accordion_focus;
  let window_focus = &animations_config.window_focus;

  let is_accordion_fade = accordion_config.enabled
    && accordion_config.style == AccordionFocusStyle::Fade
    && accordion_switch(window, prev_window).is_some();

  if !is_accordion_fade {
    if !window_focus.enabled {
      return None;
    }

    // A tiling window outside an accordion switch was visible before it
    // gained focus, so fading it in would only make it flicker.
    let effects = window_focus
      .effects
      .iter()
      .filter(|effect| {
        **effect != FocusAnimationEffect::Fade
          || !matches!(window, WindowContainer::TilingWindow(_))
      })
      .copied()
      .collect::<Vec<_>>();

    return (!effects.is_empty()).then(|| WindowFocusAnimationConfig {
      effects,
      ..window_focus.clone()
    });
  }

  let mut effects = vec![FocusAnimationEffect::Fade];

  if window_focus.enabled
    && window_focus.effects.contains(&FocusAnimationEffect::Glow)
  {
    effects.push(FocusAnimationEffect::Glow);
  }

  Some(WindowFocusAnimationConfig {
    enabled: true,
    effects,
    duration_ms: accordion_config.duration_ms,
    easing: accordion_config.easing,
    fade_from: accordion_config.fade_from.clone(),
    glow_color: window_focus.glow_color.clone(),
  })
}

/// Builds the focus animation for a window that just gained focus, or
/// returns `None` if it shouldn't be animated.
///
/// Only windows that were already shown are animated.
#[cfg(target_os = "windows")]
fn focus_animation_for(
  window: &WindowContainer,
  animation_config: &WindowFocusAnimationConfig,
  config: &UserConfig,
) -> Option<FocusAnimation> {
  // Only fade windows that were already visible. A window that is being
  // shown (e.g. by a workspace switch, which hides the previous
  // workspace's windows instantly) would otherwise reveal the desktop
  // behind it while it fades in.
  if window.display_state() != DisplayState::Shown
    || matches!(window.state(), WindowState::Minimized)
  {
    return None;
  }

  // Never fade fullscreen or borderless fullscreen windows, since fading
  // adds `WS_EX_LAYERED` transparency.
  let filtered_config = if is_fullscreen_or_borderless(window) {
    let effects = animation_config
      .effects
      .iter()
      .filter(|effect| **effect != FocusAnimationEffect::Fade)
      .copied()
      .collect::<Vec<_>>();

    if effects.is_empty() {
      return None;
    }

    WindowFocusAnimationConfig {
      effects,
      ..animation_config.clone()
    }
  } else {
    animation_config.clone()
  };

  focus_animation(
    &window.native(),
    &filtered_config,
    &config.value.window_effects,
  )
}

fn apply_window_effects(
  // LINT: `window` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  window: &WindowContainer,
  is_focused: bool,
  // LINT: `animated_effects` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  animated_effects: AnimatedEffects,
  // LINT: `force_all_effects` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  force_all_effects: bool,
  // LINT: `is_transitioning_from_fullscreen` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  is_transitioning_from_fullscreen: bool,
  // LINT: `animations` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  animations: &mut WindowAnimations,
  config: &UserConfig,
) {
  // Finish any focus animation first, so that it can't overwrite the
  // effects applied below.
  #[cfg(target_os = "windows")]
  animations.cancel(window.native().id(), AnimationKind::Focus);

  let window_effects = &config.value.window_effects;

  // LINT: `effect_config` is only used on Windows.
  #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
  let effect_config = if is_focused {
    &window_effects.focused_window
  } else {
    &window_effects.other_windows
  };

  // Skip if both focused + non-focused window effects are disabled.
  #[cfg(target_os = "windows")]
  if (window_effects.focused_window.border.enabled
    || window_effects.other_windows.border.enabled)
    && !animated_effects.border
  {
    apply_border_effect(window, effect_config);
  }

  #[cfg(target_os = "windows")]
  if window_effects.focused_window.hide_title_bar.enabled
    || window_effects.other_windows.hide_title_bar.enabled
  {
    apply_hide_title_bar_effect(window, effect_config);
  }

  #[cfg(target_os = "windows")]
  if window_effects.focused_window.corner_style.enabled
    || window_effects.other_windows.corner_style.enabled
  {
    let focused_corner =
      if window_effects.focused_window.corner_style.enabled {
        &window_effects.focused_window.corner_style.style
      } else {
        &CornerStyle::Default
      };
    let other_corner = if window_effects.other_windows.corner_style.enabled
    {
      &window_effects.other_windows.corner_style.style
    } else {
      &CornerStyle::Default
    };
    let is_fs = is_fullscreen_or_borderless(window);
    let skip_unchanged_corner = !is_fs
      && !force_all_effects
      && focused_corner == other_corner
      && window.display_state() == DisplayState::Shown
      && window.has_applied_corner_style();
    if !skip_unchanged_corner {
      apply_corner_effect(window, is_fs, effect_config);
    }
  }

  #[cfg(target_os = "windows")]
  if (window_effects.focused_window.transparency.enabled
    || window_effects.other_windows.transparency.enabled)
    && !animated_effects.transparency
  {
    apply_transparency_effect(
      window,
      effect_config,
      is_transitioning_from_fullscreen,
      animations,
    );
  }
}

#[cfg(target_os = "windows")]
fn apply_border_effect(
  window: &WindowContainer,
  effect_config: &WindowEffectConfig,
) {
  let border_color = if effect_config.border.enabled {
    Some(&effect_config.border.color)
  } else {
    None
  };

  _ = window.native().set_border_color(border_color);

  let native = window.native().clone();
  let border_color = border_color.cloned();

  // Re-apply border color after a short delay to better handle
  // windows that change it themselves.
  tokio::task::spawn(async move {
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    _ = native.set_border_color(border_color.as_ref());
  });
}

#[cfg(target_os = "windows")]
fn apply_hide_title_bar_effect(
  window: &WindowContainer,
  effect_config: &WindowEffectConfig,
) {
  _ = window
    .native()
    .set_title_bar_visibility(!effect_config.hide_title_bar.enabled);
}

#[cfg(target_os = "windows")]
#[derive(Clone, Debug, Eq, PartialEq)]
enum CornerAction {
  Skip,
  Apply(CornerStyle),
}

#[cfg(target_os = "windows")]
fn resolve_corner_action(
  is_fullscreen_or_borderless: bool,
  effect_config: &WindowEffectConfig,
  has_applied_corner_style: bool,
) -> CornerAction {
  if is_fullscreen_or_borderless {
    if has_applied_corner_style {
      CornerAction::Apply(CornerStyle::Square)
    } else {
      CornerAction::Skip
    }
  } else if effect_config.corner_style.enabled {
    CornerAction::Apply(effect_config.corner_style.style.clone())
  } else if has_applied_corner_style {
    CornerAction::Apply(CornerStyle::Default)
  } else {
    CornerAction::Skip
  }
}

#[cfg(target_os = "windows")]
fn apply_corner_effect(
  window: &WindowContainer,
  is_fullscreen_or_borderless: bool,
  effect_config: &WindowEffectConfig,
) {
  match resolve_corner_action(
    is_fullscreen_or_borderless,
    effect_config,
    window.has_applied_corner_style(),
  ) {
    CornerAction::Skip => {}
    CornerAction::Apply(corner_style) => {
      _ = window.native().set_corner_style(&corner_style);
      window.set_has_applied_corner_style(matches!(
        corner_style,
        CornerStyle::Rounded | CornerStyle::SmallRounded
      ));
    }
  }
}

/// Returns whether a window outer frame and style match a borderless
/// fullscreen window on `monitor_rect` (mirrors the AHK taskbar fix).
#[cfg(target_os = "windows")]
pub fn is_borderless_fullscreen_frame(
  frame: &Rect,
  monitor_rect: &Rect,
  has_caption: bool,
) -> bool {
  const TOLERANCE_PX: i32 = 5;

  if has_caption || frame.width() < 500 || frame.height() < 400 {
    return false;
  }

  (frame.x() - monitor_rect.x()).abs() <= TOLERANCE_PX
    && (frame.y() - monitor_rect.y()).abs() <= TOLERANCE_PX
    && (frame.width() - monitor_rect.width()).abs() <= TOLERANCE_PX
    && (frame.height() - monitor_rect.height()).abs() <= TOLERANCE_PX
}

/// Returns whether a native Windows window is currently borderless
/// fullscreen on `monitor_rect`.
#[cfg(target_os = "windows")]
pub fn is_native_borderless_fullscreen(
  native: &NativeWindow,
  monitor_rect: &Rect,
) -> bool {
  let Ok(frame) = native.frame_with_shadows() else {
    return false;
  };
  let has_caption = native.has_window_style(WS_CAPTION);
  is_borderless_fullscreen_frame(&frame, monitor_rect, has_caption)
}

#[cfg(target_os = "windows")]
const FULLSCREEN_CONFIRM_COOLDOWN: Duration = Duration::from_millis(150);

#[cfg(target_os = "windows")]
static FULLSCREEN_CONFIRM_STATE: OnceLock<
  Mutex<HashMap<WindowId, (u64, Instant)>>,
> = OnceLock::new();

#[cfg(target_os = "windows")]
fn should_trigger_fullscreen_confirm(
  last_confirmed: Option<Instant>,
  now: Instant,
  cooldown: Duration,
) -> bool {
  last_confirmed
    .is_none_or(|last| now.saturating_duration_since(last) >= cooldown)
}

/// Marks a fullscreen or borderless fullscreen window with the Windows
/// taskbar immediately, then re-confirms once after `100ms` without
/// continuous polling so the taskbar stays behind it without overlapping
/// COM call storms on focus/workspace transitions.
#[cfg(target_os = "windows")]
pub fn confirm_fullscreen_taskbar(
  native: NativeWindow,
  monitor_rect: Option<Rect>,
  is_explicit_fullscreen: bool,
) {
  let window_id = native.id();
  let generation = {
    let map =
      FULLSCREEN_CONFIRM_STATE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = Instant::now();
    let entry = guard.entry(window_id).or_insert((0, now));
    let last_confirmed = (entry.0 != 0).then_some(entry.1);
    if !should_trigger_fullscreen_confirm(
      last_confirmed,
      now,
      FULLSCREEN_CONFIRM_COOLDOWN,
    ) {
      return;
    }
    entry.0 = entry.0.wrapping_add(1).max(1);
    entry.1 = now;
    entry.0
  };

  if let Err(err) = native.mark_fullscreen(true) {
    tracing::warn!("Failed to mark window as fullscreen: {err}");
  }

  tokio::spawn(async move {
    tokio::time::sleep(Duration::from_millis(100)).await;

    let still_current =
      FULLSCREEN_CONFIRM_STATE.get().is_some_and(|map| {
        map
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner)
          .get(&window_id)
          .is_some_and(|(current_gen, _)| *current_gen == generation)
      });
    if !still_current || !native.is_valid() || !native.is_foreground() {
      return;
    }

    if !is_explicit_fullscreen
      && !monitor_rect
        .as_ref()
        .is_some_and(|mr| is_native_borderless_fullscreen(&native, mr))
    {
      return;
    }

    _ = native.mark_fullscreen(true);
  });
}

/// Returns whether transparency should be skipped for a window with the
/// given state, visible frame, and monitor bounds.
///
/// Matches explicit fullscreen states as well as borderless fullscreen
/// windows that cover the full monitor area.
#[cfg(target_os = "windows")]
fn should_skip_transparency(
  state: &WindowState,
  frame: Option<&Rect>,
  monitor_rect: Option<&Rect>,
) -> bool {
  if matches!(state, WindowState::Fullscreen(_)) {
    return true;
  }

  if let (Some(frame), Some(monitor_rect)) = (frame, monitor_rect) {
    if frame.contains_rect(&monitor_rect.inset(1)) {
      return true;
    }
  }

  false
}

#[cfg(target_os = "windows")]
pub(crate) fn is_fullscreen_or_borderless(
  window: &WindowContainer,
) -> bool {
  let monitor_rect = window.monitor().and_then(|m| m.to_rect().ok());
  if monitor_rect.as_ref().is_some_and(|mr| {
    is_native_borderless_fullscreen(&window.native(), mr)
  }) {
    return true;
  }
  let frame = window.native().frame().ok();
  should_skip_transparency(
    &window.state(),
    frame.as_ref(),
    monitor_rect.as_ref(),
  )
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn is_fullscreen_or_borderless(
  window: &WindowContainer,
) -> bool {
  matches!(window.state(), WindowState::Fullscreen(_))
}

/// Returns whether `workspace` contains a visible explicit or borderless
/// fullscreen window.
pub(crate) fn workspace_has_active_fullscreen(
  workspace: &crate::models::Workspace,
) -> bool {
  workspace
    .descendants()
    .filter_map(|container| container.as_window_container().ok())
    .any(|window| {
      matches!(
        window.display_state(),
        DisplayState::Shown | DisplayState::Showing
      ) && is_fullscreen_or_borderless(&window)
    })
}

/// Returns whether `workspace` contains any non-minimized explicit or
/// borderless fullscreen window (including when the workspace is hidden).
pub(crate) fn workspace_has_fullscreen(
  workspace: &crate::models::Workspace,
) -> bool {
  workspace
    .descendants()
    .filter_map(|container| container.as_window_container().ok())
    .any(|window| {
      !matches!(window.state(), WindowState::Minimized)
        && is_fullscreen_or_borderless(&window)
    })
}

#[cfg(target_os = "windows")]
fn desired_transparency_alpha(
  window: &WindowContainer,
  effect_config: &WindowEffectConfig,
) -> Option<u8> {
  if is_fullscreen_or_borderless(window)
    || !effect_config.transparency.enabled
  {
    None
  } else {
    Some(effect_config.transparency.opacity.to_alpha())
  }
}

#[cfg(target_os = "windows")]
fn resolve_proxy_border_color(
  is_fullscreen_or_borderless: bool,
  effect_config: &WindowEffectConfig,
  tacky_borders_active: bool,
) -> Option<Color> {
  if is_fullscreen_or_borderless {
    return None;
  }
  (effect_config.border.enabled || tacky_borders_active)
    .then(|| effect_config.border.color.clone())
}

#[cfg(target_os = "windows")]
fn proxy_border_color_with_tacky(
  window: &WindowContainer,
  is_focused: bool,
  config: &UserConfig,
  tacky_borders_active: bool,
) -> Option<Color> {
  let effect_config = if is_focused {
    &config.value.window_effects.focused_window
  } else {
    &config.value.window_effects.other_windows
  };
  resolve_proxy_border_color(
    is_fullscreen_or_borderless(window),
    effect_config,
    tacky_borders_active,
  )
}

#[cfg(target_os = "windows")]
fn proxy_border_color(
  window: &WindowContainer,
  is_focused: bool,
  config: &UserConfig,
) -> Option<Color> {
  proxy_border_color_with_tacky(
    window,
    is_focused,
    config,
    has_custom_borders(),
  )
}

/// If `window` has an active or delayed DWM proxy move overlay, updates
/// the proxy's live opacity, border color, and deferred restore alpha
/// instead of mutating the real window's `LWA_ALPHA = 0` or spawning a
/// competing focus animation.
#[cfg(target_os = "windows")]
fn sync_proxy_transparency(
  window: &WindowContainer,
  is_focused: bool,
  animations: &mut WindowAnimations,
  config: &UserConfig,
) -> bool {
  let window_id = window.native().id();
  if !animations.has_proxy_move(window_id) {
    return false;
  }

  let effect_config = if is_focused {
    &config.value.window_effects.focused_window
  } else {
    &config.value.window_effects.other_windows
  };
  let target_alpha = desired_transparency_alpha(window, effect_config);
  let border_color = proxy_border_color(window, is_focused, config);
  if !animations.update_proxy_appearance(
    window_id,
    target_alpha,
    border_color,
  ) {
    return false;
  }

  window.set_has_applied_transparency(target_alpha.is_some());
  apply_window_effects(
    window,
    is_focused,
    AnimatedEffects {
      border: false,
      transparency: true,
    },
    false,
    false,
    animations,
    config,
  );
  true
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TransparencyAction {
  Skip,
  Clear,
  Apply,
}

#[cfg(target_os = "windows")]
#[allow(clippy::fn_params_excessive_bools)]
fn resolve_transparency_action(
  is_fullscreen_or_borderless: bool,
  is_transitioning_from_fullscreen: bool,
  transparency_enabled: bool,
  has_applied_transparency: bool,
) -> TransparencyAction {
  if is_fullscreen_or_borderless || !transparency_enabled {
    if has_applied_transparency {
      TransparencyAction::Clear
    } else {
      TransparencyAction::Skip
    }
  } else if is_transitioning_from_fullscreen {
    TransparencyAction::Skip
  } else {
    TransparencyAction::Apply
  }
}

#[cfg(target_os = "windows")]
fn apply_transparency_effect(
  window: &WindowContainer,
  effect_config: &WindowEffectConfig,
  is_transitioning_from_fullscreen: bool,
  animations: &WindowAnimations,
) {
  let window_id = window.native().id();
  if !is_transitioning_from_fullscreen
    && animations.has_proxy_move(window_id)
  {
    let target_alpha = desired_transparency_alpha(window, effect_config);
    if animations.update_proxy_opacity(window_id, target_alpha) {
      window.set_has_applied_transparency(target_alpha.is_some());
      return;
    }
  }

  if !is_transitioning_from_fullscreen
    && animations.has_deferred_cloak_exit(window_id)
  {
    let target_alpha = desired_transparency_alpha(window, effect_config);
    if animations.defer_proxy_exit_unfocus(window_id, target_alpha, None) {
      window.set_has_applied_transparency(target_alpha.is_some());
      return;
    }
  }

  match resolve_transparency_action(
    is_fullscreen_or_borderless(window),
    is_transitioning_from_fullscreen,
    effect_config.transparency.enabled,
    window.has_applied_transparency(),
  ) {
    TransparencyAction::Clear => {
      _ = window.native().clear_transparency();
      window.set_has_applied_transparency(false);
    }
    TransparencyAction::Apply => {
      _ = window
        .native()
        .set_transparency(&effect_config.transparency.opacity);
      window.set_has_applied_transparency(true);
    }
    TransparencyAction::Skip => {}
  }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
  use std::time::{Duration, Instant};

  use wm_common::{
    AnimationEasing, DisplayState, FloatingStateConfig,
    FullscreenStateConfig, GapsConfig, MoveAnimationConfig, WindowState,
  };
  use wm_platform::{
    CornerStyle, LengthValue, Rect, RectDelta, WindowId, WindowZOrder,
  };

  use super::{
    accordion_slide_order, accordion_slide_step,
    is_borderless_fullscreen_frame, is_window_leaving_fullscreen,
    outer_to_visible_rect, plan_initial_placement_animation,
    plan_move_animation, resolve_corner_action,
    resolve_proxy_border_color, resolve_transparency_action,
    should_animate_transparency_transition,
    should_promote_borderless_fullscreen_on_sync,
    should_send_frame_changed, should_settle_initial_placement,
    should_skip_borderless_reposition, should_skip_transparency,
    should_trigger_fullscreen_confirm, should_use_proxy_move,
    stacked_z_orders, workspace_has_active_fullscreen,
    workspace_has_fullscreen, CornerAction, TransparencyAction,
  };
  use crate::{
    models::{TilingWindow, Workspace},
    traits::WindowGetters,
    user_config::UserConfig,
  };

  /// Bug report: focusing a window beside an accordion placed every
  /// accordion window right after the focused one, the least recently
  /// focused first, so the hidden one flashed on top of the shown one (and
  /// sometimes stayed there).
  #[test]
  fn windows_are_stacked_in_focus_order() {
    let z_orders = stacked_z_orders([
      (WindowId(1), false),
      (WindowId(2), false),
      (WindowId(3), false),
    ]);

    assert_eq!(
      z_orders,
      vec![
        WindowZOrder::Normal,
        WindowZOrder::AfterWindow(WindowId(1)),
        WindowZOrder::AfterWindow(WindowId(2)),
      ]
    );
  }

  #[test]
  fn windows_shown_on_top_are_never_placed_after() {
    let z_orders = stacked_z_orders([
      (WindowId(1), true),
      (WindowId(2), false),
      (WindowId(3), true),
      (WindowId(4), false),
    ]);

    assert_eq!(
      z_orders,
      vec![
        WindowZOrder::Normal,
        WindowZOrder::Normal,
        WindowZOrder::AfterWindow(WindowId(2)),
        WindowZOrder::AfterWindow(WindowId(2)),
      ]
    );
  }

  #[test]
  fn focused_accordion_window_slides_in_first() {
    assert_eq!(accordion_slide_order(&[0, 1, 2]), vec![0, 1, 2]);
    assert_eq!(accordion_slide_order(&[2, 0, 1]), vec![2, 1, 0]);
  }

  #[test]
  fn windows_at_same_distance_take_turns_in_focus_order() {
    // Focused in the middle: its neighbours go one after another, the
    // more recently focused one first.
    assert_eq!(accordion_slide_order(&[1, 2, 0]), vec![1, 2, 0]);
    assert_eq!(accordion_slide_order(&[1, 0, 2]), vec![1, 0, 2]);
    assert_eq!(
      accordion_slide_order(&[2, 4, 1, 0, 3]),
      vec![2, 1, 3, 4, 0]
    );
  }

  #[test]
  fn no_two_windows_share_a_turn() {
    let order = accordion_slide_order(&[3, 0, 6, 1, 5, 2, 4]);
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..7).collect::<Vec<_>>());
    assert_eq!(order[0], 3);
  }

  #[test]
  fn large_accordions_are_spread_over_max_steps() {
    let stagger = Duration::from_millis(300);

    assert_eq!(accordion_slide_step(stagger, 1), stagger);
    assert_eq!(accordion_slide_step(stagger, 4), stagger);
    assert_eq!(
      accordion_slide_step(stagger, 7),
      Duration::from_millis(150)
    );
  }

  fn enabled_move_config(duration_ms: u32) -> MoveAnimationConfig {
    MoveAnimationConfig {
      enabled: true,
      duration_ms,
      easing: AnimationEasing::EaseOutCubic,
    }
  }

  #[test]
  fn animates_in_place_expansion_when_right_sibling_closes() {
    let current = Rect::from_xy(14, 54, 940, 1012);
    let target = Rect::from_xy(14, 54, 1892, 1012);

    let start = plan_move_animation(
      &current,
      &target,
      false,
      &enabled_move_config(220),
      &enabled_move_config(180),
    )
    .expect("in-place width expansion should animate");

    assert_eq!(start.from, current);
    assert!(start.animate_size);
    assert_eq!(start.config.duration_ms, 220);
    assert_eq!(start.delay, Duration::ZERO);
  }

  #[test]
  fn animates_right_tile_expanding_left_from_current_size() {
    let current = Rect::from_xy(966, 54, 940, 1012);
    let target = Rect::from_xy(14, 54, 1892, 1012);

    let start = plan_move_animation(
      &current,
      &target,
      false,
      &enabled_move_config(220),
      &enabled_move_config(180),
    )
    .expect("right tile expanding left should animate");

    assert_eq!(start.from, current);
    assert!(start.animate_size);
    assert_eq!(start.config.duration_ms, 220);
  }

  #[test]
  fn animates_tile_shrinking_when_new_sibling_opens() {
    let current = Rect::from_xy(14, 54, 1892, 1012);
    let target = Rect::from_xy(14, 54, 1892, 500);

    let start = plan_move_animation(
      &current,
      &target,
      false,
      &enabled_move_config(220),
      &enabled_move_config(180),
    )
    .expect("in-place height shrink should animate");

    assert_eq!(start.from, current);
    assert!(start.animate_size);
  }

  #[test]
  fn position_only_move_skips_size_animation() {
    let current = Rect::from_xy(14, 54, 940, 1012);
    let target = Rect::from_xy(966, 54, 940, 1012);

    let start = plan_move_animation(
      &current,
      &target,
      false,
      &enabled_move_config(220),
      &enabled_move_config(180),
    )
    .expect("swap of equal-sized tiles should animate");

    assert_eq!(start.from, current);
    assert!(!start.animate_size);
  }

  #[test]
  fn fullscreen_transition_respects_fullscreen_config_only() {
    let current = Rect::from_xy(14, 54, 940, 1012);
    let target = Rect::from_xy(0, 0, 1920, 1080);

    let disabled_fs = MoveAnimationConfig::default();
    assert!(plan_move_animation(
      &current,
      &target,
      true,
      &enabled_move_config(220),
      &disabled_fs,
    )
    .is_none());

    let start = plan_move_animation(
      &current,
      &target,
      true,
      &disabled_fs,
      &enabled_move_config(180),
    )
    .expect("fullscreen animation should run independently");

    assert_eq!(start.from, current);
    assert!(start.animate_size);
    assert_eq!(start.config.duration_ms, 180);
  }

  #[test]
  fn skips_noop_or_disabled_window_move() {
    let rect = Rect::from_xy(14, 54, 940, 1012);
    assert!(plan_move_animation(
      &rect,
      &rect,
      false,
      &enabled_move_config(220),
      &enabled_move_config(180),
    )
    .is_none());

    let expanded = Rect::from_xy(14, 54, 1892, 1012);
    assert!(plan_move_animation(
      &rect,
      &expanded,
      false,
      &MoveAnimationConfig::default(),
      &enabled_move_config(180),
    )
    .is_none());
  }

  #[test]
  fn initial_placement_flag_survives_tiling_state_conversions() {
    let tiling = TilingWindow::mock().call();
    tiling.set_has_pending_initial_placement(true);

    let floating = tiling.to_non_tiling(
      WindowState::Floating(FloatingStateConfig::default()),
      None,
    );
    assert!(floating.has_pending_initial_placement());

    let back_to_tiling = floating.to_tiling(GapsConfig::default());
    assert!(back_to_tiling.has_pending_initial_placement());
  }

  #[test]
  fn plans_in_place_popin_animation_for_initial_placement() {
    let tile = Rect::from_xy(959, 54, 954, 1019);

    let start =
      plan_initial_placement_animation(&tile, &enabled_move_config(220))
        .expect("initial placement should pop in at target tile");

    assert!(start.from.left > tile.left);
    assert!(start.from.top > tile.top);
    assert!(start.from.right < tile.right);
    assert!(start.from.bottom < tile.bottom);
    assert_eq!(start.from.left + start.from.right, tile.left + tile.right);
    assert_eq!(start.from.top + start.from.bottom, tile.top + tile.bottom);
    assert!(start.animate_size);
    assert_eq!(start.config.duration_ms, 140);
    assert_eq!(start.config.easing, AnimationEasing::EaseOutCubic);
    assert_eq!(start.delay, Duration::ZERO);

    let shorter =
      plan_initial_placement_animation(&tile, &enabled_move_config(90))
        .expect("shorter configured duration should be preserved");
    assert_eq!(shorter.config.duration_ms, 90);

    let tiny = Rect::from_xy(10, 10, 3, 3);
    assert!(plan_initial_placement_animation(
      &tiny,
      &enabled_move_config(220),
    )
    .is_none());
    assert!(plan_initial_placement_animation(
      &tile,
      &enabled_move_config(0),
    )
    .is_none());
    assert!(plan_initial_placement_animation(
      &tile,
      &MoveAnimationConfig::default(),
    )
    .is_none());
  }

  #[test]
  fn converts_outer_rect_to_visible_dwm_frame() {
    let outer = Rect::from_ltrb(7, 54, 1913, 1073);
    let shadow_borders = RectDelta::new(
      LengthValue::from_px(7),
      LengthValue::from_px(0),
      LengthValue::from_px(7),
      LengthValue::from_px(7),
    );

    assert_eq!(
      outer_to_visible_rect(&outer, &shadow_borders),
      Rect::from_ltrb(14, 54, 1906, 1066)
    );
  }

  #[test]
  fn settles_initial_placement_only_for_visible_tiling_or_floating() {
    let tiling = WindowState::Tiling;
    let floating = WindowState::Floating(FloatingStateConfig::default());
    let minimized = WindowState::Minimized;
    let fullscreen =
      WindowState::Fullscreen(FullscreenStateConfig::default());

    assert!(should_settle_initial_placement(true, true, &tiling));
    assert!(should_settle_initial_placement(true, true, &floating));
    assert!(!should_settle_initial_placement(false, true, &tiling));
    assert!(!should_settle_initial_placement(true, false, &tiling));
    assert!(!should_settle_initial_placement(true, true, &minimized));
    assert!(!should_settle_initial_placement(true, true, &fullscreen));
  }

  #[test]
  fn skips_transparency_for_fullscreen_and_borderless() {
    let monitor = Rect::from_xy(0, 0, 1920, 1080);
    let normal_tile = Rect::from_xy(14, 54, 940, 1012);
    let full_tile = Rect::from_xy(14, 54, 1892, 1012);
    let borderless = Rect::from_xy(0, 0, 1920, 1080);
    let borderless_1px = Rect::from_xy(1, 1, 1918, 1078);

    let tiling = WindowState::Tiling;
    let floating = WindowState::Floating(FloatingStateConfig::default());
    let fs = WindowState::Fullscreen(FullscreenStateConfig {
      maximized: false,
      ..FullscreenStateConfig::default()
    });
    let fs_max = WindowState::Fullscreen(FullscreenStateConfig {
      maximized: true,
      ..FullscreenStateConfig::default()
    });

    assert!(!should_skip_transparency(
      &tiling,
      Some(&normal_tile),
      Some(&monitor)
    ));
    assert!(!should_skip_transparency(
      &tiling,
      Some(&full_tile),
      Some(&monitor)
    ));
    assert!(!should_skip_transparency(
      &floating,
      Some(&normal_tile),
      Some(&monitor)
    ));
    assert!(should_skip_transparency(
      &fs,
      Some(&normal_tile),
      Some(&monitor)
    ));
    assert!(should_skip_transparency(
      &fs_max,
      Some(&normal_tile),
      Some(&monitor)
    ));
    assert!(should_skip_transparency(
      &tiling,
      Some(&borderless),
      Some(&monitor)
    ));
    assert!(should_skip_transparency(
      &floating,
      Some(&borderless_1px),
      Some(&monitor)
    ));
  }

  #[test]
  fn applied_transparency_flag_survives_tiling_state_conversions() {
    let tiling = TilingWindow::mock().call();
    tiling.set_has_applied_transparency(true);

    let floating = tiling.to_non_tiling(
      WindowState::Floating(FloatingStateConfig::default()),
      None,
    );
    assert!(floating.has_applied_transparency());

    let back_to_tiling = floating.to_tiling(GapsConfig::default());
    assert!(back_to_tiling.has_applied_transparency());
  }

  #[test]
  fn detects_borderless_fullscreen_frames() {
    let monitor = Rect::from_xy(0, 0, 1920, 1080);

    assert!(is_borderless_fullscreen_frame(&monitor, &monitor, false));
    assert!(is_borderless_fullscreen_frame(
      &Rect::from_xy(3, -2, 1915, 1085),
      &monitor,
      false
    ));
    // Reject maximized windows with a caption bar.
    assert!(!is_borderless_fullscreen_frame(&monitor, &monitor, true));
    // Reject tiled windows inside gaps.
    assert!(!is_borderless_fullscreen_frame(
      &Rect::from_xy(14, 54, 1892, 1012),
      &monitor,
      false
    ));
    // Reject small borderless windows on small monitors.
    let tiny = Rect::from_xy(0, 0, 400, 300);
    assert!(!is_borderless_fullscreen_frame(&tiny, &tiny, false));
  }

  #[test]
  fn marked_fullscreen_flag_survives_tiling_state_conversions() {
    let tiling = TilingWindow::mock().call();
    tiling.set_has_marked_fullscreen(true);

    let floating = tiling.to_non_tiling(
      WindowState::Floating(FloatingStateConfig::default()),
      None,
    );
    assert!(floating.has_marked_fullscreen());

    let back_to_tiling = floating.to_tiling(GapsConfig::default());
    assert!(back_to_tiling.has_marked_fullscreen());
  }

  #[test]
  fn marking_fullscreen_does_not_double_borrow_window() {
    let window = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig::default()),
      None,
    );

    let mark_result = {
      let _native = window.native();
      Ok::<(), ()>(())
    };
    if mark_result.is_ok() {
      window.set_has_marked_fullscreen(true);
    }
    assert!(window.has_marked_fullscreen());

    let unmark_result = {
      let _native = window.native();
      Ok::<(), ()>(())
    };
    if unmark_result.is_ok() {
      window.set_has_marked_fullscreen(false);
    }
    assert!(!window.has_marked_fullscreen());
  }

  #[test]
  fn animates_transparency_transition_for_shown_non_fullscreen_windows() {
    let temp_config = std::env::temp_dir().join(format!(
      "glazewm-test-transparency-{}.yaml",
      uuid::Uuid::new_v4()
    ));
    let mut config =
      UserConfig::new(Some(temp_config.clone())).expect("default config");
    let _ = std::fs::remove_file(temp_config);
    config.value.animations.window_focus.enabled = true;
    config
      .value
      .window_effects
      .focused_window
      .transparency
      .enabled = true;
    config
      .value
      .window_effects
      .focused_window
      .transparency
      .opacity = wm_platform::OpacityValue(0.99);
    config
      .value
      .window_effects
      .other_windows
      .transparency
      .enabled = true;
    config
      .value
      .window_effects
      .other_windows
      .transparency
      .opacity = wm_platform::OpacityValue(0.97);

    assert!(should_animate_transparency_transition(
      DisplayState::Shown,
      &WindowState::Tiling,
      false,
      false,
      &config,
    ));
    assert!(should_animate_transparency_transition(
      DisplayState::Shown,
      &WindowState::Floating(FloatingStateConfig::default()),
      false,
      false,
      &config,
    ));
    assert!(!should_animate_transparency_transition(
      DisplayState::Hidden,
      &WindowState::Tiling,
      false,
      false,
      &config,
    ));
    assert!(!should_animate_transparency_transition(
      DisplayState::Shown,
      &WindowState::Minimized,
      false,
      false,
      &config,
    ));
    assert!(!should_animate_transparency_transition(
      DisplayState::Shown,
      &WindowState::Tiling,
      true,
      false,
      &config,
    ));
    assert!(!should_animate_transparency_transition(
      DisplayState::Shown,
      &WindowState::Tiling,
      false,
      true,
      &config,
    ));

    config.value.animations.window_focus.enabled = false;
    assert!(!should_animate_transparency_transition(
      DisplayState::Shown,
      &WindowState::Tiling,
      false,
      false,
      &config,
    ));
  }

  #[test]
  fn resolves_proxy_border_color_for_native_and_tacky_borders() {
    let temp_config = std::env::temp_dir().join(format!(
      "glazewm-test-proxy-border-{}.yaml",
      uuid::Uuid::new_v4()
    ));
    let mut config =
      UserConfig::new(Some(temp_config.clone())).expect("default config");
    let _ = std::fs::remove_file(temp_config);

    let focused = &mut config.value.window_effects.focused_window;
    focused.border.enabled = false;
    focused.border.color = wm_platform::Color {
      r: 0x8d,
      g: 0xbc,
      b: 0xff,
      a: 0xff,
    };

    assert!(resolve_proxy_border_color(false, focused, false).is_none());

    let tacky = resolve_proxy_border_color(false, focused, true)
      .expect("tacky-borders active should supply proxy border color");
    assert_eq!(
      (tacky.r, tacky.g, tacky.b, tacky.a),
      (0x8d, 0xbc, 0xff, 0xff)
    );

    assert!(resolve_proxy_border_color(true, focused, true).is_none());

    focused.border.enabled = true;
    let native = resolve_proxy_border_color(false, focused, false)
      .expect("enabled border config should supply proxy border color");
    assert_eq!(
      (native.r, native.g, native.b, native.a),
      (0x8d, 0xbc, 0xff, 0xff)
    );
    assert!(resolve_proxy_border_color(true, focused, false).is_none());
  }

  #[test]
  fn skips_swp_framechanged_when_frame_unchanged_without_restore_or_title_bar(
  ) {
    assert!(!should_send_frame_changed(true, false, false));
    assert!(should_send_frame_changed(false, false, false));
    assert!(should_send_frame_changed(true, true, false));
    assert!(should_send_frame_changed(true, false, true));
  }

  #[test]
  fn uses_proxy_move_except_for_acrylic_position_only_slides() {
    assert!(should_use_proxy_move(true, true, false));
    assert!(should_use_proxy_move(true, true, true));
    assert!(should_use_proxy_move(true, false, false));
    assert!(!should_use_proxy_move(true, false, true));
    assert!(!should_use_proxy_move(false, true, false));
  }

  #[test]
  fn leaves_fullscreen_without_false_positive_on_solo_tile() {
    let ws_rect = Rect::from_xy(14, 54, 1892, 1012);
    let fullscreen_frame = Rect::from_xy(0, 0, 1920, 1080);
    let borderless_1px = Rect::from_xy(1, 1, 1918, 1078);
    let fs_state =
      WindowState::Fullscreen(FullscreenStateConfig::default());

    assert!(!is_window_leaving_fullscreen(
      true,
      true,
      Some(&fs_state),
      Some(&fullscreen_frame),
      Some(&ws_rect),
    ));
    assert!(is_window_leaving_fullscreen(
      false,
      true,
      None,
      Some(&ws_rect),
      Some(&ws_rect),
    ));
    assert!(is_window_leaving_fullscreen(
      false,
      false,
      Some(&fs_state),
      Some(&fullscreen_frame),
      Some(&ws_rect),
    ));
    assert!(is_window_leaving_fullscreen(
      false,
      false,
      Some(&fs_state),
      Some(&borderless_1px),
      Some(&ws_rect),
    ));
    // A solo tiling window whose stale prev_state is Fullscreen still
    // animates normally when a sibling opens.
    assert!(!is_window_leaving_fullscreen(
      false,
      false,
      Some(&fs_state),
      Some(&ws_rect),
      Some(&ws_rect),
    ));
  }

  #[test]
  fn skips_transparency_updates_when_transitioning_from_fullscreen() {
    assert_eq!(
      resolve_transparency_action(false, true, true, false),
      TransparencyAction::Skip
    );
    assert_eq!(
      resolve_transparency_action(false, true, true, true),
      TransparencyAction::Skip
    );
    assert_eq!(
      resolve_transparency_action(true, true, true, true),
      TransparencyAction::Clear
    );
    assert_eq!(
      resolve_transparency_action(true, true, true, false),
      TransparencyAction::Skip
    );
    assert_eq!(
      resolve_transparency_action(false, false, true, false),
      TransparencyAction::Apply
    );
    assert_eq!(
      resolve_transparency_action(false, false, false, true),
      TransparencyAction::Clear
    );
  }

  #[test]
  fn detects_active_fullscreen_windows_in_workspace() {
    let tiling = TilingWindow::mock().call();
    tiling.set_display_state(DisplayState::Shown);
    let floating = TilingWindow::mock().call().to_non_tiling(
      WindowState::Floating(FloatingStateConfig::default()),
      None,
    );
    floating.set_display_state(DisplayState::Shown);
    let hidden_fs = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig::default()),
      None,
    );
    hidden_fs.set_display_state(DisplayState::Hidden);

    let ws_normal = Workspace::mock()
      .tiling_containers(vec![tiling.into()])
      .non_tiling_windows(vec![floating, hidden_fs])
      .call();
    assert!(!workspace_has_active_fullscreen(&ws_normal));

    let shown_fs = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig::default()),
      None,
    );
    shown_fs.set_display_state(DisplayState::Shown);
    let ws_fs =
      Workspace::mock().non_tiling_windows(vec![shown_fs]).call();
    assert!(workspace_has_active_fullscreen(&ws_fs));

    let showing_fs_max = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig {
        maximized: true,
        ..FullscreenStateConfig::default()
      }),
      None,
    );
    showing_fs_max.set_display_state(DisplayState::Showing);
    let ws_fs_max = Workspace::mock()
      .non_tiling_windows(vec![showing_fs_max])
      .call();
    assert!(workspace_has_active_fullscreen(&ws_fs_max));
  }

  #[test]
  fn detects_fullscreen_windows_in_hidden_workspace() {
    let hidden_tiling = TilingWindow::mock().call();
    hidden_tiling.set_display_state(DisplayState::Hidden);
    let hidden_floating = TilingWindow::mock().call().to_non_tiling(
      WindowState::Floating(FloatingStateConfig::default()),
      None,
    );
    hidden_floating.set_display_state(DisplayState::Hidden);
    let hidden_minimized = TilingWindow::mock()
      .call()
      .to_non_tiling(WindowState::Minimized, None);
    hidden_minimized.set_display_state(DisplayState::Hidden);

    let ws_normal = Workspace::mock()
      .tiling_containers(vec![hidden_tiling.into()])
      .non_tiling_windows(vec![hidden_floating, hidden_minimized])
      .call();
    assert!(!workspace_has_fullscreen(&ws_normal));

    let hidden_fs = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig::default()),
      None,
    );
    hidden_fs.set_display_state(DisplayState::Hidden);
    let ws_fs =
      Workspace::mock().non_tiling_windows(vec![hidden_fs]).call();
    assert!(workspace_has_fullscreen(&ws_fs));

    let hidden_fs_max = TilingWindow::mock().call().to_non_tiling(
      WindowState::Fullscreen(FullscreenStateConfig {
        maximized: true,
        ..FullscreenStateConfig::default()
      }),
      None,
    );
    hidden_fs_max.set_display_state(DisplayState::Hidden);
    let ws_fs_max = Workspace::mock()
      .non_tiling_windows(vec![hidden_fs_max])
      .call();
    assert!(workspace_has_fullscreen(&ws_fs_max));
  }

  #[test]
  fn applied_corner_style_flag_survives_tiling_state_conversions() {
    let tiling = TilingWindow::mock().call();
    tiling.set_has_applied_corner_style(true);

    let floating = tiling.to_non_tiling(
      WindowState::Floating(FloatingStateConfig::default()),
      None,
    );
    assert!(floating.has_applied_corner_style());

    let back_to_tiling = floating.to_tiling(GapsConfig::default());
    assert!(back_to_tiling.has_applied_corner_style());
  }

  #[test]
  fn resolves_corner_action_without_mutating_untouched_fullscreen() {
    let temp_config = std::env::temp_dir().join(format!(
      "glazewm-test-corners-{}.yaml",
      uuid::Uuid::new_v4()
    ));
    let mut config =
      UserConfig::new(Some(temp_config.clone())).expect("default config");
    let _ = std::fs::remove_file(temp_config);

    let focused = &mut config.value.window_effects.focused_window;
    focused.corner_style.enabled = true;
    focused.corner_style.style = CornerStyle::Rounded;

    assert_eq!(
      resolve_corner_action(true, focused, false),
      CornerAction::Skip
    );
    assert_eq!(
      resolve_corner_action(true, focused, true),
      CornerAction::Apply(CornerStyle::Square)
    );
    assert_eq!(
      resolve_corner_action(false, focused, false),
      CornerAction::Apply(CornerStyle::Rounded)
    );
    assert_eq!(
      resolve_corner_action(false, focused, true),
      CornerAction::Apply(CornerStyle::Rounded)
    );

    focused.corner_style.enabled = false;
    assert_eq!(
      resolve_corner_action(true, focused, false),
      CornerAction::Skip
    );
    assert_eq!(
      resolve_corner_action(true, focused, true),
      CornerAction::Apply(CornerStyle::Square)
    );
    assert_eq!(
      resolve_corner_action(false, focused, false),
      CornerAction::Skip
    );
    assert_eq!(
      resolve_corner_action(false, focused, true),
      CornerAction::Apply(CornerStyle::Default)
    );
  }

  #[test]
  fn deduplicates_fullscreen_confirm_within_cooldown() {
    let now = Instant::now();
    let cooldown = Duration::from_millis(150);

    assert!(should_trigger_fullscreen_confirm(None, now, cooldown));
    assert!(!should_trigger_fullscreen_confirm(
      Some(now),
      now + Duration::from_millis(50),
      cooldown
    ));
    assert!(should_trigger_fullscreen_confirm(
      Some(now),
      now + cooldown,
      cooldown
    ));
    assert!(should_trigger_fullscreen_confirm(
      Some(now),
      now + Duration::from_millis(250),
      cooldown
    ));
  }

  #[test]
  fn skips_borderless_reposition_only_when_outer_frame_matches_monitor() {
    assert!(should_skip_borderless_reposition(true, false, true, true));
    assert!(!should_skip_borderless_reposition(true, false, true, false));
    assert!(!should_skip_borderless_reposition(true, true, true, true));
    assert!(!should_skip_borderless_reposition(false, false, true, true));
    assert!(!should_skip_borderless_reposition(true, false, false, true));
  }

  #[test]
  fn promotes_borderless_fullscreen_on_sync_only_when_safe() {
    let tiling = WindowState::Tiling;
    let floating = WindowState::Floating(FloatingStateConfig::default());
    let fullscreen =
      WindowState::Fullscreen(FullscreenStateConfig::default());
    let minimized = WindowState::Minimized;

    assert!(should_promote_borderless_fullscreen_on_sync(
      false,
      &DisplayState::Shown,
      &tiling,
      false,
      true
    ));
    assert!(should_promote_borderless_fullscreen_on_sync(
      false,
      &DisplayState::Shown,
      &floating,
      false,
      true
    ));
    assert!(!should_promote_borderless_fullscreen_on_sync(
      true,
      &DisplayState::Shown,
      &tiling,
      false,
      true
    ));
    assert!(!should_promote_borderless_fullscreen_on_sync(
      false,
      &DisplayState::Hidden,
      &tiling,
      false,
      true
    ));
    assert!(!should_promote_borderless_fullscreen_on_sync(
      false,
      &DisplayState::Shown,
      &fullscreen,
      false,
      true
    ));
    assert!(!should_promote_borderless_fullscreen_on_sync(
      false,
      &DisplayState::Shown,
      &minimized,
      false,
      true
    ));
    assert!(!should_promote_borderless_fullscreen_on_sync(
      false,
      &DisplayState::Shown,
      &tiling,
      true,
      true
    ));
    assert!(!should_promote_borderless_fullscreen_on_sync(
      false,
      &DisplayState::Shown,
      &tiling,
      false,
      false
    ));
  }
}
