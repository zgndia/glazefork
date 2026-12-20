use anyhow::Context;
use wm_common::WindowState;

use crate::{
  animations::AnimationKind,
  commands::container::{
    detach_container, flatten_child_split_containers,
  },
  models::WindowContainer,
  traits::{CommonGetters, WindowGetters},
  wm_state::WmState,
};

#[allow(clippy::needless_pass_by_value)]
pub fn ignore_window(
  window: WindowContainer,
  state: &mut WmState,
) -> anyhow::Result<()> {
  // Create iterator of parent, grandparent, and great-grandparent.
  let ancestors = window.ancestors().take(3).collect::<Vec<_>>();

  // Stop any running animations before ignoring so they can't re-apply
  // effects (such as transparency) or reposition an ignored window.
  state
    .animations
    .cancel(window.native().id(), AnimationKind::Focus);
  state
    .animations
    .cancel(window.native().id(), AnimationKind::Move);

  if state
    .prev_effects_window
    .as_ref()
    .is_some_and(|prev| prev.id() == window.id())
  {
    state.prev_effects_window = None;
  }

  // Only clear transparency if GlazeWM previously applied it, preserving
  // self-layered ignored windows (e.g. overlays, bars).
  #[cfg(target_os = "windows")]
  if window.has_applied_transparency() {
    use wm_platform::NativeWindowWindowsExt;
    _ = window.native().clear_transparency();
    window.set_has_applied_transparency(false);
  }

  state.ignored_windows.push(window.native().clone());
  detach_container(window.clone().into())?;

  // After detaching the container, flatten any redundant split containers.
  // For example, in the layout V[1 H[2]] where container 1 is detached to
  // become V[H[2]], this will then need to be flattened to V[2].
  for ancestor in ancestors.iter().rev() {
    flatten_child_split_containers(ancestor)?;
  }

  // Sibling containers need to be redrawn if the window was tiling.
  if window.state() == WindowState::Tiling {
    let ancestor_to_redraw = ancestors
      .into_iter()
      .find(|ancestor| !ancestor.is_detached())
      .context("No ancestor to redraw.")?;

    state
      .pending_sync
      .queue_containers_to_redraw(ancestor_to_redraw.tiling_children());
  }

  Ok(())
}
