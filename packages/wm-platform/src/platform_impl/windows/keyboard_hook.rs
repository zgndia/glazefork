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
  injected_press: bool,
}

/// Tracks physical modifier holds across synthetic modifier swaps injected
/// by key remappers (e.g. `PowerToys` Keyboard Manager).
///
/// When a remapper maps `Win+Q` -> `Alt+F4`, it sends a synthetic `LWin`
/// key-up and keeps `LAlt` synthetically held until `LWin` is physically
/// released. If the user then presses `T` while still physically holding
/// `LWin`, both `GetKeyState` and `GetAsyncKeyState` report `Alt=true,
/// Win=false`. Treating `LWin` as still held and ignoring the phantom
/// remapper-injected `LAlt` on physical keypresses lets `lwin+t` match
/// cleanly while preventing a false `alt+t` trigger.
#[derive(Clone, Copy, Debug, Default)]
struct ModifierTracker {
  states: [ModifierState; TRACKED_MODIFIERS.len()],
}

impl ModifierTracker {
  fn index_of(vk: u16) -> Option<usize> {
    TRACKED_MODIFIERS.iter().position(|&tracked| tracked == vk)
  }

  fn has_injected_release(&self) -> bool {
    self
      .states
      .iter()
      .any(|state| state.physically_held && state.injected_release)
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
        state.injected_press = false;
      }
      (false, false) => {
        state.physically_held = false;
        state.injected_release = false;
        state.injected_press = false;
      }
      (true, false) => {
        if state.physically_held {
          state.injected_release = true;
        }
        state.injected_press = false;
      }
      (true, true) => {
        state.injected_release = false;
        if !state.physically_held {
          state.injected_press = true;
        }
      }
    }
  }

  fn is_effective_down(
    &mut self,
    vk: u16,
    os_down: bool,
    event_is_injected: bool,
  ) -> bool {
    let Some(idx) = Self::index_of(vk) else {
      return os_down;
    };

    if os_down {
      let state = self.states[idx];
      if !event_is_injected
        && !state.physically_held
        && state.injected_press
        && self.has_injected_release()
      {
        return false;
      }
      return true;
    }

    let state = &mut self.states[idx];
    if state.physically_held && state.injected_release {
      return true;
    }

    // Auto-heal missed physical key-ups (e.g. across `Win+L` lock screen
    // or UAC secure desktop transitions).
    state.physically_held = false;
    state.injected_release = false;
    state.injected_press = false;
    false
  }

  fn clear(&mut self) {
    self.states = [ModifierState::default(); TRACKED_MODIFIERS.len()];
  }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MaskReleaseAction {
  Ignore,
  ClearOnly,
  MaskIfArmed,
}

fn mask_release_action(
  vk: u16,
  is_keypress: bool,
  is_injected: bool,
  had_injected_release: bool,
) -> MaskReleaseAction {
  if is_injected
    || is_keypress
    || ![VK_LWIN.0, VK_RWIN.0, VK_LMENU.0, VK_RMENU.0].contains(&vk)
  {
    return MaskReleaseAction::Ignore;
  }

  if had_injected_release {
    MaskReleaseAction::ClearOnly
  } else {
    MaskReleaseAction::MaskIfArmed
  }
}

thread_local! {
  /// Stores the hook callback for the current thread.
  ///
  /// The hook callback is called for every keyboard event and returns
  /// `true` if the event should be intercepted.
  static HOOK: Cell<Option<HookCallback>> = Cell::default();

  /// Tracks physical modifier holds across remapper-injected swaps on the
  /// hook thread.
  static MODIFIERS: RefCell<ModifierTracker> =
    const { RefCell::new(ModifierTracker { states: [ModifierState { physically_held: false, injected_release: false, injected_press: false }; TRACKED_MODIFIERS.len()] }) };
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

  /// Whether the event was synthesized via `SendInput` / `keybd_event`.
  is_injected: bool,
}

impl KeyEvent {
  /// Gets whether the specified key is currently pressed.
  pub fn is_key_down(&self, key: Key) -> bool {
    match key {
      Key::Cmd | Key::Win => {
        Self::is_key_down_raw(VK_LWIN.0, self.is_injected)
          || Self::is_key_down_raw(VK_RWIN.0, self.is_injected)
      }
      Key::Alt => {
        Self::is_key_down_raw(VK_LMENU.0, self.is_injected)
          || Self::is_key_down_raw(VK_RMENU.0, self.is_injected)
      }
      Key::Ctrl => {
        Self::is_key_down_raw(VK_LCONTROL.0, self.is_injected)
          || Self::is_key_down_raw(VK_RCONTROL.0, self.is_injected)
      }
      Key::Shift => {
        Self::is_key_down_raw(VK_LSHIFT.0, self.is_injected)
          || Self::is_key_down_raw(VK_RSHIFT.0, self.is_injected)
      }
      _ => {
        if let Ok(key_code) = KeyCode::try_from(key) {
          Self::is_key_down_raw(key_code.0, self.is_injected)
        } else {
          false
        }
      }
    }
  }

  /// Gets whether the specified key is currently down using the raw key
  /// code.
  fn is_key_down_raw(key: u16, event_is_injected: bool) -> bool {
    let os_down = unsafe { GetAsyncKeyState(i32::from(key)) < 0 };
    MODIFIERS.with(|modifiers| {
      modifiers.borrow_mut().is_effective_down(
        key,
        os_down,
        event_is_injected,
      )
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

    let had_injected_release = MODIFIERS.with(|modifiers| {
      let mut modifiers = modifiers.borrow_mut();
      let had = modifiers.has_injected_release();
      modifiers.record(key_code.0, is_keypress, is_injected);
      had
    });

    match mask_release_action(
      key_code.0,
      is_keypress,
      is_injected,
      had_injected_release,
    ) {
      MaskReleaseAction::Ignore => {}
      MaskReleaseAction::ClearOnly => {
        super::grab_hook::clear_mask_on_release();
      }
      MaskReleaseAction::MaskIfArmed => {
        super::grab_hook::mask_on_release(key_code.0, is_keypress);
      }
    }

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
      is_injected,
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
      let remapper_released_modifier = MODIFIERS
        .with(|modifiers| modifiers.borrow().has_injected_release());
      if !remapper_released_modifier
        && [VK_LWIN, VK_RWIN, VK_LMENU, VK_RMENU]
          .into_iter()
          .any(|vk| unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 })
      {
        super::grab_hook::arm_mask_on_release();
      }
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
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_T,
  };

  use super::{mask_release_action, MaskReleaseAction, ModifierTracker};

  #[test]
  fn keeps_physically_held_win_down_and_ignores_phantom_remapped_alt() {
    let mut tracker = ModifierTracker::default();

    // User physically presses LWin.
    tracker.record(VK_LWIN.0, true, false);
    assert!(tracker.is_effective_down(VK_LWIN.0, true, false));

    // PowerToys handles Win+Q -> Alt+F4: injects LWin up, then LAlt down.
    tracker.record(VK_LWIN.0, false, true);
    tracker.record(VK_LMENU.0, true, true);

    // On physical T keydown while LWin is still physically held, OS
    // reports Alt=true, Win=false. Effective state must report Win=true
    // and Alt=false so `lwin+t` matches and `alt+t` does not.
    assert!(tracker.is_effective_down(VK_LWIN.0, false, false));
    assert!(!tracker.is_effective_down(VK_LMENU.0, true, false));

    // Injected trigger events (e.g. PowerToys' own F4) still see Alt=true.
    assert!(tracker.is_effective_down(VK_LMENU.0, true, true));

    // Physically held extra modifiers (e.g. Shift for `lwin+shift+1`) are
    // still respected alongside the remapped LWin.
    tracker.record(VK_LSHIFT.0, true, false);
    assert!(tracker.is_effective_down(VK_LSHIFT.0, true, false));
    tracker.record(VK_LSHIFT.0, false, false);

    // Once PowerToys unwinds LAlt and re-injects LWin down, state clears
    // cleanly.
    tracker.record(VK_LMENU.0, false, true);
    tracker.record(VK_LWIN.0, true, true);
    assert!(!tracker.is_effective_down(VK_LMENU.0, false, false));
    assert!(tracker.is_effective_down(VK_LWIN.0, true, false));

    // Releasing physical LWin clears tracked state completely.
    tracker.record(VK_LWIN.0, false, false);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false, false));
  }

  #[test]
  fn physical_release_clears_injected_release_state() {
    let mut tracker = ModifierTracker::default();

    tracker.record(VK_LWIN.0, true, false);
    tracker.record(VK_LWIN.0, false, true);
    assert!(tracker.is_effective_down(VK_LWIN.0, false, false));

    tracker.record(VK_LWIN.0, false, false);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false, false));
  }

  #[test]
  fn auto_heals_missed_physical_keyup_when_not_injected_release() {
    let mut tracker = ModifierTracker::default();

    // Simulate Win+L lock screen: physical LWin down recorded, physical
    // key-up dropped on the secure desktop.
    tracker.record(VK_LWIN.0, true, false);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false, false));

    // Subsequent queries remain healed even if an injected release arrives
    // later.
    tracker.record(VK_LWIN.0, false, true);
    assert!(!tracker.is_effective_down(VK_LWIN.0, false, false));
  }

  #[test]
  fn remapped_injected_modifier_reports_down_via_os_state() {
    let mut tracker = ModifierTracker::default();

    // E.g. CapsLock remapped to LAlt without any tracked physical
    // modifier being synthetically released.
    tracker.record(VK_LMENU.0, true, true);
    assert!(tracker.is_effective_down(VK_LMENU.0, true, false));

    tracker.record(VK_LMENU.0, false, true);
    assert!(!tracker.is_effective_down(VK_LMENU.0, false, false));
  }

  #[test]
  fn non_modifier_keys_pass_through_os_state_unchanged() {
    let mut tracker = ModifierTracker::default();

    tracker.record(VK_T.0, true, false);
    assert!(tracker.is_effective_down(VK_T.0, true, false));
    assert!(!tracker.is_effective_down(VK_T.0, false, false));
  }

  #[test]
  fn masks_only_unremapped_physical_modifier_releases() {
    // Normal Win+T physical LWin release masks the Start menu.
    assert_eq!(
      mask_release_action(VK_LWIN.0, false, false, false),
      MaskReleaseAction::MaskIfArmed
    );

    // PowerToys-injected LWin release is ignored so 0xE8 is never sent
    // mid-remap.
    assert_eq!(
      mask_release_action(VK_LWIN.0, false, true, false),
      MaskReleaseAction::Ignore
    );

    // Physical LWin release after a remapper already injected a release
    // (Win+Q -> Win+T or Win+T -> Win+Q) clears the arm without injecting
    // 0xE8.
    assert_eq!(
      mask_release_action(VK_LWIN.0, false, false, true),
      MaskReleaseAction::ClearOnly
    );

    // Keypresses and non-modifier keys are always ignored.
    assert_eq!(
      mask_release_action(VK_LWIN.0, true, false, false),
      MaskReleaseAction::Ignore
    );
    assert_eq!(
      mask_release_action(VK_T.0, false, false, false),
      MaskReleaseAction::Ignore
    );
  }
}
