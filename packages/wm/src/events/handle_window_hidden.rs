use tracing::info;
use wm_common::{DisplayState, HideMethod};
use wm_platform::NativeWindow;
#[cfg(target_os = "windows")]
use wm_platform::NativeWindowWindowsExt;

#[cfg(target_os = "windows")]
use crate::commands::window::unmanage_if_embedded;
use crate::{
  commands::window::unmanage_window,
  traits::{CommonGetters, WindowGetters},
  user_config::UserConfig,
  wm_state::WmState,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HiddenAction {
  Ignore,
  MarkHidden,
  ReUncloak,
  Unmanage,
}

#[allow(clippy::fn_params_excessive_bools, clippy::needless_pass_by_value)]
fn decide_hidden_action(
  hide_method: HideMethod,
  display_state: DisplayState,
  is_workspace_displayed: bool,
  is_valid: bool,
  is_window_visible: bool,
  cloaked_reason: u32,
  is_uwp_frame: bool,
) -> HiddenAction {
  if !is_valid {
    return HiddenAction::Unmanage;
  }

  if hide_method != HideMethod::PlaceInCorner {
    if !is_workspace_displayed || display_state == DisplayState::Hiding {
      return HiddenAction::MarkHidden;
    }

    if display_state != DisplayState::Shown {
      return HiddenAction::Ignore;
    }
  }

  if !is_window_visible {
    return HiddenAction::Unmanage;
  }

  if cloaked_reason != 0 {
    if hide_method == HideMethod::Cloak && !is_uwp_frame {
      return HiddenAction::ReUncloak;
    }
    return HiddenAction::Unmanage;
  }

  HiddenAction::Ignore
}

pub fn handle_window_hidden(
  native_window: &NativeWindow,
  state: &mut WmState,
  config: &UserConfig,
) -> anyhow::Result<()> {
  let found_window = state.window_from_native(native_window);

  if let Some(window) = found_window {
    info!("Window hidden: {window}");

    #[cfg(target_os = "windows")]
    if unmanage_if_embedded(window.clone(), state)? {
      return Ok(());
    }

    // DWM cloaks owned windows along with their owner (e.g. during owner
    // animations). Do not re-uncloak or unmanage them while shown with a
    // cloaked owner.
    #[cfg(target_os = "windows")]
    if window.native().is_valid() && window.native().is_cloaked_by_owner()
    {
      return Ok(());
    }

    let is_workspace_displayed =
      window.workspace().is_some_and(|ws| ws.is_displayed());
    let is_valid = window.native().is_valid();

    #[cfg(target_os = "windows")]
    let (is_window_visible, cloaked_reason, is_uwp_frame) = {
      let native = window.native();
      let visible = native.is_window_visible();
      let cloaked = native.cloaked_reason().unwrap_or(0);
      let uwp = cloaked != 0
        && native
          .class_name()
          .is_ok_and(|c| c == "ApplicationFrameWindow");
      (visible, cloaked, uwp)
    };

    #[cfg(not(target_os = "windows"))]
    let (is_window_visible, cloaked_reason, is_uwp_frame) =
      (window.native().is_visible().unwrap_or(true), 0, false);

    match decide_hidden_action(
      config.value.general.hide_method.clone(),
      window.display_state(),
      is_workspace_displayed,
      is_valid,
      is_window_visible,
      cloaked_reason,
      is_uwp_frame,
    ) {
      HiddenAction::MarkHidden => {
        window.set_display_state(DisplayState::Hidden);
      }
      HiddenAction::ReUncloak => {
        info!("Ignoring stale cloak on displayed Win32 window: {window}");
        #[cfg(target_os = "windows")]
        let _ = window.native().set_cloaked(false);
      }
      HiddenAction::Unmanage => {
        unmanage_window(window, state)?;
      }
      HiddenAction::Ignore => {}
    }
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use wm_common::{DisplayState, HideMethod};

  use super::{decide_hidden_action, HiddenAction};

  #[test]
  fn marks_hidden_when_workspace_is_not_displayed() {
    assert_eq!(
      decide_hidden_action(
        HideMethod::Cloak,
        DisplayState::Shown,
        false,
        true,
        true,
        2,
        false,
      ),
      HiddenAction::MarkHidden
    );
  }

  #[test]
  fn re_uncloaks_stale_shell_cloak_on_displayed_win32_window() {
    assert_eq!(
      decide_hidden_action(
        HideMethod::Cloak,
        DisplayState::Shown,
        true,
        true,
        true,
        2,
        false,
      ),
      HiddenAction::ReUncloak
    );
  }

  #[test]
  fn unmanages_cloaked_uwp_frame_on_displayed_workspace() {
    assert_eq!(
      decide_hidden_action(
        HideMethod::Cloak,
        DisplayState::Shown,
        true,
        true,
        true,
        2,
        true,
      ),
      HiddenAction::Unmanage
    );
  }

  #[test]
  fn unmanages_hidden_win32_app_on_displayed_workspace() {
    assert_eq!(
      decide_hidden_action(
        HideMethod::Cloak,
        DisplayState::Shown,
        true,
        true,
        false,
        0,
        false,
      ),
      HiddenAction::Unmanage
    );
  }

  #[test]
  fn unmanages_invalid_window_regardless_of_state() {
    assert_eq!(
      decide_hidden_action(
        HideMethod::Cloak,
        DisplayState::Hiding,
        false,
        false,
        false,
        0,
        false,
      ),
      HiddenAction::Unmanage
    );
  }
}
