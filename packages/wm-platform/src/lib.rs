#![warn(clippy::all, clippy::pedantic)]
#![allow(clippy::missing_errors_doc)]
#![feature(iterator_try_collect)]

mod dispatcher;
mod display;
mod display_listener;
mod error;
mod event_loop;
mod grab_listener;
mod keybinding_listener;
mod models;
mod mouse_listener;
mod native_window;
mod platform_event;
mod platform_impl;
mod single_instance;
mod thread_bound;
mod window_listener;

#[cfg(feature = "test_utils")]
pub mod test_utils;

pub use dispatcher::*;
pub use display::*;
pub use display_listener::*;
pub use error::*;
pub use event_loop::*;
pub use grab_listener::*;
pub use keybinding_listener::*;
pub use models::*;
pub use mouse_listener::*;
pub use native_window::*;
pub use platform_event::*;
#[cfg(target_os = "windows")]
pub use platform_impl::{
  dwm_flush, has_tacky_borders, set_current_thread_high_priority,
  DwmProxyHandle, DwmProxyPool,
};
pub use single_instance::*;
pub use thread_bound::*;
pub use window_listener::*;

/// Stops Windows from creating "ghost" windows for this process.
///
/// Proxy overlay windows live on a thread that does not continuously pump
/// a Win32 message queue, so Windows can otherwise substitute hit-testable
/// "Not Responding" ghost windows that swallow desktop mouse input.
///
/// Call once before any window is created. No-op on non-Windows platforms.
pub fn disable_window_ghosting() {
  #[cfg(target_os = "windows")]
  unsafe {
    // SAFETY: No preconditions and no failure mode; affects only this
    // process.
    windows::Win32::UI::WindowsAndMessaging::DisableProcessWindowsGhosting(
    );
  }
}

// TODO: Avoid exposing `windows` crate types in the public API.
#[cfg(target_os = "windows")]
pub use windows::Win32::UI::WindowsAndMessaging::{
  SET_WINDOW_POS_FLAGS, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED,
  SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER,
  SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, WINDOW_EX_STYLE,
  WINDOW_STYLE, WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
  WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX,
};
