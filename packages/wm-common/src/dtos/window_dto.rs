use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wm_platform::{Rect, RectDelta};

use crate::{ActiveDrag, DisplayState, WindowState};

/// User-friendly representation of a tiling or non-tiling window.
///
/// Used for IPC and debug logging.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowDto {
  pub id: Uuid,
  pub parent_id: Option<Uuid>,
  pub has_focus: bool,
  pub tiling_size: Option<f32>,
  pub width: i32,
  pub height: i32,
  pub x: i32,
  pub y: i32,
  pub state: WindowState,
  pub prev_state: Option<WindowState>,
  pub display_state: DisplayState,
  pub border_delta: RectDelta,
  pub floating_placement: Rect,
  pub handle: isize,
  /// Kept out of `Debug`, and so out of logs: it can hold private text.
  pub title: String,
  #[cfg(target_os = "windows")]
  pub class_name: String,
  pub process_name: String,
  pub active_drag: Option<ActiveDrag>,
  /// Whether the window has requested attention since it was last
  /// focused.
  pub is_urgent: bool,
}

impl fmt::Debug for WindowDto {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut s = f.debug_struct("WindowDto");
    s.field("id", &self.id)
      .field("parent_id", &self.parent_id)
      .field("has_focus", &self.has_focus)
      .field("tiling_size", &self.tiling_size)
      .field("width", &self.width)
      .field("height", &self.height)
      .field("x", &self.x)
      .field("y", &self.y)
      .field("state", &self.state)
      .field("prev_state", &self.prev_state)
      .field("display_state", &self.display_state)
      .field("border_delta", &self.border_delta)
      .field("floating_placement", &self.floating_placement)
      .field("handle", &self.handle)
      .field("title", &"<redacted>");
    #[cfg(target_os = "windows")]
    s.field("class_name", &self.class_name);
    s.field("process_name", &self.process_name)
      .field("active_drag", &self.active_drag)
      .field("is_urgent", &self.is_urgent)
      .finish()
  }
}

#[cfg(test)]
mod tests {
  use uuid::Uuid;
  use wm_platform::{LengthValue, Rect, RectDelta};

  use super::WindowDto;
  use crate::{DisplayState, WindowState};

  #[test]
  fn debug_redacts_window_title() {
    let secret = "PrivateBankAccount-987654";
    let dto = WindowDto {
      id: Uuid::nil(),
      parent_id: None,
      has_focus: true,
      tiling_size: Some(1.0),
      width: 800,
      height: 600,
      x: 0,
      y: 0,
      state: WindowState::Tiling,
      prev_state: None,
      display_state: DisplayState::Shown,
      border_delta: RectDelta::new(
        LengthValue::from_px(0),
        LengthValue::from_px(0),
        LengthValue::from_px(0),
        LengthValue::from_px(0),
      ),
      floating_placement: Rect::from_xy(0, 0, 800, 600),
      handle: 1,
      title: secret.to_string(),
      #[cfg(target_os = "windows")]
      class_name: "TestClass".to_string(),
      process_name: "test".to_string(),
      active_drag: None,
      is_urgent: false,
    };

    let debug = format!("{dto:?}");
    assert!(!debug.contains(secret));
    assert!(debug.contains("<redacted>"));
  }
}
