use std::mem::size_of;

use windows::{
  core::{w, PCWSTR},
  Win32::{
    Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM},
    Graphics::Dwm::{
      DwmFlush, DwmGetWindowAttribute, DwmQueryThumbnailSourceSize,
      DwmRegisterThumbnail, DwmSetWindowAttribute, DwmUnregisterThumbnail,
      DwmUpdateThumbnailProperties, DWMWA_BORDER_COLOR, DWMWA_CLOAK,
      DWMWA_COLOR_NONE, DWMWA_USE_IMMERSIVE_DARK_MODE,
      DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
      DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
      DWM_TNP_VISIBLE,
    },
    System::{
      LibraryLoader::GetModuleHandleW,
      Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
      },
    },
    UI::WindowsAndMessaging::{
      BeginDeferWindowPos, CreateWindowExW, DefWindowProcW,
      DeferWindowPos, DestroyWindow, DispatchMessageW, EndDeferWindowPos,
      FindWindowExW, GetLayeredWindowAttributes, GetWindowLongPtrW,
      GetWindowTextW, PeekMessageW, RegisterClassW,
      SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
      TranslateMessage, GWL_EXSTYLE, HWND_TOP, HWND_TOPMOST,
      LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, MSG,
      PM_REMOVE, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
      SWP_NOREDRAW, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER,
      SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSW,
      WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
      WS_EX_TRANSPARENT, WS_POPUP,
    },
  },
};

use crate::{Color, NativeWindow, Rect};

fn overlay_move_flags(size_changed: bool) -> SET_WINDOW_POS_FLAGS {
  // Omit `SWP_NOSENDCHANGING`: `DeferWindowPos` rejects it with
  // `ERROR_INVALID_PARAMETER` on Windows 11, which previously aborted
  // every batched frame and leaked the `HDWP` USER object.
  let mut flags =
    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOREDRAW;
  if !size_changed {
    flags |= SWP_NOSIZE;
  }
  flags
}

fn individual_move_flags(
  base_flags: SET_WINDOW_POS_FLAGS,
) -> SET_WINDOW_POS_FLAGS {
  base_flags | SWP_NOSENDCHANGING
}
const MAX_POOLED_OVERLAYS: usize = 8;
const MAX_TACKY_BORDER_RETRIES: u8 = 3;
const TACKY_BORDER_RETRY_INTERVAL: u8 = 8;
const PROXY_CLASS_NAME: PCWSTR = w!("GlazeFork_AnimProxy");
const TACKY_BORDER_CLASS_NAME: PCWSTR = w!("border");

/// Blocks until the next DWM composition vblank.
///
/// Returns `true` when DWM completed the flush normally.
#[must_use]
pub fn dwm_flush() -> bool {
  unsafe { DwmFlush().is_ok() }
}

/// Raises the calling thread's scheduling priority for low-jitter frame
/// pacing.
pub fn set_current_thread_high_priority() {
  unsafe {
    let _ =
      SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
  }
}

/// Returns `true` when either GlazeFork's native border engine or an
/// external `tacky-borders` overlay is currently active.
#[must_use]
pub fn has_custom_borders() -> bool {
  super::borders::is_native_borders_active() || has_tacky_borders()
}

/// Returns `true` when at least one `tacky-borders` overlay window is
/// currently present on the desktop.
#[must_use]
pub fn has_tacky_borders() -> bool {
  unsafe {
    FindWindowExW(HWND(0), HWND(0), TACKY_BORDER_CLASS_NAME, None).0 != 0
  }
}

fn color_key(color: &Color) -> (u8, u8, u8, u8) {
  (color.r, color.g, color.b, color.a)
}

/// Multiplies the thumbnail's base window opacity by the overlay fade
/// alpha so `DwmRegisterThumbnail` can fade without `WS_EX_LAYERED`.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn effective_thumbnail_opacity(
  thumb_opacity: u8,
  overlay_alpha: u8,
) -> u8 {
  let scaled =
    (u16::from(thumb_opacity) * u16::from(overlay_alpha) + 127) / 255;
  scaled as u8
}

fn format_tacky_suffix(src_hwnd: isize, buf: &mut [u8; 32]) -> &[u8] {
  const PREFIX: &[u8] = b"| HWND(0x";
  const HEX: &[u8; 16] = b"0123456789abcdef";

  let mut len = PREFIX.len();
  buf[..len].copy_from_slice(PREFIX);

  let mut val = src_hwnd.cast_unsigned();
  let mut digits = [0u8; 16];
  let mut dlen = 0usize;
  if val == 0 {
    digits[0] = b'0';
    dlen = 1;
  } else {
    while val != 0 {
      digits[dlen] = HEX[val & 0xf];
      val >>= 4;
      dlen += 1;
    }
  }

  for i in (0..dlen).rev() {
    buf[len] = digits[i];
    len += 1;
  }

  buf[len] = b')';
  len += 1;
  &buf[..len]
}

fn matches_tacky_border_utf16(title: &[u16], suffix: &[u8]) -> bool {
  if title.len() < suffix.len() {
    return false;
  }

  let tail = &title[title.len() - suffix.len()..];
  tail.iter().zip(suffix.iter()).all(|(&unit, &expected)| {
    u8::try_from(unit)
      .is_ok_and(|byte| byte.eq_ignore_ascii_case(&expected))
  })
}

#[cfg(test)]
fn matches_tacky_border_title(title: &str, src_hwnd: isize) -> bool {
  let mut buf = [0u8; 32];
  let suffix = format_tacky_suffix(src_hwnd, &mut buf);
  let bytes = title.as_bytes();
  bytes
    .get(bytes.len().saturating_sub(suffix.len())..)
    .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

fn find_tacky_border(src_hwnd: HWND) -> Option<(HWND, u8)> {
  let mut suffix_buf = [0u8; 32];
  let suffix = format_tacky_suffix(src_hwnd.0, &mut suffix_buf);
  let mut cur = HWND(0);
  let mut title_buf = [0u16; 512];

  loop {
    cur = unsafe {
      FindWindowExW(HWND(0), cur, TACKY_BORDER_CLASS_NAME, None)
    };
    if cur.0 == 0 {
      return None;
    }

    let len = unsafe { GetWindowTextW(cur, &mut title_buf) };
    if len <= 0 {
      continue;
    }

    #[allow(clippy::cast_sign_loss)]
    if !matches_tacky_border_utf16(&title_buf[..len as usize], suffix) {
      continue;
    }

    let ex_style = unsafe { GetWindowLongPtrW(cur, GWL_EXSTYLE) };
    #[allow(clippy::cast_possible_wrap)]
    if (ex_style & (WS_EX_LAYERED.0 as isize)) == 0 {
      continue;
    }

    let mut alpha = 0u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
    let ok = unsafe {
      GetLayeredWindowAttributes(
        cur,
        None,
        Some(&raw mut alpha),
        Some(&raw mut flags),
      )
    }
    .is_ok();

    if ok
      && flags.contains(LWA_ALPHA)
      && !flags.contains(LWA_COLORKEY)
      && alpha > 0
    {
      return Some((cur, alpha));
    }
  }
}

fn hide_tacky_border(src_hwnd: HWND) -> Option<(HWND, u8)> {
  if let Some(native) = super::borders::hide_native_border(src_hwnd) {
    return Some(native);
  }
  let (tb_hwnd, orig_alpha) = find_tacky_border(src_hwnd)?;
  unsafe { SetLayeredWindowAttributes(tb_hwnd, None, 0, LWA_ALPHA) }
    .ok()?;
  Some((tb_hwnd, orig_alpha))
}

fn set_overlay_cloaked(overlay: HWND, cloaked: bool) -> bool {
  let val = BOOL(i32::from(cloaked));
  #[allow(clippy::cast_possible_truncation)]
  unsafe {
    DwmSetWindowAttribute(
      overlay,
      DWMWA_CLOAK,
      std::ptr::from_ref(&val).cast(),
      size_of::<BOOL>() as u32,
    )
  }
  .is_ok()
}

fn query_immersive_dark_mode(hwnd: HWND) -> bool {
  let mut dark = BOOL(0);
  #[allow(clippy::cast_possible_truncation)]
  let ok = unsafe {
    DwmGetWindowAttribute(
      hwnd,
      DWMWA_USE_IMMERSIVE_DARK_MODE,
      std::ptr::from_mut(&mut dark).cast(),
      size_of::<BOOL>() as u32,
    )
  }
  .is_ok();
  ok && dark.as_bool()
}

fn set_overlay_dark_mode(overlay: HWND, dark_mode: bool) {
  let val = BOOL(i32::from(dark_mode));
  #[allow(clippy::cast_possible_truncation)]
  unsafe {
    let _ = DwmSetWindowAttribute(
      overlay,
      DWMWA_USE_IMMERSIVE_DARK_MODE,
      std::ptr::from_ref(&val).cast(),
      size_of::<BOOL>() as u32,
    );
  }
}

fn set_overlay_border_color(overlay: HWND, color: Option<&Color>) {
  let bgr = color.map_or(DWMWA_COLOR_NONE, Color::to_bgr);
  #[allow(clippy::cast_possible_truncation)]
  unsafe {
    let _ = DwmSetWindowAttribute(
      overlay,
      DWMWA_BORDER_COLOR,
      std::ptr::from_ref(&bgr).cast(),
      size_of::<u32>() as u32,
    );
  }
}

#[derive(Debug)]
struct PooledOverlay {
  hwnd: HWND,
  cloak_managed: bool,
}

#[derive(Debug)]
struct PendingOverlayPos {
  overlay: HWND,
  x: i32,
  y: i32,
  width: i32,
  height: i32,
  flags: SET_WINDOW_POS_FLAGS,
}

/// Active DWM thumbnail proxy overlay handle.
///
/// Must be updated and released only on the [`DwmProxyPool`] thread that
/// created it.
#[derive(Debug)]
pub struct DwmProxyHandle {
  overlay: HWND,
  cloak_managed: bool,
  thumb: isize,
  src_hwnd: HWND,
  manage_tacky_border: bool,
  tacky_border: Option<(HWND, u8)>,
  tacky_border_retries: u8,
  tacky_border_cooldown: u8,
  last_rect: Rect,
  last_opacity: u8,
  last_border_color: Option<(u8, u8, u8, u8)>,
}

// SAFETY: Handles are moved between the caller and the owning pool thread
// only via synchronized commands; all Win32 operations on `overlay` run
// on the single `glazewm-anim` thread.
unsafe impl Send for DwmProxyHandle {}

impl DwmProxyHandle {
  /// Last visible screen rectangle applied to the proxy overlay.
  #[must_use]
  pub fn last_rect(&self) -> &Rect {
    &self.last_rect
  }
}

/// Pool of reusable transparent, click-through overlay windows used to
/// composite live DWM thumbnails during resize animations.
///
/// **Thread affinity:** Must be created, used, and dropped exclusively on
/// the single dedicated `glazewm-anim` OS thread so every overlay HWND is
/// owned and destroyed by the same thread that registered its class and
/// pumps its messages.
#[derive(Default)]
pub struct DwmProxyPool {
  class_registered: bool,
  free_overlays: Vec<PooledOverlay>,
  pending_moves: Vec<PendingOverlayPos>,
}

impl DwmProxyPool {
  /// Creates an empty pool without registering the window class until
  /// the first proxy animation is acquired.
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// Processes any queued Win32 messages for owned overlay windows
  /// without blocking.
  pub fn pump_messages(&self) {
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&raw mut msg, HWND(0), 0, 0, PM_REMOVE) }
      .as_bool()
    {
      unsafe {
        let _ = TranslateMessage(&raw const msg);
        DispatchMessageW(&raw const msg);
      }
    }
  }

  /// Acquires a pooled overlay window and binds a live DWM thumbnail for
  /// `src` at `visible_rect`.
  #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
  pub fn acquire(
    &mut self,
    src: &NativeWindow,
    visible_rect: &Rect,
    opacity: u8,
    overlay_alpha: u8,
    border_color: Option<&Color>,
    top_most: bool,
    manage_tacky_border: bool,
  ) -> Option<DwmProxyHandle> {
    if !self.ensure_class_registered() {
      return None;
    }

    let pooled = match self.free_overlays.pop() {
      Some(overlay) => overlay,
      None => Self::create_overlay()?,
    };
    let overlay = pooled.hwnd;
    let cloak_managed = pooled.cloak_managed;

    let src_hwnd = src.inner.hwnd();
    let thumb = unsafe { DwmRegisterThumbnail(overlay, src_hwnd) }.ok()?;

    let source_size = unsafe { DwmQueryThumbnailSourceSize(thumb) }.ok();
    if source_size.is_none_or(|sz| sz.cx <= 0 || sz.cy <= 0) {
      unsafe {
        let _ = DwmUnregisterThumbnail(thumb);
      }
      self.recycle_overlay(pooled);
      return None;
    }

    let effective_opacity =
      effective_thumbnail_opacity(opacity, overlay_alpha);
    set_overlay_dark_mode(overlay, query_immersive_dark_mode(src_hwnd));
    set_overlay_border_color(overlay, border_color);

    let width = visible_rect.width().max(1);
    let height = visible_rect.height().max(1);
    let z_order = if top_most { HWND_TOPMOST } else { HWND_TOP };
    let mut pos_flags = SWP_NOACTIVATE
      | SWP_NOSENDCHANGING
      | SWP_NOOWNERZORDER
      | SWP_NOREDRAW;
    if !cloak_managed {
      pos_flags |= SWP_SHOWWINDOW;
    }

    let pos_ok = unsafe {
      SetWindowPos(
        overlay,
        z_order,
        visible_rect.x(),
        visible_rect.y(),
        width,
        height,
        pos_flags,
      )
    }
    .is_ok();

    if !pos_ok {
      set_overlay_border_color(overlay, None);
      unsafe {
        let _ = DwmUnregisterThumbnail(thumb);
      }
      self.recycle_overlay(pooled);
      return None;
    }

    let props = DWM_THUMBNAIL_PROPERTIES {
      dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE,
      rcDestination: RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
      },
      opacity: effective_opacity,
      fVisible: BOOL(1),
      ..Default::default()
    };

    if unsafe { DwmUpdateThumbnailProperties(thumb, &raw const props) }
      .is_err()
    {
      set_overlay_border_color(overlay, None);
      unsafe {
        let _ = DwmUnregisterThumbnail(thumb);
      }
      if cloak_managed {
        let _ = set_overlay_cloaked(overlay, true);
      } else {
        unsafe {
          let _ = ShowWindow(overlay, SW_HIDE);
        }
      }
      self.recycle_overlay(pooled);
      return None;
    }

    if cloak_managed {
      let _ = set_overlay_cloaked(overlay, false);
    }

    let tacky_border = manage_tacky_border
      .then(|| hide_tacky_border(src_hwnd))
      .flatten();
    let tacky_border_retries = if manage_tacky_border
      && tacky_border.is_none()
      && has_custom_borders()
    {
      0
    } else {
      MAX_TACKY_BORDER_RETRIES
    };

    Some(DwmProxyHandle {
      overlay,
      cloak_managed,
      thumb,
      src_hwnd,
      manage_tacky_border,
      tacky_border,
      tacky_border_retries,
      tacky_border_cooldown: TACKY_BORDER_RETRY_INTERVAL,
      last_rect: visible_rect.clone(),
      last_opacity: effective_opacity,
      last_border_color: border_color.map(color_key),
    })
  }

  /// Updates an active proxy overlay's screen bounds, thumbnail opacity,
  /// and hardware DWM border color, skipping no-op updates.
  ///
  /// Position updates are queued and flushed atomically by
  /// [`Self::commit_updates`].
  pub fn update(
    &mut self,
    handle: &mut DwmProxyHandle,
    visible_rect: &Rect,
    opacity: u8,
    overlay_alpha: u8,
    border_color: Option<&Color>,
  ) {
    // Lazily catch `tacky-borders` overlays created after acquire
    // (e.g. `initialize_delay` on newly spawned windows) with bounded,
    // throttled retries instead of scanning every vblank.
    if handle.manage_tacky_border
      && handle.tacky_border.is_none()
      && handle.tacky_border_retries < MAX_TACKY_BORDER_RETRIES
    {
      if handle.tacky_border_cooldown == 0 {
        handle.tacky_border_retries += 1;
        handle.tacky_border_cooldown = TACKY_BORDER_RETRY_INTERVAL;
        handle.tacky_border = hide_tacky_border(handle.src_hwnd);
      } else {
        handle.tacky_border_cooldown -= 1;
      }
    }

    let next_border_key = border_color.map(color_key);
    if next_border_key != handle.last_border_color {
      set_overlay_border_color(handle.overlay, border_color);
      handle.last_border_color = next_border_key;
    }

    let effective_opacity =
      effective_thumbnail_opacity(opacity, overlay_alpha);
    let rect_changed = visible_rect != &handle.last_rect;
    let opacity_changed = effective_opacity != handle.last_opacity;

    if !rect_changed && !opacity_changed {
      return;
    }

    let width = visible_rect.width().max(1);
    let height = visible_rect.height().max(1);
    let size_changed = width != handle.last_rect.width().max(1)
      || height != handle.last_rect.height().max(1);

    if rect_changed {
      self.pending_moves.push(PendingOverlayPos {
        overlay: handle.overlay,
        x: visible_rect.x(),
        y: visible_rect.y(),
        width,
        height,
        flags: overlay_move_flags(size_changed),
      });
    }

    if size_changed || opacity_changed {
      let mut dw_flags = DWM_TNP_VISIBLE;
      if size_changed {
        dw_flags |= DWM_TNP_RECTDESTINATION;
      }
      if opacity_changed {
        dw_flags |= DWM_TNP_OPACITY;
      }

      let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: dw_flags,
        rcDestination: RECT {
          left: 0,
          top: 0,
          right: width,
          bottom: height,
        },
        opacity: effective_opacity,
        fVisible: BOOL(1),
        ..Default::default()
      };

      let _ = unsafe {
        DwmUpdateThumbnailProperties(handle.thumb, &raw const props)
      };
    }

    if rect_changed {
      handle.last_rect = visible_rect.clone();
    }
    handle.last_opacity = effective_opacity;
  }

  /// Flushes all queued overlay position updates in a single atomic
  /// `DeferWindowPos` batch when multiple overlays move on the same tick.
  pub fn commit_updates(&mut self) {
    match self.pending_moves.len() {
      0 => {}
      1 => {
        if let Some(pos) = self.pending_moves.pop() {
          unsafe {
            let _ = SetWindowPos(
              pos.overlay,
              HWND(0),
              pos.x,
              pos.y,
              pos.width,
              pos.height,
              individual_move_flags(pos.flags),
            );
          }
        }
      }
      count => {
        let mut batched = false;
        #[allow(
          clippy::cast_possible_truncation,
          clippy::cast_possible_wrap
        )]
        if let Ok(mut hdwp) = unsafe { BeginDeferWindowPos(count as i32) }
        {
          let mut failed = false;
          for pos in &self.pending_moves {
            if let Ok(next) = unsafe {
              DeferWindowPos(
                hdwp,
                pos.overlay,
                HWND(0),
                pos.x,
                pos.y,
                pos.width,
                pos.height,
                pos.flags,
              )
            } {
              hdwp = next;
            } else {
              failed = true;
              break;
            }
          }
          // Always end the transaction even after a failed
          // `DeferWindowPos`: abandoning an `HDWP` leaks one permanent
          // USER object per frame.
          let ended = unsafe { EndDeferWindowPos(hdwp) }.is_ok();
          batched = !failed && ended;
        }

        if !batched {
          for pos in &self.pending_moves {
            unsafe {
              let _ = SetWindowPos(
                pos.overlay,
                HWND(0),
                pos.x,
                pos.y,
                pos.width,
                pos.height,
                individual_move_flags(pos.flags),
              );
            }
          }
        }

        self.pending_moves.clear();
      }
    }
  }

  /// Restores any hidden `tacky-borders` overlay, unregisters the
  /// thumbnail, hides/cloaks the overlay window, and returns it to the
  /// pool (or destroys it if the pool is full).
  #[allow(clippy::needless_pass_by_value)]
  pub fn release(&mut self, handle: DwmProxyHandle) {
    if let Some((tb_hwnd, orig_alpha)) = handle.tacky_border {
      let _ = unsafe {
        SetLayeredWindowAttributes(tb_hwnd, None, orig_alpha, LWA_ALPHA)
      };
    }
    set_overlay_border_color(handle.overlay, None);
    if handle.cloak_managed {
      let _ = set_overlay_cloaked(handle.overlay, true);
    } else {
      unsafe {
        let _ = ShowWindow(handle.overlay, SW_HIDE);
      }
    }
    unsafe {
      let _ = DwmUnregisterThumbnail(handle.thumb);
    }
    self.recycle_overlay(PooledOverlay {
      hwnd: handle.overlay,
      cloak_managed: handle.cloak_managed,
    });
  }

  fn ensure_class_registered(&mut self) -> bool {
    if self.class_registered {
      return true;
    }

    let Ok(hinstance) = (unsafe { GetModuleHandleW(None) }) else {
      return false;
    };

    let wnd_class = WNDCLASSW {
      lpfnWndProc: Some(proxy_wnd_proc),
      hInstance: hinstance.into(),
      lpszClassName: PROXY_CLASS_NAME,
      ..Default::default()
    };

    let atom = unsafe { RegisterClassW(&raw const wnd_class) };
    if atom != 0 {
      self.class_registered = true;
      return true;
    }

    // Class may already be registered in this process (e.g. a second
    // pool in unit tests).
    self.class_registered = true;
    true
  }

  fn create_overlay() -> Option<PooledOverlay> {
    let hinstance = unsafe { GetModuleHandleW(None) }.ok()?;
    let hwnd = unsafe {
      CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
        PROXY_CLASS_NAME,
        w!(""),
        WS_POPUP,
        0,
        0,
        1,
        1,
        HWND(0),
        None,
        hinstance,
        None,
      )
    };

    if hwnd.0 == 0 {
      return None;
    }

    let round = DWMWCP_ROUND.0;
    #[allow(clippy::cast_possible_truncation)]
    let round_size = size_of::<i32>() as u32;
    unsafe {
      let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        std::ptr::from_ref(&round).cast(),
        round_size,
      );
    }

    let cloak_managed = set_overlay_cloaked(hwnd, true);
    if cloak_managed {
      unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
      }
    }

    Some(PooledOverlay {
      hwnd,
      cloak_managed,
    })
  }

  fn recycle_overlay(&mut self, overlay: PooledOverlay) {
    if self.free_overlays.len() < MAX_POOLED_OVERLAYS {
      self.free_overlays.push(overlay);
    } else {
      unsafe {
        let _ = DestroyWindow(overlay.hwnd);
      }
    }
  }
}

impl Drop for DwmProxyPool {
  fn drop(&mut self) {
    for overlay in self.free_overlays.drain(..) {
      unsafe {
        let _ = DestroyWindow(overlay.hwnd);
      }
    }
  }
}

extern "system" fn proxy_wnd_proc(
  hwnd: HWND,
  msg: u32,
  wparam: WPARAM,
  lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
  unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
  use super::{
    effective_thumbnail_opacity, format_tacky_suffix,
    individual_move_flags, matches_tacky_border_title,
    matches_tacky_border_utf16, overlay_move_flags, SWP_NOSENDCHANGING,
  };

  #[test]
  fn effective_thumbnail_opacity_scales_and_rounds() {
    assert_eq!(effective_thumbnail_opacity(255, 255), 255);
    assert_eq!(effective_thumbnail_opacity(255, 0), 0);
    assert_eq!(effective_thumbnail_opacity(0, 255), 0);
    assert_eq!(effective_thumbnail_opacity(200, 255), 200);
    assert_eq!(effective_thumbnail_opacity(255, 128), 128);
    assert_eq!(effective_thumbnail_opacity(252, 128), 126);
  }

  #[test]
  fn matches_tacky_border_utf16_without_allocation() {
    let mut buf = [0u8; 32];
    let suffix = format_tacky_suffix(0x001a_2b3c, &mut buf);
    assert_eq!(suffix, b"| HWND(0x1a2b3c)");

    let title: Vec<u16> = "tacky-border | Müzik | HWND(0X1A2B3C)"
      .encode_utf16()
      .collect();
    assert!(matches_tacky_border_utf16(&title, suffix));

    let wrong: Vec<u16> = "tacky-border | Müzik | HWND(0x1a2b3d)"
      .encode_utf16()
      .collect();
    assert!(!matches_tacky_border_utf16(&wrong, suffix));

    let zero_suffix = format_tacky_suffix(0, &mut buf);
    assert_eq!(zero_suffix, b"| HWND(0x0)");
  }

  #[test]
  fn matches_tacky_border_suffix_case_insensitively() {
    assert!(matches_tacky_border_title(
      "tacky-border | Windows PowerShell | HWND(0x1a2b3c)",
      0x001a_2b3c
    ));
    assert!(matches_tacky_border_title(
      "tacky-border | Title | HWND(0X1A2B3C)",
      0x001a_2b3c
    ));
  }

  #[test]
  fn matches_tacky_border_unicode_title_with_pipes() {
    assert!(matches_tacky_border_title(
      "tacky-border | Müzik | Çalıyor — 🎵 | HWND(0xbeef)",
      0xbeef
    ));
  }

  #[test]
  fn rejects_mismatched_or_non_tacky_titles() {
    assert!(!matches_tacky_border_title(
      "tacky-border | Windows PowerShell | HWND(0x1a2b3d)",
      0x001a_2b3c
    ));
    assert!(!matches_tacky_border_title(
      "tacky-border | HWND(0x1a2b3c) extra",
      0x001a_2b3c
    ));
    assert!(!matches_tacky_border_title("Notepad", 0x001a_2b3c));
    assert!(!matches_tacky_border_title("", 0x001a_2b3c));
  }

  #[test]
  fn defer_window_pos_flags_exclude_no_send_changing() {
    let base = overlay_move_flags(true);
    assert_eq!(base.0 & SWP_NOSENDCHANGING.0, 0);
    assert_eq!(overlay_move_flags(false).0 & SWP_NOSENDCHANGING.0, 0);
    assert_ne!(individual_move_flags(base).0 & SWP_NOSENDCHANGING.0, 0);
  }
}
