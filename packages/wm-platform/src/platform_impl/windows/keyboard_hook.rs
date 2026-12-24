use std::cell::{Cell, RefCell};

use windows::Win32::{
  Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
  UI::{
    Input::KeyboardAndMouse::{
      GetAsyncKeyState, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
      VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
    },
    WindowsAndMessaging::{
      CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
      KBDLLHOOKSTRUCT, LLKHF_INJECTED, WH_KEYBOARD_LL, WM_KEYDOWN,
      WM_SYSKEYDOWN,
    },
  },
};

use crate::{Dispatcher, Key, KeyCode};

/// Callback stored in [`HOOK`] for intercepting keyboard events.
type HookCallback = Box<dyn Fn(KeyEvent) -> bool>;

/// Number of tracked modifier virtual-key codes (left/right Win, Alt,
/// Ctrl, Shift).
const TRACKED_MODIFIERS: [u16; 8] = [
  VK_LWIN.0,
  VK_RWIN.0,
  VK_LMENU.0,
  VK_RMENU.0,
  VK_LCONTROL.0,
  VK_RCONTROL.0,
  VK_LSHIFT.0,
  VK_RSHIFT.0,
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ModifierState {
  physically_held: bool,
  injected_release: bool,
}

/// Tracks physical modifier holds across synthetic releases injected by
/// key remappers (e.g. `PowerToys` Keyboard Manager).
///
/// When a remapper maps `Win+Q` -> `Alt+F4`, it sends a synthetic `LWin`
/// key-up and keeps `LAlt` held until the next key arrives. If the user
/// presses `T` while still physically holding `LWin`, both `GetKeyState`
/// and `GetAsyncKeyState` report `Alt=true, Win=false`, which would
/// falsely match `alt+t` and swallow the keypress before the remapper can
/// unwind `LAlt` and fire `Win+T`.
#[derive(Clone, Copy, Debug, Default)]
struct ModifierTracker {
  states: [ModifierState; TRACKED_MODIFIERS.len()],
}

impl ModifierTracker {
  fn index_of(vk: u16) -> Option<usize> {
    TRACKED_MODIFIERS.iter().position(|&tracked| tracked == vk)
  }

  fn record(&mut self, vk: u16, is_keypress: bool, is_injected: bool) {
    let Some(idx) = Self::index_of(vk) else {
      return;
    };
    let state = &mut self.states[idx];

    match (is_injected, is_keypress) {
      (false, true) => {
        state.physically_held = true;
        state.injected_release = false;
      }
      (false, false) => {
        state.physically_held = false;
        state.injected_release = false;
      }
      (true, false) => {
        if state.physically_held {
          state.injected_release = true;
        }
      }
      (true, true) => {
        state.injected_release = false;
      }
    }
  }

  fn is_effective_down(&mut self, vk: u16, os_down: bool) -> bool {
    if os_down {
      return true;
    }

    let Some(idx) = Self::index_of(vk) else {
      return false;
    };

    let state = &mut self.states[idx];
    if state.physically_held && state.injected_release {
      return true;
    }

    // Auto-heal missed physical key-ups (e.g. across `Win+L` lock screen
    // or UAC secure desktop transitions).
    state.physically_held = false;
    state.injected_release = false;
    false
  }

  fn clear(&mut self) {
    self.states = [ModifierState::default(); TRACKED_MODIFIERS.len()];
  }
}

thread_local! {
  /// Stores the hook callback for the current thread.
  ///
  /// The hook callback is called for every keyboard event and returns
  /// `true` if the event should be intercepted.
  static HOOK: Cell<Option<HookCallback>> = Cell::default();

  /// Tracks physical modifier holds across remapper-injected releases on
  /// the hook thread.
  static MODIFIERS: RefCell<ModifierTracker> =
    const { RefCell::new(ModifierTracker { states: [ModifierState { physically_held: false, injected_release: false }; TRACKED_MODIFIERS.len()] }) };
}

/// A key event received from the keyboard hook.
#[derive(Clone, Debug)]
pub struct KeyEvent {
  /// The key that was pressed or released.
  pub key: Key,

  /// Key code that generated this event.
  #[allow(dead_code)]
  pub key_code: KeyCode,

  /// Whether the event is for a key press or release.
  pub is_keypress: bool,
}

impl KeyEvent {
  /// Gets whether the specified key is currently pressed.
  #[allow(clippy::unused_self)]
  pub fn is_key_down(&self, key: Key) -> bool {
    match key {
      Key::Cmd | Key::Win => {
        Self::is_key_down_raw(VK_LWIN.0)
          || Self::is_key_down_raw(VK_RWIN.0)
      }
      Key::Alt => {
        Self::is_key_down_raw(VK_LMENU.0)
          || Self::is_key_down_raw(VK_RMENU.0)
      }
      Key::Ctrl => {
        Self::is_key_down_raw(VK_LCONTROL.0)
          || Self::is_key_down_raw(VK_RCONTROL.0)
      }
      Key::Shift => {
        Self::is_key_down_raw(VK_LSHIFT.0)
          || Self::is_key_down_raw(VK_RSHIFT.0)
      }
      _ => {
        if let Ok(key_code) = KeyCode::try_from(key) {
          Self::is_key_down_raw(key_code.0)
        } else {
          false
        }
      }
    }
  }

  /// Gets whether the specified key is currently down using the raw key
  /// code.
  fn is_key_down_raw(key: u16) -> bool {
    let os_down = unsafe { GetAsyncKeyState(i32::from(key)) < 0 };
    MODIFIERS.with(|modifiers| {
      modifiers.borrow_mut().is_effective_down(key, os_down)
    })
  }
}

/// A system-wide low-level keyboard hook.
#[derive(Debug)]
pub struct KeyboardHook {
  handle: HHOOK,
  dispatcher: Dispatcher,
}

impl KeyboardHook {
  /// Creates an instance of `KeyboardHook`.
  ///
  /// The callback is called for every keyboard event and returns `true` if
  /// the event should be intercepted.
  ///
  /// # Panics
  ///
  /// Panics when attempting to register multiple hooks on the dispatcher's
  /// thread.
  pub fn new<F>(
    callback: F,
    dispatcher: &Dispatcher,
  ) -> crate::Result<Self>
  where
    F: Fn(KeyEvent) -> bool + Send + Sync + 'static,
  {
    let handle = dispatcher.dispatch_sync(move || {
      HOOK.with(|state| {
        assert!(
          state.take().is_none(),
          "Only one keyboard hook can be registered on the dispatcher's thread."
        );

        state.set(Some(Box::new(callback)));
      });

      unsafe {
        SetWindowsHookExW(
          WH_KEYBOARD_LL,
          Some(Self::hook_proc),
          HINSTANCE::default(),
          0,
        )
      }
    })??;

    Ok(Self {
      handle,
      dispatcher: dispatcher.clone(),
    })
  }

  /// Terminates the keyboard hook by unregistering it.
  pub fn terminate(&mut self) -> crate::Result<()> {
    unsafe { UnhookWindowsHookEx(self.handle) }?;

    // Dispatch cleanup to the event loop thread since the callback
    // is stored in a thread-local on that thread.
    let _ = self.dispatcher.dispatch_async(|| {
      HOOK.with(|state| {
        state.take();
      });
      MODIFIERS.with(|modifiers| {
        modifiers.borrow_mut().clear();
      });
    });

    Ok(())
  }

  /// Hook procedure for keyboard events.
  ///
  /// For use with `SetWindowsHookExW`.
  extern "system" fn hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
  ) -> LRESULT {
    // If the code is less than zero, the hook procedure must pass the hook
    // notification directly to other applications.
    if code != 0 {
      return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // Get struct with the keyboard input event.
    let input = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };

    // Pass through synthetic modifier-masking taps sent by `grab_hook`.
    if input.dwExtraInfo == super::grab_hook::SENT_KEY_MARKER {
      return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    #[allow(clippy::cast_possible_truncation)]
    let key_code = KeyCode(input.vkCode as u16);
    #[allow(clippy::cast_possible_truncation)]
    let is_keypress =
      wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
    let is_injected = (input.flags.0 & LLKHF_INJECTED.0) != 0;

    MODIFIERS.with(|modifiers| {
      modifiers
        .borrow_mut()
        .record(key_code.0, is_keypress, is_injected);
    });

    super::grab_hook::mask_on_release(key_code.0, is_keypress);

    // Allow Escape during an active grab gesture to cancel it cleanly.
    if super::grab_hook::takes_key(key_code.0, is_keypress) {
      return LRESULT(1);
    }

    let Ok(key) = Key::try_from(key_code) else {
      return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    };

    let key_event = KeyEvent {
      key,
      key_code,
      is_keypress,
    };

    let should_intercept = HOOK.with(|state| {
      if let Some(callback) = state.take() {
        let result = callback(key_event);
        state.set(Some(callback));
        result
      } else {
        false
      }
    });

    if should_intercept {
      return LRESULT(1);
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
  }
}

impl Drop for KeyboardHook {
  fn drop(&mut self) {
    let _ = self.terminate();
  }
}

#[cfg(test)]
mod tests {
  use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_LMENU, VK_LWIN, VK_T,
  };

  use super::ModifierTracker;

  #[test]
  fn keeps_physically_held_win_down_across_remapper_injected_release() {
    let mut tracker = ModifierTracker::default();

    // User physically presses LWin.
    tracker.record(VK_LWIN.0, true, false);
    assert!(tracker.is_effective_down(VK_LWIN.0, true));

    // PowerToys handles Win+Q -> Alt+F4: injects LWin up, then LAlt down.
    tracker.record(VK_LWIN.0, false, true);
    tracker.record(VK_LMENU.0, true, true);

    // On T keydown while LWin is still physically held, OS reports
    // Alt=true, Win=false. Effective state must still report Win=true so
    // `alt+t` is rejected as having an extra modifier.
    assert!(tracker.is_effective_down(VK_LMENU.0, true));
    assert!(tracker.is_effective_down(VK_LWIN.0, false));

    // Once PowerToys unwinds LAlt and re-injects LWin down, the injected
    // release flag clears cleanly.
    tracker.record(VK_LMENU.0, false, true);
    tracker.record(VK_LWIN.0, true, true);
    assert!(!tracker.is_effective_down(VK_LMENU.0, false));
    assert!(tracker.is_effective_down(VK_LWIN.0, true));

    // Releasing physical LWin clears tracked state completely.
    tracker.record(VK_LWIN.0, false, false);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false));
  }

  #[test]
  fn physical_release_clears_injected_release_state() {
    let mut tracker = ModifierTracker::default();

    tracker.record(VK_LWIN.0, true, false);
    tracker.record(VK_LWIN.0, false, true);
    assert!(tracker.is_effective_down(VK_LWIN.0, false));

    tracker.record(VK_LWIN.0, false, false);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false));
  }

  #[test]
  fn auto_heals_missed_physical_keyup_when_not_injected_release() {
    let mut tracker = ModifierTracker::default();

    // Simulate Win+L lock screen: physical LWin down recorded, physical
    // key-up dropped on the secure desktop.
    tracker.record(VK_LWIN.0, true, false);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false));

    // Subsequent queries remain healed even if an injected release arrives
    // later.
    tracker.record(VK_LWIN.0, false, true);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false));
  }

  #[test]
  fn remapped_injected_modifier_reports_down_via_os_state() {
    let mut tracker = ModifierTracker::default();

    // E.g. CapsLock remapped to LAlt without physical LAlt keydown.
    tracker.record(VK_LMENU.0, true, true);
    assert!(tracker.is_effective_down(VK_LMENU.0, true));

    tracker.record(VK_LMENU.0, false, true);
    assert!(!tracker.is_effective_down(VK_LMENU.0, false));
  }

  #[test]
  fn non_modifier_keys_pass_through_os_state_unchanged() {
    let mut tracker = ModifierTracker::default();

    tracker.record(VK_T.0, true, false);
    assert!(tracker.is_effective_down(VK_T.0, true));
    assert!(!tracker.is_effective_down(VK_T.0, false));
  }
}
