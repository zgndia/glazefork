use wm_platform::NativeWindow;
#[cfg(target_os = "windows")]
use wm_platform::NativeWindowWindowsExt;

use crate::{
  commands::window::set_window_urgency, traits::WindowGetters,
  wm_state::WmState,
};

/// Handles a window asking for the user's attention (e.g. taskbar flash).
pub fn handle_window_attention_requested(
  native_window: &NativeWindow,
  state: &mut WmState,
) -> anyhow::Result<()> {
  let Some(window) = state.window_from_native(native_window) else {
    return Ok(());
  };

  set_window_urgency(&window, true, state)?;

  // The urgency flag replaces the flashing taskbar button, which is
  // redundant and holds an auto-hidden taskbar open until focused.
  #[cfg(target_os = "windows")]
  window.native().stop_flashing();

  Ok(())
}
