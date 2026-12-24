use ambassador::delegatable_trait;
use anyhow::Context;
use uuid::Uuid;
use wm_common::{TilingDirection, TilingLayout};
use wm_platform::Rect;

use super::{CommonGetters, TilingDirectionGetters, TilingSizeGetters};
use crate::models::{DirectionContainer, TilingContainer};

#[delegatable_trait]
pub trait PositionGetters {
  fn to_rect(&self) -> anyhow::Result<Rect>;
}

/// Gets the rect of a tiling child within a parent that has an accordion
/// layout.
///
/// Every child fills the parent along the inverse of its tiling
/// direction, and overlaps its siblings along the tiling direction. The
/// most recently focused child is inset by `padding` on each side that has
/// siblings, so that its siblings peek out from under it. Follows
/// the accordion layout of `AeroSpace`.
pub fn accordion_child_rect(
  child_id: Uuid,
  parent: &DirectionContainer,
  parent_rect: &Rect,
  padding: i32,
) -> anyhow::Result<Rect> {
  let children = parent
    .tiling_children()
    .map(|child| child.id())
    .collect::<Vec<_>>();

  let index = children
    .iter()
    .position(|id| *id == child_id)
    .context("Child not found in accordion parent.")?;

  // Fall back to the first child if no child has been focused yet.
  let focused_index = parent
    .child_focus_order()
    .find_map(|child| children.iter().position(|id| *id == child.id()))
    .unwrap_or(0);

  let parent_length = match parent.tiling_direction() {
    TilingDirection::Horizontal => parent_rect.width(),
    TilingDirection::Vertical => parent_rect.height(),
  };

  // Keep the focused child at least half the size of the parent.
  let padding = padding.clamp(0, parent_length / 4);

  let (start_padding, end_padding) =
    accordion_paddings(index, focused_index, children.len(), padding);

  let rect = match parent.tiling_direction() {
    TilingDirection::Horizontal => Rect::from_xy(
      parent_rect.x() + start_padding,
      parent_rect.y(),
      parent_rect.width() - start_padding - end_padding,
      parent_rect.height(),
    ),
    TilingDirection::Vertical => Rect::from_xy(
      parent_rect.x(),
      parent_rect.y() + start_padding,
      parent_rect.width(),
      parent_rect.height() - start_padding - end_padding,
    ),
  };

  Ok(rect)
}

/// Gets the padding at the start and end of an accordion child.
///
/// Children before the focused one are shifted towards the start, and
/// children after it towards the end, so that each of them peeks out on
/// its side of the focused child.
fn accordion_paddings(
  index: usize,
  focused_index: usize,
  child_count: usize,
  padding: i32,
) -> (i32, i32) {
  match index {
    _ if child_count <= 1 => (0, 0),
    0 => (0, padding),
    _ if index == child_count - 1 => (padding, 0),
    _ if index + 1 == focused_index => (0, 2 * padding),
    _ if index == focused_index => (padding, padding),
    _ if index == focused_index + 1 => (2 * padding, 0),
    _ => (padding, padding),
  }
}

/// Distributes `available` pixels across sibling tiles proportional to
/// `weights`, honoring per-tile `min_lengths` via iterative water-filling
/// so oversized minimum-width windows never overlap their siblings.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn distribute_tile_lengths(
  available: i32,
  weights: &[f32],
  min_lengths: &[i32],
) -> Vec<i32> {
  let n = weights.len();
  if n == 0 {
    return Vec::new();
  }
  if available <= 0 {
    return vec![0; n];
  }

  let mins: Vec<i32> = (0..n)
    .map(|i| min_lengths.get(i).copied().unwrap_or(0).max(0))
    .collect();
  let total_min: i64 = mins.iter().map(|&m| i64::from(m)).sum();

  if total_min >= i64::from(available) {
    let mut lengths = vec![0i32; n];
    let mut assigned = 0i32;
    for i in 0..n {
      let share = if total_min > 0 {
        ((f64::from(available) * f64::from(mins[i])) / total_min as f64)
          .round() as i32
      } else {
        (f64::from(available) / n as f64).round() as i32
      };
      let clamped = share.clamp(0, available - assigned);
      lengths[i] = clamped;
      assigned += clamped;
    }
    if let Some(last) = lengths.last_mut() {
      *last = (*last + (available - assigned)).max(0);
    }
    return lengths;
  }

  let mut fixed: Vec<Option<i32>> = vec![None; n];
  loop {
    let fixed_sum: i32 = fixed.iter().filter_map(|&v| v).sum();
    let remaining = (available - fixed_sum).max(0);

    let active_indices: Vec<usize> = fixed
      .iter()
      .enumerate()
      .filter_map(|(i, v)| v.is_none().then_some(i))
      .collect();

    if active_indices.is_empty() {
      break;
    }

    let raw_weight_sum: f32 =
      active_indices.iter().map(|&i| weights[i].max(0.0)).sum();
    let equal_fallback = raw_weight_sum <= 0.0;
    let weight_sum = if equal_fallback {
      active_indices.len() as f32
    } else {
      raw_weight_sum
    };

    let mut newly_fixed = false;
    for &i in &active_indices {
      let w = if equal_fallback {
        1.0
      } else {
        weights[i].max(0.0)
      };
      let share = (remaining as f32) * (w / weight_sum);
      if share < mins[i] as f32 {
        fixed[i] = Some(mins[i]);
        newly_fixed = true;
      }
    }

    if !newly_fixed {
      let mut assigned = 0i32;
      for &i in &active_indices {
        let w = if equal_fallback {
          1.0
        } else {
          weights[i].max(0.0)
        };
        let share = ((remaining as f32) * (w / weight_sum)).round() as i32;
        let clamped = share.clamp(0, remaining - assigned);
        fixed[i] = Some(clamped);
        assigned += clamped;
      }
      if let Some(&last_idx) = active_indices.last() {
        let diff = remaining - assigned;
        if let Some(ref mut v) = fixed[last_idx] {
          *v = (*v + diff).max(0);
        }
      }
      break;
    }
  }

  fixed.into_iter().map(|v| v.unwrap_or(0)).collect()
}

/// Computes the minimum pixel length required by `container` along
/// `direction` based on observed window minimum constraints.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
pub fn min_tiling_length(
  container: &TilingContainer,
  direction: &TilingDirection,
) -> i32 {
  use crate::traits::WindowGetters;

  match container {
    TilingContainer::TilingWindow(window) => {
      let props = window.native_properties();
      match direction {
        TilingDirection::Horizontal => {
          props.min_tiling_width.unwrap_or(0).max(0)
        }
        TilingDirection::Vertical => {
          props.min_tiling_height.unwrap_or(0).max(0)
        }
      }
    }
    TilingContainer::Split(split) => {
      let children = split.tiling_children().collect::<Vec<_>>();
      if children.is_empty() {
        return 0;
      }

      if split.tiling_layout() == TilingLayout::Tiles
        && split.tiling_direction() == *direction
      {
        let child_mins: Vec<i32> = children
          .iter()
          .map(|child| min_tiling_length(child, direction))
          .collect();
        if child_mins.iter().all(|&m| m == 0) {
          return 0;
        }
        let inner_gap =
          split.inner_gaps().map_or(0, |(h, v)| match direction {
            TilingDirection::Horizontal => h,
            TilingDirection::Vertical => v,
          });
        let gap_total = inner_gap * (children.len() as i32 - 1);
        child_mins.into_iter().sum::<i32>() + gap_total
      } else {
        children
          .iter()
          .map(|child| min_tiling_length(child, direction))
          .max()
          .unwrap_or(0)
      }
    }
  }
}

/// Implements the `PositionGetters` trait for tiling containers that can
/// be resized. This is used by `SplitContainer` and `TilingWindow`.
///
/// Expects that the struct has a wrapping `RefCell` containing a struct
/// with an `id` and a `parent` field.
#[macro_export]
macro_rules! impl_position_getters_as_resizable {
  ($struct_name:ident) => {
    impl PositionGetters for $struct_name {
      fn to_rect(&self) -> anyhow::Result<Rect> {
        let parent = self
          .parent()
          .and_then(|parent| parent.as_direction_container().ok())
          .context("Parent does not have a tiling direction.")?;

        let parent_rect = parent.to_rect()?;

        if parent.tiling_layout() == wm_common::TilingLayout::Accordion {
          let padding =
            self.accordion_padding(&parent.tiling_direction())?;

          return $crate::traits::accordion_child_rect(
            self.id(),
            &parent,
            &parent_rect,
            padding,
          );
        }

        let direction = parent.tiling_direction();
        let (horizontal_gap, vertical_gap) = self.inner_gaps()?;
        let inner_gap = match direction {
          TilingDirection::Vertical => vertical_gap,
          TilingDirection::Horizontal => horizontal_gap,
        };

        let siblings = parent.tiling_children().collect::<Vec<_>>();
        let my_index = siblings
          .iter()
          .position(|child| child.id() == self.id())
          .context("Child not found in parent tiling children.")?;
        let weights = siblings
          .iter()
          .map(|child| child.tiling_size())
          .collect::<Vec<_>>();
        let min_lengths = siblings
          .iter()
          .map(|child| {
            $crate::traits::min_tiling_length(child, &direction)
          })
          .collect::<Vec<_>>();

        #[allow(
          clippy::cast_possible_truncation,
          clippy::cast_possible_wrap
        )]
        let gap_total =
          inner_gap * siblings.len().saturating_sub(1) as i32;
        #[allow(
          clippy::cast_possible_truncation,
          clippy::cast_possible_wrap
        )]
        let (x, y, width, height) = match direction {
          TilingDirection::Vertical => {
            let available_height = parent_rect.height() - gap_total;
            let lengths = $crate::traits::distribute_tile_lengths(
              available_height,
              &weights,
              &min_lengths,
            );
            let offset: i32 = lengths[..my_index].iter().sum::<i32>()
              + inner_gap * my_index as i32;
            (
              parent_rect.x(),
              parent_rect.y() + offset,
              parent_rect.width(),
              lengths[my_index],
            )
          }
          TilingDirection::Horizontal => {
            let available_width = parent_rect.width() - gap_total;
            let lengths = $crate::traits::distribute_tile_lengths(
              available_width,
              &weights,
              &min_lengths,
            );
            let offset: i32 = lengths[..my_index].iter().sum::<i32>()
              + inner_gap * my_index as i32;
            (
              parent_rect.x() + offset,
              parent_rect.y(),
              lengths[my_index],
              parent_rect.height(),
            )
          }
        };

        Ok(Rect::from_xy(x, y, width, height))
      }
    }
  };
}

#[cfg(test)]
mod tests {
  use wm_common::{TilingDirection, TilingLayout};

  use crate::{
    commands::container::set_focused_descendant,
    models::{Monitor, NonTilingWindow, TilingWindow, Workspace},
    test_utils::{
      MOCK_MONITOR_HEIGHT, MOCK_MONITOR_WIDTH, MOCK_TASKBAR_HEIGHT,
    },
    traits::{PositionGetters, TilingDirectionGetters},
  };

  /// Default `accordion_padding` of `GapsConfig`.
  const PADDING: i32 = 30;

  /// Creates a monitor with a workspace that has three tiling windows in
  /// an accordion layout.
  fn mock_accordion(
    tiling_direction: TilingDirection,
  ) -> (Monitor, Vec<TilingWindow>) {
    let windows = (0..3)
      .map(|_| TilingWindow::mock().call())
      .collect::<Vec<_>>();

    let workspace = Workspace::mock()
      .tiling_direction(tiling_direction)
      .tiling_containers(windows.iter().cloned().map(Into::into).collect())
      .call();

    workspace.set_tiling_layout(TilingLayout::Accordion);

    let monitor = Monitor::mock().workspaces(vec![workspace]).call();

    (monitor, windows)
  }

  /// Gets the (start, length) of each window along the horizontal axis.
  fn horizontal_spans(windows: &[TilingWindow]) -> Vec<(i32, i32)> {
    windows
      .iter()
      .map(|window| {
        let rect = window.to_rect().unwrap();
        (rect.x(), rect.width())
      })
      .collect()
  }

  #[test]
  fn insets_focused_middle_window() {
    let (_monitor, windows) = mock_accordion(TilingDirection::Horizontal);
    set_focused_descendant(&windows[1].clone().into(), None);

    let width = MOCK_MONITOR_WIDTH;

    assert_eq!(
      horizontal_spans(&windows),
      vec![
        (0, width - PADDING),
        (PADDING, width - 2 * PADDING),
        (PADDING, width - PADDING),
      ]
    );
  }

  #[test]
  fn insets_focused_first_window() {
    let (_monitor, windows) = mock_accordion(TilingDirection::Horizontal);
    set_focused_descendant(&windows[0].clone().into(), None);

    let width = MOCK_MONITOR_WIDTH;

    assert_eq!(
      horizontal_spans(&windows),
      vec![
        (0, width - PADDING),
        (2 * PADDING, width - 2 * PADDING),
        (PADDING, width - PADDING),
      ]
    );
  }

  #[test]
  fn positions_children_when_non_tiling_window_was_focused_last() {
    // E.g. after one accordion window is made fullscreen. This used to
    // hang, since `child_focus_order` kept returning the non-tiling
    // window.
    let windows = (0..2)
      .map(|_| TilingWindow::mock().call())
      .collect::<Vec<_>>();
    let fullscreen_window = NonTilingWindow::mock().call();

    let workspace = Workspace::mock()
      .tiling_containers(windows.iter().cloned().map(Into::into).collect())
      .non_tiling_windows(vec![fullscreen_window.clone()])
      .call();
    workspace.set_tiling_layout(TilingLayout::Accordion);
    let _monitor = Monitor::mock().workspaces(vec![workspace]).call();

    set_focused_descendant(&windows[1].clone().into(), None);
    set_focused_descendant(&fullscreen_window.into(), None);

    // The last focused tiling child is inset.
    assert_eq!(
      horizontal_spans(&windows),
      vec![
        (0, MOCK_MONITOR_WIDTH - PADDING),
        (PADDING, MOCK_MONITOR_WIDTH - PADDING)
      ]
    );
  }

  #[test]
  fn fills_parent_across_tiling_direction() {
    let (_monitor, windows) = mock_accordion(TilingDirection::Vertical);
    set_focused_descendant(&windows[2].clone().into(), None);

    let height = MOCK_MONITOR_HEIGHT - MOCK_TASKBAR_HEIGHT;

    for window in &windows {
      let rect = window.to_rect().unwrap();
      assert_eq!((rect.x(), rect.width()), (0, MOCK_MONITOR_WIDTH));
    }

    let focused = windows[2].to_rect().unwrap();
    assert_eq!(
      (focused.y(), focused.height()),
      (PADDING, height - PADDING)
    );
  }

  #[test]
  fn distribute_tile_lengths_unconstrained_equal_thirds() {
    let lengths = super::distribute_tile_lengths(
      1868,
      &[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
      &[0, 0, 0],
    );
    assert_eq!(lengths.iter().sum::<i32>(), 1868);
    assert!(lengths.iter().all(|&l| (622..=623).contains(&l)));
  }

  #[test]
  fn distribute_tile_lengths_respects_single_min_constraint() {
    let lengths = super::distribute_tile_lengths(
      1868,
      &[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
      &[800, 0, 0],
    );
    assert_eq!(lengths, vec![800, 534, 534]);
  }

  #[test]
  fn distribute_tile_lengths_respects_multiple_min_constraints() {
    let lengths = super::distribute_tile_lengths(
      1868,
      &[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
      &[800, 700, 0],
    );
    assert_eq!(lengths, vec![800, 700, 368]);
  }

  #[test]
  fn distribute_tile_lengths_handles_over_constrained_sum() {
    let lengths = super::distribute_tile_lengths(
      1868,
      &[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
      &[900, 900, 900],
    );
    assert_eq!(lengths.iter().sum::<i32>(), 1868);
    assert!(lengths.iter().all(|&l| l > 0));
  }

  #[test]
  fn distribute_tile_lengths_preserves_unequal_unconstrained_weights() {
    let lengths =
      super::distribute_tile_lengths(1000, &[0.5, 0.25, 0.25], &[0, 0, 0]);
    assert_eq!(lengths, vec![500, 250, 250]);
  }
}
