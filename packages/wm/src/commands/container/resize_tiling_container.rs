use crate::{
  models::TilingContainer,
  traits::{CommonGetters, TilingSizeGetters, MIN_TILING_SIZE},
};

pub fn resize_tiling_container(
  container_to_resize: &TilingContainer,
  target_size: f32,
) {
  let tiling_siblings =
    container_to_resize.tiling_siblings().collect::<Vec<_>>();

  // Ignore cases where the container is the only child.
  if tiling_siblings.is_empty() {
    container_to_resize.set_tiling_size(1.);
    return;
  }

  // Prevent the container from being smaller than the minimum size, and
  // larger than the space available from sibling containers.
  #[allow(clippy::cast_precision_loss)]
  let clamped_target_size = target_size.clamp(
    MIN_TILING_SIZE,
    1. - (tiling_siblings.len() as f32 * MIN_TILING_SIZE),
  );

  let freed = container_to_resize.tiling_size() - clamped_target_size;
  container_to_resize.set_tiling_size(clamped_target_size);
  redistribute_tiling_size(&tiling_siblings, freed);
}

/// Give siblings the freed space, or take space from them for a growing
/// tile. Only the part above the minimum can shrink.
pub(super) fn redistribute_tiling_size(
  siblings: &[TilingContainer],
  delta: f32,
) {
  if siblings.is_empty() {
    return;
  }

  let spare = |sibling: &TilingContainer| {
    (sibling.tiling_size() - MIN_TILING_SIZE).max(0.0)
  };
  let available: f32 = siblings.iter().map(spare).sum();

  for sibling in siblings {
    #[allow(clippy::cast_precision_loss)]
    let weight = if available > 0.0 {
      spare(sibling) / available
    } else {
      // All siblings are at the minimum, so none has a larger claim.
      1.0 / siblings.len() as f32
    };

    sibling.set_tiling_size(
      (sibling.tiling_size() + weight * delta).max(MIN_TILING_SIZE),
    );
  }
}

#[cfg(test)]
mod tests {
  use super::resize_tiling_container;
  use crate::{
    models::{SplitContainer, Workspace},
    traits::{TilingSizeGetters, MIN_TILING_SIZE},
  };

  #[test]
  fn shrinking_a_tile_gives_space_back_to_a_minimum_sibling() {
    let large = SplitContainer::mock().call();
    let small = SplitContainer::mock().call();
    let _workspace = Workspace::mock()
      .tiling_containers(vec![large.clone().into(), small.clone().into()])
      .call();
    large.set_tiling_size(0.99);
    small.set_tiling_size(MIN_TILING_SIZE);

    resize_tiling_container(&large.clone().into(), 0.5);

    assert!((large.tiling_size() - 0.5).abs() < f32::EPSILON);
    assert!((small.tiling_size() - 0.5).abs() < f32::EPSILON);
  }

  #[test]
  fn shrinking_a_tile_divides_space_evenly_at_the_minimum() {
    let large = SplitContainer::mock().call();
    let left = SplitContainer::mock().call();
    let right = SplitContainer::mock().call();
    let _workspace = Workspace::mock()
      .tiling_containers(vec![
        large.clone().into(),
        left.clone().into(),
        right.clone().into(),
      ])
      .call();
    large.set_tiling_size(0.98);
    left.set_tiling_size(MIN_TILING_SIZE);
    right.set_tiling_size(MIN_TILING_SIZE);

    resize_tiling_container(&large.into(), 0.5);

    assert!((left.tiling_size() - 0.25).abs() < f32::EPSILON);
    assert!((right.tiling_size() - 0.25).abs() < f32::EPSILON);
  }

  #[test]
  fn resizing_distributes_only_space_above_the_minimum() {
    let large = SplitContainer::mock().call();
    let left = SplitContainer::mock().call();
    let right = SplitContainer::mock().call();
    let _workspace = Workspace::mock()
      .tiling_containers(vec![
        large.clone().into(),
        left.clone().into(),
        right.clone().into(),
      ])
      .call();
    large.set_tiling_size(0.38);
    left.set_tiling_size(0.21);
    right.set_tiling_size(0.41);

    resize_tiling_container(&large.clone().into(), 0.68);

    assert!((left.tiling_size() - 0.11).abs() < f32::EPSILON);
    assert!((right.tiling_size() - 0.21).abs() < f32::EPSILON);

    resize_tiling_container(&large.into(), 1.0);
    assert!(left.tiling_size() >= MIN_TILING_SIZE);
    assert!(right.tiling_size() >= MIN_TILING_SIZE);
  }
}
