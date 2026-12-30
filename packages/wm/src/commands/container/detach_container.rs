use anyhow::Context;

use super::{
  flatten_split_container,
  resize_tiling_container::redistribute_tiling_size,
};
use crate::{
  models::Container,
  traits::{CommonGetters, TilingSizeGetters},
};

/// Removes a container from the tree.
///
/// If the container is a tiling container, the siblings will be resized to
/// fill the freed up space. Will flatten empty parent split containers.
#[allow(clippy::needless_pass_by_value)]
pub fn detach_container(child_to_remove: Container) -> anyhow::Result<()> {
  // Flatten the parent split container if it'll be empty after removing
  // the child.
  if let Some(split_parent) = child_to_remove
    .parent()
    .and_then(|parent| parent.as_split().cloned())
  {
    if split_parent.child_count() == 1 {
      flatten_split_container(split_parent)?;
    }
  }

  let parent = child_to_remove.parent().context("No parent.")?;

  parent
    .borrow_children_mut()
    .retain(|c| c.id() != child_to_remove.id());

  parent
    .borrow_child_focus_order_mut()
    .retain(|id| *id != child_to_remove.id());

  *child_to_remove.borrow_parent_mut() = None;

  // Resize the siblings if it is a tiling container.
  if let Ok(child_to_remove) = child_to_remove.as_tiling_container() {
    let tiling_siblings = parent.tiling_children().collect::<Vec<_>>();
    redistribute_tiling_size(
      &tiling_siblings,
      child_to_remove.tiling_size(),
    );
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use super::detach_container;
  use crate::{
    models::{SplitContainer, Workspace},
    traits::{TilingSizeGetters, MIN_TILING_SIZE},
  };

  #[test]
  fn detaching_a_tile_gives_all_space_to_a_minimum_sibling() {
    let removed = SplitContainer::mock().call();
    let remaining = SplitContainer::mock().call();
    let _workspace = Workspace::mock()
      .tiling_containers(vec![
        removed.clone().into(),
        remaining.clone().into(),
      ])
      .call();
    removed.set_tiling_size(0.99);
    remaining.set_tiling_size(MIN_TILING_SIZE);

    detach_container(removed.into()).unwrap();

    assert!((remaining.tiling_size() - 1.0).abs() < f32::EPSILON);
  }
}
