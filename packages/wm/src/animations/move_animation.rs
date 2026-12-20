use std::time::Duration;

use wm_common::AnimationEasing;
use wm_platform::{
  NativeWindow, NativeWindowWindowsExt, Rect, WindowZOrder,
  SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
  SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER,
};

use super::{interpolate_rect, AnimationSteps, FinishFn};

/// Builds the steps of an animation that moves (and optionally resizes) a
/// window from `from` to `to`.
///
/// If `animate_size` is `false`, only the position is animated, and the
/// caller should resize the window to the size of `to` before starting the
/// animation. If `animate_size` is `true`, all four edges are interpolated
/// smoothly so resizes (such as sibling tiles expanding when a window is
/// closed) never snap. Both rects are outer frames, as passed to
/// `SetWindowPos`.
///
/// The window is held at `from` for `delay` before it starts moving. If
/// `uncloak_on_start` is set, the window is uncloaked once it starts
/// moving, so that it stays hidden while it waits.
pub fn move_animation_steps(
  native: NativeWindow,
  from: Rect,
  to: Rect,
  animate_size: bool,
  delay: Duration,
  uncloak_on_start: bool,
  focus_on_start: bool,
) -> AnimationSteps {
  let frame_native = native.clone();
  let frame_to = to.clone();
  let target = to.clone();

  let on_start = uncloak_on_start.then(|| {
    let start_native = native.clone();

    Box::new(move || {
      if let Err(err) = start_native.set_cloaked(false) {
        tracing::warn!("Failed to uncloak window: {err}");
      }
      if focus_on_start {
        if let Err(err) = start_native.focus() {
          tracing::debug!(
            "Failed to focus window on animation start: {err}"
          );
        }
      }
    }) as FinishFn
  });

  let mut last_rect: Option<Rect> = None;

  AnimationSteps {
    frame: Box::new(move |eased| {
      let rect = interpolate_rect(&from, &frame_to, eased);
      if last_rect.as_ref() == Some(&rect) {
        return Ok(());
      }
      set_frame(&frame_native, &rect, animate_size)?;
      last_rect = Some(rect);
      Ok(())
    }),
    finish: Box::new(move || {
      if let Err(err) = set_frame(&native, &to, true) {
        tracing::warn!("Failed to finish window move animation: {err}");
      }
    }),
    // A cancelled move is always followed by the window being positioned
    // again.
    finish_on_cancel: false,
    target: Some(target),
    delay,
    on_start,
  }
}

/// Keeps a newly managed window pinned at `target` while it finishes
/// initializing, without moving it from another rect.
///
/// Only issues `SetWindowPos` when the app shifts or resizes itself away
/// from `target`, preventing startup self-repositioning from leaving the
/// window over existing tiles or falsely triggering fullscreen detection.
pub fn settle_placement_steps(
  native: NativeWindow,
  target: Rect,
) -> AnimationSteps {
  let frame_native = native.clone();
  let frame_to = target.clone();
  let finish_target = target.clone();

  AnimationSteps {
    frame: Box::new(move |_| {
      if frame_native.frame_with_shadows()? != frame_to {
        set_frame(&frame_native, &frame_to, true)?;
      }
      Ok(())
    }),
    finish: Box::new(move || {
      if native
        .frame_with_shadows()
        .is_ok_and(|current| current != finish_target)
      {
        if let Err(err) = set_frame(&native, &finish_target, true) {
          tracing::warn!(
            "Failed to finish initial placement settle: {err}"
          );
        }
      }
    }),
    finish_on_cancel: false,
    target: Some(target),
    delay: Duration::ZERO,
    on_start: None,
  }
}

/// Returns the eased interpolation factor during the initial-placement
/// glide phase, or `None` once the animation is in its settle guard phase.
pub fn initial_placement_progress(
  progress: f32,
  move_fraction: f32,
  easing: AnimationEasing,
) -> Option<f32> {
  if move_fraction <= 0.0 || progress >= move_fraction {
    None
  } else {
    Some(easing.apply((progress / move_fraction).clamp(0.0, 1.0)))
  }
}

/// Smoothly and quickly animates a newly managed window from `from` to
/// `to` over the first `move_fraction` of the animation duration, then
/// guards `to` against startup self-repositioning for the remainder.
pub fn initial_placement_animation_steps(
  native: NativeWindow,
  from: Rect,
  to: &Rect,
  animate_size: bool,
  move_fraction: f32,
  easing: AnimationEasing,
) -> AnimationSteps {
  let frame_native = native.clone();
  let frame_to = to.clone();
  let finish_target = to.clone();
  let target = to.clone();

  let mut last_rect: Option<Rect> = None;

  AnimationSteps {
    frame: Box::new(move |progress| {
      if let Some(eased) =
        initial_placement_progress(progress, move_fraction, easing)
      {
        let rect = interpolate_rect(&from, &frame_to, eased);
        if last_rect.as_ref() == Some(&rect) {
          return Ok(());
        }
        set_frame(&frame_native, &rect, animate_size)?;
        last_rect = Some(rect);
        Ok(())
      } else if frame_native.frame_with_shadows()? != frame_to {
        set_frame(&frame_native, &frame_to, true)?;
        last_rect = Some(frame_to.clone());
        Ok(())
      } else {
        Ok(())
      }
    }),
    finish: Box::new(move || {
      if native
        .frame_with_shadows()
        .is_ok_and(|current| current != finish_target)
      {
        if let Err(err) = set_frame(&native, &finish_target, true) {
          tracing::warn!(
            "Failed to finish initial placement animation: {err}"
          );
        }
      }
    }),
    finish_on_cancel: false,
    target: Some(target),
    delay: Duration::ZERO,
    on_start: None,
  }
}

/// Moves (and optionally resizes) the window without changing its z-order
/// or making it repaint its frame.
pub(super) fn set_frame(
  native: &NativeWindow,
  rect: &Rect,
  resize: bool,
) -> anyhow::Result<()> {
  let mut flags = SWP_NOACTIVATE
    | SWP_NOZORDER
    | SWP_NOOWNERZORDER
    | SWP_NOSENDCHANGING
    | SWP_ASYNCWINDOWPOS;

  if !resize {
    flags |= SWP_NOSIZE;
  }

  native.set_window_pos(&WindowZOrder::Normal, rect, flags)?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use wm_common::AnimationEasing;

  use super::initial_placement_progress;

  #[test]
  fn initial_placement_progress_eases_then_enters_settle_phase() {
    let easing = AnimationEasing::EaseOutCubic;
    let move_fraction = 0.7;

    let start = initial_placement_progress(0.0, move_fraction, easing)
      .expect("start");
    assert!(start.abs() < 1e-6);

    let mid = initial_placement_progress(0.35, move_fraction, easing)
      .expect("mid");
    assert!((mid - easing.apply(0.5)).abs() < 1e-6);

    assert!(
      initial_placement_progress(0.7, move_fraction, easing).is_none()
    );
    assert!(
      initial_placement_progress(0.95, move_fraction, easing).is_none()
    );
    assert!(initial_placement_progress(0.0, 0.0, easing).is_none());
  }
}
