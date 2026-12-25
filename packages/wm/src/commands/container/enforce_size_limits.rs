use wm_common::{GapsConfig, TilingDirection, TilingLayout, WmEvent};

use super::{flatten_child_split_containers, wrap_in_split_container};
use crate::{
  models::{
    DirectionContainer, SplitContainer, TilingContainer, Workspace,
  },
  traits::{
    min_tiling_length, CommonGetters, PositionGetters,
    TilingDirectionGetters, TilingSizeGetters,
  },
  wm_state::WmState,
};

/// Resolves tiling size-limit overflows across `workspace` using the
/// 3-tier fallback policy:
/// 1. Redistribute space from unconstrained siblings (handled by
///    `distribute_tile_lengths_with_bounds` during rect calculation).
/// 2. Split onto the perpendicular axis (`H` <-> `V`, e.g. `H[A, B, C]` ->
///    `H[A, V[B, C]]`) when the cross-axis still has room.
/// 3. Switch the saturated container to `Accordion` (marking it automatic
///    so it reverts to `Tiles` once space frees up).
pub fn enforce_size_limits(
  workspace: &Workspace,
  state: &mut WmState,
) -> anyhow::Result<bool> {
  let gaps_config = workspace.gaps_config();
  let mut changed = false;

  let child_splits = workspace
    .tiling_children()
    .filter_map(|child| child.as_split().cloned())
    .collect::<Vec<_>>();
  for split in child_splits {
    changed |=
      resolve_direction_container(&split.into(), &gaps_config, state)?;
  }

  changed |= resolve_direction_container(
    &workspace.clone().into(),
    &gaps_config,
    state,
  )?;

  Ok(changed)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn inner_gap_for(
  children: &[TilingContainer],
  direction: &TilingDirection,
) -> i32 {
  children
    .first()
    .and_then(|child| child.inner_gaps().ok())
    .map_or(0, |(h, v)| match direction {
      TilingDirection::Horizontal => h,
      TilingDirection::Vertical => v,
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn total_min_along(
  children: &[TilingContainer],
  direction: &TilingDirection,
  inner_gap: i32,
) -> i32 {
  if children.is_empty() {
    return 0;
  }
  let gap_total = inner_gap * children.len().saturating_sub(1) as i32;
  children
    .iter()
    .map(|c| min_tiling_length(c, direction))
    .sum::<i32>()
    + gap_total
}

fn axis_length(
  avail_w: i32,
  avail_h: i32,
  direction: &TilingDirection,
) -> i32 {
  match direction {
    TilingDirection::Horizontal => avail_w,
    TilingDirection::Vertical => avail_h,
  }
}

fn fits_along(
  children: &[TilingContainer],
  direction: &TilingDirection,
  avail_w: i32,
  avail_h: i32,
) -> bool {
  let gap = inner_gap_for(children, direction);
  total_min_along(children, direction, gap)
    <= axis_length(avail_w, avail_h, direction)
}

/// Evaluates a candidate split grouping `(i, i + 1)` into a perpendicular
/// container, returning the resulting total minimum along `dir` if the
/// pair fits on `cross` and reduces `dir`.
fn evaluate_pair(
  children: &[TilingContainer],
  i: usize,
  dir: &TilingDirection,
  cross: &TilingDirection,
  dir_gap: i32,
  cross_gap: i32,
  avail_cross: i32,
) -> Option<i32> {
  let pair_cross = min_tiling_length(&children[i], cross)
    + min_tiling_length(&children[i + 1], cross)
    + cross_gap;
  if pair_cross > avail_cross {
    return None;
  }

  let current_pair_dir = min_tiling_length(&children[i], dir)
    + min_tiling_length(&children[i + 1], dir)
    + dir_gap;
  let merged_pair_dir = min_tiling_length(&children[i], dir)
    .max(min_tiling_length(&children[i + 1], dir));
  if merged_pair_dir >= current_pair_dir {
    return None;
  }

  let current_total = total_min_along(children, dir, dir_gap);
  Some(current_total - current_pair_dir + merged_pair_dir)
}

fn set_layout_with_event(
  dc: &DirectionContainer,
  layout: TilingLayout,
  auto_accordion: bool,
  state: &mut WmState,
) -> anyhow::Result<()> {
  dc.set_tiling_layout(layout.clone());
  dc.set_auto_accordion(auto_accordion);
  state.emit_event(WmEvent::TilingLayoutChanged {
    direction_container: dc.to_dto()?,
    new_tiling_layout: layout,
  });
  Ok(())
}

fn set_direction_with_event(
  dc: &DirectionContainer,
  direction: TilingDirection,
  state: &mut WmState,
) -> anyhow::Result<()> {
  dc.set_tiling_direction(direction.clone());
  state.emit_event(WmEvent::TilingDirectionChanged {
    direction_container: dc.to_dto()?,
    new_tiling_direction: direction,
  });
  Ok(())
}

fn try_perpendicular_split(
  dc: &DirectionContainer,
  dir: &TilingDirection,
  cross: &TilingDirection,
  avail_w: i32,
  avail_h: i32,
  gaps_config: &GapsConfig,
  state: &mut WmState,
) -> anyhow::Result<bool> {
  let mut changed = false;
  let mut children = dc.tiling_children().collect::<Vec<_>>();
  let max_steps = children.len();

  for _ in 0..max_steps {
    if fits_along(&children, dir, avail_w, avail_h) || children.len() < 2 {
      return Ok(changed);
    }

    let dir_gap = inner_gap_for(&children, dir);
    let cross_gap = inner_gap_for(&children, cross);
    let avail_dir = axis_length(avail_w, avail_h, dir);
    let avail_cross = axis_length(avail_w, avail_h, cross);

    let mut fitting_pair: Option<usize> = None;
    let mut best_pair: Option<(usize, i32)> = None;

    for i in (0..children.len() - 1).rev() {
      let Some(new_total) = evaluate_pair(
        &children,
        i,
        dir,
        cross,
        dir_gap,
        cross_gap,
        avail_cross,
      ) else {
        continue;
      };

      if new_total <= avail_dir {
        fitting_pair = Some(i);
        break;
      }
      if best_pair.is_none_or(|(_, best)| new_total < best) {
        best_pair = Some((i, new_total));
      }
    }

    let Some(pair_idx) = fitting_pair.or_else(|| {
      if fits_along(&children, cross, avail_w, avail_h) {
        None
      } else {
        best_pair.map(|(idx, _)| idx)
      }
    }) else {
      if fits_along(&children, cross, avail_w, avail_h) {
        set_direction_with_event(dc, cross.clone(), state)?;
        return Ok(true);
      }
      break;
    };

    let split = SplitContainer::new(cross.clone(), gaps_config.clone());
    let target_parent = dc.clone().into();
    let pair =
      [children[pair_idx].clone(), children[pair_idx + 1].clone()];
    wrap_in_split_container(&split, &target_parent, &pair)?;
    changed = true;
    children = dc.tiling_children().collect::<Vec<_>>();
  }

  Ok(changed)
}

fn resolve_direction_container(
  dc: &DirectionContainer,
  gaps_config: &GapsConfig,
  state: &mut WmState,
) -> anyhow::Result<bool> {
  let mut changed = false;

  // Recurse bottom-up so inner splits shrink their effective minimum
  // before their parent decides whether to split or switch to accordion.
  let nested_splits = dc
    .tiling_children()
    .filter_map(|child| child.as_split().cloned())
    .collect::<Vec<_>>();
  for split in nested_splits {
    changed |=
      resolve_direction_container(&split.into(), gaps_config, state)?;
  }

  let rect = dc.to_rect()?;
  let (avail_w, avail_h) = (rect.width(), rect.height());
  let children = dc.tiling_children().collect::<Vec<_>>();

  if children.len() <= 1 {
    if dc.is_auto_accordion() {
      set_layout_with_event(dc, TilingLayout::Tiles, false, state)?;
      return Ok(true);
    }
    return Ok(changed);
  }

  if dc.tiling_layout() == TilingLayout::Accordion {
    if dc.is_auto_accordion()
      && fits_along(&children, &dc.tiling_direction(), avail_w, avail_h)
    {
      set_layout_with_event(dc, TilingLayout::Tiles, false, state)?;
      return Ok(true);
    }
    return Ok(changed);
  }

  let dir = dc.tiling_direction();
  let cross = dir.inverse();
  if fits_along(&children, &dir, avail_w, avail_h) {
    return Ok(changed);
  }

  // Tier 2a: 2 children overflowing `dir` flip cleanly onto `cross`.
  if children.len() == 2 {
    if fits_along(&children, &cross, avail_w, avail_h) {
      set_direction_with_event(dc, cross, state)?;
      if let Some(parent) = dc.parent() {
        if matches!(dc, DirectionContainer::Split(_)) {
          flatten_child_split_containers(&parent)?;
        }
      }
      return Ok(true);
    }

    set_layout_with_event(dc, TilingLayout::Accordion, true, state)?;
    return Ok(true);
  }

  // Tier 2b: for 3+ children, prefer wrapping the rightmost contiguous
  // pair into a perpendicular split (e.g. `H[A, B, C]` -> `H[A, V[B, C]]`)
  // so every window stays visible with zero overlap.
  changed |= try_perpendicular_split(
    dc,
    &dir,
    &cross,
    avail_w,
    avail_h,
    gaps_config,
    state,
  )?;

  // Tier 3: both axes remain saturated — fall back to auto-accordion.
  let updated_children = dc.tiling_children().collect::<Vec<_>>();
  if !fits_along(
    &updated_children,
    &dc.tiling_direction(),
    avail_w,
    avail_h,
  ) {
    set_layout_with_event(dc, TilingLayout::Accordion, true, state)?;
    changed = true;
  }

  Ok(changed)
}

#[cfg(test)]
mod tests {
  use tokio::sync::mpsc;
  use wm_common::{GapsConfig, TilingDirection, TilingLayout};
  use wm_platform::Dispatcher;

  use super::enforce_size_limits;
  use crate::{
    commands::container::attach_container,
    models::{Monitor, TilingWindow, Workspace},
    traits::{CommonGetters, TilingDirectionGetters, WindowGetters},
    wm_state::WmState,
  };

  fn mock_state() -> WmState {
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let (exit_tx, _exit_rx) = mpsc::unbounded_channel();
    WmState::new(Dispatcher::mock(), event_tx, exit_tx)
  }

  fn window_with_mins(min_w: i32, min_h: i32) -> TilingWindow {
    let win = TilingWindow::mock().call();
    win.update_native_properties(|p| {
      p.min_tiling_width = (min_w > 0).then_some(min_w);
      p.min_tiling_height = (min_h > 0).then_some(min_h);
    });
    win
  }

  fn attach_workspace(
    state: &WmState,
    windows: Vec<TilingWindow>,
  ) -> Workspace {
    let workspace = Workspace::mock()
      .tiling_direction(TilingDirection::Horizontal)
      .gaps_config(GapsConfig::default())
      .tiling_containers(windows.into_iter().map(Into::into).collect())
      .call();
    let monitor =
      Monitor::mock().workspaces(vec![workspace.clone()]).call();
    attach_container(
      &monitor.into(),
      &state.root_container.clone().into(),
      None,
    )
    .expect("attach monitor");
    workspace
  }

  #[test]
  fn tier1_keeps_flat_tiles_when_unconstrained_siblings_absorb_min() {
    let mut state = mock_state();
    let workspace = attach_workspace(
      &state,
      vec![
        window_with_mins(800, 400),
        window_with_mins(0, 0),
        window_with_mins(0, 0),
      ],
    );

    let changed =
      enforce_size_limits(&workspace, &mut state).expect("enforce");
    assert!(!changed);
    assert_eq!(workspace.tiling_layout(), TilingLayout::Tiles);
    assert_eq!(workspace.children().len(), 3);
    assert!(workspace.children().iter().all(|c| !c.is_split()));
  }

  #[test]
  fn tier2_flips_two_over_budget_windows_to_perpendicular_axis() {
    let mut state = mock_state();
    // Mock monitor working area is 1680x1000. 900+900 > 1680 horizontally,
    // 400+400 <= 1000 vertically.
    let workspace = attach_workspace(
      &state,
      vec![window_with_mins(900, 400), window_with_mins(900, 400)],
    );

    let changed =
      enforce_size_limits(&workspace, &mut state).expect("enforce");
    assert!(changed);
    assert_eq!(workspace.tiling_layout(), TilingLayout::Tiles);
    assert_eq!(workspace.tiling_direction(), TilingDirection::Vertical);
    assert_eq!(workspace.children().len(), 2);
  }

  #[test]
  fn tier2_wraps_trailing_pair_into_perpendicular_split_for_three_windows()
  {
    let mut state = mock_state();
    let a = window_with_mins(800, 400);
    let b = window_with_mins(800, 400);
    let c = window_with_mins(800, 400);
    let workspace =
      attach_workspace(&state, vec![a.clone(), b.clone(), c.clone()]);

    let changed =
      enforce_size_limits(&workspace, &mut state).expect("enforce");
    assert!(changed);
    assert_eq!(workspace.tiling_layout(), TilingLayout::Tiles);
    assert_eq!(workspace.tiling_direction(), TilingDirection::Horizontal);
    let children = workspace.children();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].id(), a.id());
    let split = children[1].as_split().expect("perpendicular V split");
    assert_eq!(split.tiling_direction(), TilingDirection::Vertical);
    let split_ids: Vec<_> =
      split.children().iter().map(CommonGetters::id).collect();
    assert_eq!(split_ids, vec![b.id(), c.id()]);
  }

  #[test]
  fn tier3_switches_to_auto_accordion_when_both_axes_saturated_and_reverts(
  ) {
    let mut state = mock_state();
    let a = window_with_mins(900, 600);
    let b = window_with_mins(900, 600);
    let workspace = attach_workspace(&state, vec![a.clone(), b.clone()]);

    let changed =
      enforce_size_limits(&workspace, &mut state).expect("enforce");
    assert!(changed);
    assert_eq!(workspace.tiling_layout(), TilingLayout::Accordion);
    assert!(workspace.is_auto_accordion());

    // Free space by shrinking minimums so the container fits in H-tiles.
    a.update_native_properties(|p| p.min_tiling_width = Some(600));
    b.update_native_properties(|p| p.min_tiling_width = Some(600));
    let reverted =
      enforce_size_limits(&workspace, &mut state).expect("revert");
    assert!(reverted);
    assert_eq!(workspace.tiling_layout(), TilingLayout::Tiles);
    assert!(!workspace.is_auto_accordion());
  }

  #[test]
  fn tier3_switches_three_saturated_windows_to_auto_accordion() {
    let mut state = mock_state();
    let workspace = attach_workspace(
      &state,
      vec![
        window_with_mins(900, 600),
        window_with_mins(900, 600),
        window_with_mins(900, 600),
      ],
    );

    let changed =
      enforce_size_limits(&workspace, &mut state).expect("enforce");
    assert!(changed);
    assert_eq!(workspace.tiling_layout(), TilingLayout::Accordion);
    assert!(workspace.is_auto_accordion());
  }

  #[test]
  fn preserves_manual_accordion_even_when_windows_fit() {
    let mut state = mock_state();
    let workspace = attach_workspace(
      &state,
      vec![window_with_mins(300, 300), window_with_mins(300, 300)],
    );
    workspace.set_tiling_layout(TilingLayout::Accordion);
    assert!(!workspace.is_auto_accordion());

    let changed =
      enforce_size_limits(&workspace, &mut state).expect("enforce");
    assert!(!changed);
    assert_eq!(workspace.tiling_layout(), TilingLayout::Accordion);
  }
}
