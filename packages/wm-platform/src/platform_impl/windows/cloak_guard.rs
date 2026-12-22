//! Win32 glue for the cloak crash-recovery journal.

use std::{
  path::{Path, PathBuf},
  sync::{Mutex, PoisonError},
};

use windows::Win32::{
  Foundation::HWND,
  UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow},
};

use super::NativeWindow;
use crate::cloak_journal::{self, CloakJournal};

/// Active journal. `None` until [`enable`] is called, so that other
/// processes using `set_cloaked` (e.g. the watcher) never write to it.
static JOURNAL: Mutex<Option<CloakJournal>> = Mutex::new(None);

fn window_pid(hwnd: HWND) -> u32 {
  let mut pid = 0u32;
  // SAFETY: `pid` outlives the call; an invalid handle leaves it at 0.
  unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
  pid
}

fn is_alive(hwnd: isize) -> bool {
  // SAFETY: Accepts any handle value.
  unsafe { IsWindow(HWND(hwnd)) }.as_bool()
}

/// Starts journaling cloaked windows to `path`.
pub fn enable(path: PathBuf) {
  *JOURNAL.lock().unwrap_or_else(PoisonError::into_inner) =
    Some(CloakJournal::new(path));
}

/// Records a successful cloak/uncloak of `hwnd`.
pub(crate) fn note_cloaked(hwnd: HWND, cloaked: bool) {
  let mut guard = JOURNAL.lock().unwrap_or_else(PoisonError::into_inner);
  let Some(journal) = guard.as_mut() else {
    return;
  };

  if cloaked {
    // Windows destroyed while cloaked never get an uncloak call.
    journal.prune(is_alive);
  }

  if let Err(err) = journal.record(hwnd.0, window_pid(hwnd), cloaked) {
    tracing::warn!("Failed to update cloak journal: {err}");
  }
}

/// Empties the journal and removes its file (clean exit).
pub fn clear() {
  let mut guard = JOURNAL.lock().unwrap_or_else(PoisonError::into_inner);
  if let Some(journal) = guard.as_mut() {
    if let Err(err) = journal.clear() {
      tracing::warn!("Failed to clear cloak journal: {err}");
    }
  }
}

/// Uncloaks the windows a previous, crashed WM left cloaked, then clears
/// the journal at `path`. Returns the number of windows restored.
///
/// Only windows recorded in the journal are touched, and only if they are
/// still alive, still owned by the recorded process, and still cloaked.
pub fn recover(path: &Path) -> usize {
  cloak_journal::recover(
    path,
    |entry| {
      let hwnd = HWND(entry.hwnd);
      is_alive(entry.hwnd)
        && window_pid(hwnd) == entry.pid
        && NativeWindow::new(entry.hwnd)
          .cloaked_reason()
          .is_ok_and(|reason| reason != 0)
    },
    |entry| {
      let window = NativeWindow::new(entry.hwnd);

      if let Err(err) = window.set_cloaked(false) {
        tracing::warn!("Failed to uncloak stranded window: {err:?}");
      }
      let _ = window.set_taskbar_visibility(true);
      window.restore_zero_alpha();
    },
  )
}
