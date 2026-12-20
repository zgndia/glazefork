// LINT: Slides are only animated on Windows.
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::time::Duration;

use uuid::Uuid;
use wm_platform::Rect;

/// Share of the workspace's width (or height, for vertical slides) that
/// windows of a newly displayed workspace slide in from. Kept short so
/// that switching still feels instant.
const SLIDE_DISTANCE_RATIO: f32 = 0.1;

/// Side of the workspace that a window slides in from or out toward.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlideSide {
  Left,
  Right,
  Top,
  Bottom,
}

/// A workspace switch whose outgoing windows slide out and newly displayed
/// windows slide in.
#[derive(Clone, Debug)]
pub struct WorkspaceSlide {
  /// ID of the workspace being hidden.
  pub from_workspace_id: Uuid,

  /// ID of the workspace being displayed.
  pub workspace_id: Uuid,

  /// `1` if the workspace comes after the previously displayed one (its
  /// windows slide in from the right), `-1` if it comes before (from the
  /// left).
  pub direction: i32,

  /// Whether the outgoing workspace had any visible tiling/floating
  /// windows to animate out before the incoming workspace slides in.
  pub has_outgoing_windows: bool,
}

impl WorkspaceSlide {
  /// Creates a slide for switching from the workspace at `from_index` to
  /// the workspace at `to_index`, as ordered in the user config.
  ///
  /// Returns `None` if the order of either workspace is unknown or they
  /// are the same.
  #[must_use]
  pub fn new(
    from_workspace_id: Uuid,
    workspace_id: Uuid,
    from_index: Option<usize>,
    to_index: Option<usize>,
    has_outgoing_windows: bool,
  ) -> Option<Self> {
    let direction = match from_index?.cmp(&to_index?) {
      std::cmp::Ordering::Less => 1,
      std::cmp::Ordering::Greater => -1,
      std::cmp::Ordering::Equal => return None,
    };

    Some(Self {
      from_workspace_id,
      workspace_id,
      direction,
      has_outgoing_windows,
    })
  }

  /// Gets the side that the incoming workspace's windows slide in from,
  /// which is the side of the switch.
  #[must_use]
  pub fn side(&self) -> SlideSide {
    if self.direction > 0 {
      SlideSide::Right
    } else {
      SlideSide::Left
    }
  }

  /// Gets the side that the outgoing workspace's windows slide out toward,
  /// opposite the side the incoming workspace slides in from.
  #[must_use]
  pub fn outgoing_side(&self) -> SlideSide {
    if self.direction > 0 {
      SlideSide::Left
    } else {
      SlideSide::Right
    }
  }

  /// Splits `total_ms` into `(outgoing_duration, incoming_duration)`.
  ///
  /// When the outgoing workspace has no visible windows, outgoing duration
  /// is zero so the incoming workspace starts sliding in immediately.
  #[must_use]
  pub fn split_durations(&self, total_ms: u32) -> (Duration, Duration) {
    if !self.has_outgoing_windows || total_ms == 0 {
      return (Duration::ZERO, Duration::from_millis(u64::from(total_ms)));
    }

    let out_ms = ((total_ms * 38) / 100).clamp(50, 110).min(total_ms / 2);
    let in_ms = total_ms.saturating_sub(out_ms);
    (
      Duration::from_millis(u64::from(out_ms)),
      Duration::from_millis(u64::from(in_ms)),
    )
  }
}

/// Gets the frame that a window slides in from (or out toward), given its
/// resting frame, the side, and the size of its workspace.
///
/// The window is offset from its target by a share of the workspace's
/// width (or height, for the top and bottom sides).
#[must_use]
pub fn slide_start_frame(
  target: &Rect,
  side: SlideSide,
  workspace_width: i32,
  workspace_height: i32,
) -> Rect {
  #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
  let distance =
    |length: i32| (length as f32 * SLIDE_DISTANCE_RATIO).round() as i32;

  let (offset_x, offset_y) = match side {
    SlideSide::Left => (-distance(workspace_width), 0),
    SlideSide::Right => (distance(workspace_width), 0),
    SlideSide::Top => (0, -distance(workspace_height)),
    SlideSide::Bottom => (0, distance(workspace_height)),
  };

  Rect::from_xy(
    target.x() + offset_x,
    target.y() + offset_y,
    target.width(),
    target.height(),
  )
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use uuid::Uuid;
  use wm_platform::Rect;

  use super::{slide_start_frame, SlideSide, WorkspaceSlide};

  #[test]
  fn slides_in_from_the_side_of_the_switch() {
    let next = WorkspaceSlide::new(
      Uuid::new_v4(),
      Uuid::new_v4(),
      Some(0),
      Some(2),
      true,
    )
    .expect("slide to a later workspace");
    assert_eq!(next.side(), SlideSide::Right);
    assert_eq!(next.outgoing_side(), SlideSide::Left);

    let prev = WorkspaceSlide::new(
      Uuid::new_v4(),
      Uuid::new_v4(),
      Some(3),
      Some(1),
      true,
    )
    .expect("slide to an earlier workspace");
    assert_eq!(prev.side(), SlideSide::Left);
    assert_eq!(prev.outgoing_side(), SlideSide::Right);
  }

  #[test]
  fn splits_durations_for_two_phase_switch() {
    let with_out = WorkspaceSlide::new(
      Uuid::new_v4(),
      Uuid::new_v4(),
      Some(0),
      Some(1),
      true,
    )
    .expect("slide");
    assert_eq!(
      with_out.split_durations(240),
      (Duration::from_millis(91), Duration::from_millis(149))
    );
    assert_eq!(
      with_out.split_durations(0),
      (Duration::ZERO, Duration::ZERO)
    );

    let without_out = WorkspaceSlide::new(
      Uuid::new_v4(),
      Uuid::new_v4(),
      Some(0),
      Some(1),
      false,
    )
    .expect("slide");
    assert_eq!(
      without_out.split_durations(240),
      (Duration::ZERO, Duration::from_millis(240))
    );
  }

  #[test]
  fn offsets_start_frame_toward_the_side() {
    let target = Rect::from_xy(100, 50, 800, 600);
    let frame = |side| slide_start_frame(&target, side, 1920, 1080);

    assert_eq!(frame(SlideSide::Right), Rect::from_xy(292, 50, 800, 600));
    assert_eq!(frame(SlideSide::Left), Rect::from_xy(-92, 50, 800, 600));
    assert_eq!(
      frame(SlideSide::Bottom),
      Rect::from_xy(100, 158, 800, 600)
    );
    assert_eq!(frame(SlideSide::Top), Rect::from_xy(100, -58, 800, 600));
  }

  #[test]
  fn skips_unknown_or_same_workspace() {
    assert!(WorkspaceSlide::new(
      Uuid::new_v4(),
      Uuid::new_v4(),
      None,
      Some(1),
      true
    )
    .is_none());
    assert!(WorkspaceSlide::new(
      Uuid::new_v4(),
      Uuid::new_v4(),
      Some(1),
      None,
      true
    )
    .is_none());
    assert!(WorkspaceSlide::new(
      Uuid::new_v4(),
      Uuid::new_v4(),
      Some(1),
      Some(1),
      true
    )
    .is_none());
  }
}
