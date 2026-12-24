#[cfg(target_os = "windows")]
use std::{
  collections::HashSet,
  sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, PoisonError,
  },
};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

#[cfg(target_os = "windows")]
use crate::platform_impl;
use crate::{NativeWindow, WindowId};
#[cfg(any(target_os = "windows", test))]
use crate::{Point, Rect};

/// Modifier key that must be held for left-drag to grab and move a window.
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GrabModifier {
  #[default]
  Lwin,
  Win,
  Alt,
}

/// How a grab gesture ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrabEnd {
  /// Left mouse button was released.
  Released,

  /// Escape was pressed; window returns to where it started.
  Cancelled,

  /// Release could not be observed (e.g. desktop switch / UAC / lock).
  Lost,
}

/// Event emitted by [`GrabListener`] for move-only window grabs.
#[derive(Clone, Debug)]
pub enum GrabEvent {
  /// A left-button press with the configured modifier started moving
  /// `window`.
  Started { window: NativeWindow },

  /// The grab of `window` ended. On Windows, the mover thread's final
  /// reposition has already landed before this event is sent.
  Ended { window: NativeWindow, end: GrabEnd },
}

/// Configuration for [`GrabListener`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrabSettings {
  pub modifier: GrabModifier,
}

/// Pure state machine tracking a single move-only grab gesture.
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Default)]
pub(crate) struct GrabTracker {
  held: Option<HeldGrab>,
}

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Debug)]
struct HeldGrab {
  window: WindowId,
  start_window_pos: Point,
  start_cursor: Point,
  is_live: bool,
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MoveOutcome {
  Pass,
  MoveWindow { window: WindowId, position: Point },
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReleaseOutcome {
  Pass,
  Swallow {
    window: WindowId,
    restore: Option<Point>,
    was_live: bool,
  },
}

#[cfg(any(target_os = "windows", test))]
impl GrabTracker {
  pub(crate) fn holds_left(&self) -> bool {
    self.held.is_some()
  }

  pub(crate) fn is_live(&self) -> bool {
    self.held.as_ref().is_some_and(|h| h.is_live)
  }

  pub(crate) fn begin(
    &mut self,
    window: WindowId,
    window_rect: &Rect,
    cursor: &Point,
  ) {
    self.held = Some(HeldGrab {
      window,
      start_window_pos: Point {
        x: window_rect.left,
        y: window_rect.top,
      },
      start_cursor: cursor.clone(),
      is_live: true,
    });
  }

  pub(crate) fn moved(&mut self, cursor: &Point) -> MoveOutcome {
    let Some(held) = self.held.as_ref().filter(|h| h.is_live) else {
      return MoveOutcome::Pass;
    };

    let dx = cursor.x - held.start_cursor.x;
    let dy = cursor.y - held.start_cursor.y;
    MoveOutcome::MoveWindow {
      window: held.window,
      position: Point {
        x: held.start_window_pos.x + dx,
        y: held.start_window_pos.y + dy,
      },
    }
  }

  pub(crate) fn cancel(&mut self) -> Option<(WindowId, Point)> {
    let held = self.held.as_mut()?;
    if !held.is_live {
      return None;
    }
    held.is_live = false;
    Some((held.window, held.start_window_pos.clone()))
  }

  pub(crate) fn end_live(&mut self) -> Option<WindowId> {
    let held = self.held.as_mut()?;
    if !held.is_live {
      return None;
    }
    held.is_live = false;
    Some(held.window)
  }

  pub(crate) fn released(&mut self) -> ReleaseOutcome {
    let Some(held) = self.held.take() else {
      return ReleaseOutcome::Pass;
    };
    ReleaseOutcome::Swallow {
      window: held.window,
      restore: None,
      was_live: held.is_live,
    }
  }

  pub(crate) fn drop_held(&mut self) -> Option<(WindowId, bool)> {
    let held = self.held.take()?;
    Some((held.window, held.is_live))
  }
}

#[cfg(target_os = "windows")]
pub(crate) struct GrabShared {
  pub(crate) armed: AtomicBool,
  pub(crate) settings: Mutex<Option<GrabSettings>>,
  pub(crate) windows: Mutex<HashSet<WindowId>>,
  pub(crate) tracker: Mutex<GrabTracker>,
  pub(crate) is_held: AtomicBool,
  pub(crate) event_tx: mpsc::UnboundedSender<GrabEvent>,
}

#[cfg(target_os = "windows")]
impl GrabShared {
  pub(crate) fn tracker(&self) -> std::sync::MutexGuard<'_, GrabTracker> {
    self.tracker.lock().unwrap_or_else(PoisonError::into_inner)
  }

  pub(crate) fn press(
    &self,
    cursor: &Point,
    window_at: impl FnOnce() -> Option<(WindowId, Rect)>,
    is_modifier_down: impl FnOnce(GrabModifier) -> bool,
  ) -> Option<WindowId> {
    if !self.armed.load(Ordering::Relaxed) {
      return None;
    }

    let modifier = self
      .settings
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()?
      .modifier;

    if !is_modifier_down(modifier) {
      return None;
    }

    let (window, rect) = window_at()?;
    let is_grabbable = self
      .windows
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .contains(&window);

    if !is_grabbable {
      return None;
    }

    self.tracker().begin(window, &rect, cursor);
    self.is_held.store(true, Ordering::Relaxed);
    Some(window)
  }
}

/// System-wide move-only grab listener (single `WH_MOUSE_LL` hook thread
/// on Windows, no-op on other platforms).
pub struct GrabListener {
  #[cfg(target_os = "windows")]
  shared: Arc<GrabShared>,
  #[cfg(target_os = "windows")]
  hook: Option<platform_impl::GrabHook>,
  #[cfg(target_os = "windows")]
  is_draining: bool,
  event_rx: mpsc::UnboundedReceiver<GrabEvent>,
}

impl GrabListener {
  #[must_use]
  pub fn new() -> Self {
    let (event_tx, event_rx) = mpsc::unbounded_channel();

    #[cfg(target_os = "windows")]
    let shared = Arc::new(GrabShared {
      armed: AtomicBool::new(false),
      settings: Mutex::new(None),
      windows: Mutex::default(),
      tracker: Mutex::default(),
      is_held: AtomicBool::new(false),
      event_tx,
    });
    #[cfg(not(target_os = "windows"))]
    let _ = event_tx;

    Self {
      #[cfg(target_os = "windows")]
      shared,
      #[cfg(target_os = "windows")]
      hook: None,
      #[cfg(target_os = "windows")]
      is_draining: false,
      event_rx,
    }
  }

  #[cfg_attr(
    not(target_os = "windows"),
    allow(clippy::needless_pass_by_value)
  )]
  pub fn configure(&mut self, settings: Option<GrabSettings>) {
    #[cfg(target_os = "windows")]
    {
      let is_on = settings.is_some();
      *self
        .shared
        .settings
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = settings;

      if is_on {
        self.is_draining = false;
        if self.hook.is_none() {
          match platform_impl::GrabHook::new(self.shared.clone()) {
            Ok(hook) => self.hook = Some(hook),
            Err(err) => {
              tracing::warn!("Failed to hook mouse grabs: {err}");
            }
          }
        }
      } else {
        self.end_gesture();
        self.is_draining = self.hook.is_some();
        self.unhook_if_drained();
      }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = settings;
  }

  pub fn arm(&self, armed: bool) {
    #[cfg(target_os = "windows")]
    self.shared.armed.store(armed, Ordering::Relaxed);
    #[cfg(not(target_os = "windows"))]
    let _ = armed;
  }

  #[cfg_attr(
    not(target_os = "windows"),
    allow(clippy::needless_pass_by_value)
  )]
  pub fn set_windows(&self, windows: impl IntoIterator<Item = WindowId>) {
    #[cfg(target_os = "windows")]
    {
      let windows = windows.into_iter().collect::<HashSet<_>>();
      let mut current = self
        .shared
        .windows
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
      if *current != windows {
        *current = windows;
      }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = windows;
  }

  #[must_use]
  pub fn is_hooked(&self) -> bool {
    #[cfg(target_os = "windows")]
    {
      self.hook.is_some() && !self.is_draining
    }
    #[cfg(not(target_os = "windows"))]
    {
      false
    }
  }

  pub fn end_gesture(&self) {
    #[cfg(target_os = "windows")]
    {
      let _ = self.shared.tracker().end_live();
      if let Some(hook) = &self.hook {
        hook.end_gesture();
      }
    }
  }

  pub async fn next_event(&mut self) -> Option<GrabEvent> {
    let event = self.event_rx.recv().await?;
    #[cfg(target_os = "windows")]
    if matches!(event, GrabEvent::Ended { .. }) {
      self.unhook_if_drained();
    }
    Some(event)
  }

  #[cfg(target_os = "windows")]
  fn unhook_if_drained(&mut self) {
    if self.is_draining && !self.shared.is_held.load(Ordering::Relaxed) {
      self.hook = None;
      self.is_draining = false;
    }
  }
}

impl Default for GrabListener {
  fn default() -> Self {
    Self::new()
  }
}

#[cfg(test)]
mod tests {
  use super::{GrabTracker, MoveOutcome, ReleaseOutcome};
  use crate::{Point, Rect, WindowId};

  #[test]
  fn grab_tracker_moves_window_by_cursor_delta() {
    let mut tracker = GrabTracker::default();
    let win = WindowId(42);
    tracker.begin(
      win,
      &Rect::from_xy(100, 200, 400, 300),
      &Point { x: 150, y: 250 },
    );

    assert!(tracker.holds_left());
    assert!(tracker.is_live());
    assert_eq!(
      tracker.moved(&Point { x: 200, y: 220 }),
      MoveOutcome::MoveWindow {
        window: win,
        position: Point { x: 150, y: 170 },
      }
    );

    assert_eq!(
      tracker.released(),
      ReleaseOutcome::Swallow {
        window: win,
        restore: None,
        was_live: true,
      }
    );
    assert!(!tracker.holds_left());
    assert_eq!(
      tracker.moved(&Point { x: 250, y: 250 }),
      MoveOutcome::Pass
    );
  }

  #[test]
  fn grab_tracker_cancel_restores_and_keeps_button_swallowed() {
    let mut tracker = GrabTracker::default();
    let win = WindowId(7);
    tracker.begin(
      win,
      &Rect::from_xy(50, 60, 300, 200),
      &Point { x: 80, y: 90 },
    );

    assert_eq!(tracker.cancel(), Some((win, Point { x: 50, y: 60 })));
    assert!(!tracker.is_live());
    assert!(tracker.holds_left());
    assert_eq!(
      tracker.moved(&Point { x: 300, y: 300 }),
      MoveOutcome::Pass
    );
    assert_eq!(
      tracker.released(),
      ReleaseOutcome::Swallow {
        window: win,
        restore: None,
        was_live: false,
      }
    );
  }
}
