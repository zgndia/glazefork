//! Per-window border overlay HWND and Win32 message loop.
//! Adapted from MIT-licensed `luke-you/tacky-borders`.

use std::{
  ptr,
  sync::Arc,
  thread,
  time::{Duration, Instant},
};

use windows::{
  core::PCWSTR,
  Win32::{
    Foundation::{
      COLORREF, FALSE, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM,
    },
    Graphics::{
      Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U},
      Dwm::{
        DwmEnableBlurBehindWindow, DwmGetWindowAttribute,
        DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_DEFAULT, DWMWCP_ROUND, DWMWCP_ROUNDSMALL,
        DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND,
        DWM_WINDOW_CORNER_PREFERENCE,
      },
      Dxgi::{
        CreateDXGIFactory2, IDXGIAdapter, IDXGIFactory6,
        DXGI_ADAPTER_DESC, DXGI_GPU_PREFERENCE_UNSPECIFIED,
      },
      Gdi::{CreateRectRgn, DeleteObject, ValidateRect, HMONITOR},
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
      HiDpi::MDT_DEFAULT,
      WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics,
        GetWindow, GetWindowLongPtrW, KillTimer, PeekMessageW,
        PostQuitMessage, SetLayeredWindowAttributes, SetTimer,
        SetWindowLongPtrW, SetWindowPos, CREATESTRUCTW, CW_USEDEFAULT,
        DBT_DEVNODES_CHANGED, GWLP_USERDATA, GW_HWNDNEXT, GW_HWNDPREV,
        HWND_TOP, LWA_ALPHA, MSG, PBT_APMRESUMEAUTOMATIC,
        PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PM_REMOVE,
        SET_WINDOW_POS_FLAGS, SM_CXVIRTUALSCREEN, SWP_HIDEWINDOW,
        SWP_NOACTIVATE, SWP_NOREDRAW, SWP_NOSENDCHANGING, SWP_NOZORDER,
        SWP_SHOWWINDOW, WM_CREATE, WM_DEVICECHANGE, WM_DISPLAYCHANGE,
        WM_DPICHANGED, WM_NCDESTROY, WM_PAINT, WM_POWERBROADCAST,
        WM_TIMER, WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING, WS_DISABLED,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT, WS_POPUP,
      },
    },
  },
};

use super::{
  drawer::BorderDrawer, get_active_hwnd, get_dpi_for_monitor,
  get_monitor_info, has_native_border, is_window, is_window_arranged,
  is_window_cloaked, is_window_minimized, is_window_visible,
  is_windows_11, monitor_from_window, BorderSharedState,
  BORDER_CLASS_NAME, WM_APP_ANIMATE, WM_APP_FOREGROUND,
  WM_APP_HIDECLOAKED, WM_APP_LOCATIONCHANGE, WM_APP_MINIMIZEEND,
  WM_APP_MINIMIZESTART, WM_APP_RECREATE_DRAWER, WM_APP_REORDER,
  WM_APP_SHOWUNCLOAKED,
};
use crate::{
  BorderAnimType, BorderOffset, BorderRadiusConfig, BorderZOrder,
  BordersConfig,
};

const REORDER_TIMER_ID: usize = 0;

pub(super) struct OwnedHwnd(pub(super) HWND);

impl Drop for OwnedHwnd {
  fn drop(&mut self) {
    if self.0 .0 != 0 {
      unsafe {
        let _ = DestroyWindow(self.0);
      }
    }
  }
}

#[allow(clippy::struct_excessive_bools)]
pub(crate) struct WindowBorder {
  pub(crate) border_hwnd: OwnedHwnd,
  pub(crate) tracking_hwnd: HWND,
  shared: Arc<BorderSharedState>,
  config: BordersConfig,
  is_active: bool,
  window_rect: RECT,
  border_offset: BorderOffset,
  border_padding: i32,
  current_monitor: HMONITOR,
  current_dpi: u32,
  drawer: BorderDrawer,
  is_paused: bool,
  last_reorder_time: Option<Instant>,
  is_debouncing_reorder: bool,
  consecutive_reorders: u64,
  arranged_override_active: bool,
  is_initial_window: bool,
}

impl WindowBorder {
  pub(crate) fn new(
    tracking_hwnd: HWND,
    config: BordersConfig,
    shared: Arc<BorderSharedState>,
    is_initial_window: bool,
  ) -> Result<Box<Self>, String> {
    let mut this = Box::new(Self {
      border_hwnd: OwnedHwnd(HWND(0)),
      tracking_hwnd,
      shared,
      config,
      is_active: false,
      window_rect: RECT::default(),
      border_offset: BorderOffset::default(),
      border_padding: 0,
      current_monitor: HMONITOR(0),
      current_dpi: 96,
      drawer: BorderDrawer::default(),
      is_paused: false,
      last_reorder_time: None,
      is_debouncing_reorder: false,
      consecutive_reorders: 0,
      arranged_override_active: false,
      is_initial_window,
    });

    this.create_window()?;
    Ok(this)
  }

  fn create_window(&mut self) -> Result<(), String> {
    let hinstance = unsafe { GetModuleHandleW(None) }
      .map_err(|e| format!("GetModuleHandleW: {e}"))?;
    let title: Vec<u16> =
      format!("glazewm-border | HWND(0x{:x})\0", self.tracking_hwnd.0)
        .encode_utf16()
        .collect();

    let hwnd = unsafe {
      CreateWindowExW(
        WS_EX_LAYERED
          | WS_EX_TOOLWINDOW
          | WS_EX_TRANSPARENT
          | WS_EX_NOACTIVATE,
        BORDER_CLASS_NAME,
        PCWSTR(title.as_ptr()),
        WS_POPUP | WS_DISABLED,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        HWND(0),
        None,
        hinstance,
        Some(ptr::addr_of!(*self).cast()),
      )
    };
    if hwnd.0 == 0 {
      return Err("CreateWindowExW returned null HWND".into());
    }
    self.border_hwnd.0 = hwnd;
    Ok(())
  }

  pub(crate) fn init(&mut self) -> Result<(), String> {
    self.current_monitor = monitor_from_window(self.tracking_hwnd);
    self.current_dpi =
      get_dpi_for_monitor(self.current_monitor, MDT_DEFAULT).unwrap_or(96);

    self.apply_config(self.current_dpi);

    let init_delay = if self.is_initial_window {
      0
    } else {
      self.config.initialize_delay
    };
    if init_delay > 0 {
      thread::sleep(Duration::from_millis(init_delay));
    }

    if !is_window(self.tracking_hwnd) {
      self.cleanup_and_quit();
      return Ok(());
    }

    unsafe {
      let pos = -GetSystemMetrics(SM_CXVIRTUALSCREEN) - 8;
      let hrgn = CreateRectRgn(pos, 0, pos + 1, 1);
      let mut bh = DWM_BLURBEHIND::default();
      if !hrgn.is_invalid() {
        bh = DWM_BLURBEHIND {
          dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
          fEnable: TRUE,
          hRgnBlur: hrgn,
          fTransitionOnMaximized: FALSE,
        };
      }
      let res =
        DwmEnableBlurBehindWindow(self.border_hwnd.0, &raw const bh);
      if !hrgn.is_invalid() {
        let _ = DeleteObject(hrgn);
      }
      res.map_err(|e| format!("DwmEnableBlurBehindWindow: {e}"))?;

      SetLayeredWindowAttributes(
        self.border_hwnd.0,
        COLORREF(0x0000_0000),
        255,
        LWA_ALPHA,
      )
      .map_err(|e| format!("SetLayeredWindowAttributes: {e}"))?;
    }

    self.init_drawer()?;
    self.init_border(init_delay)?;
    Ok(())
  }

  fn apply_config(&mut self, dpi: u32) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let stroke_width =
      (self.config.border_width * dpi as f32 / 96.0).round() as i32;
    let radius = self.compute_radius(stroke_width, dpi);
    self.drawer.configure_appearance(
      &self.config,
      dpi,
      stroke_width,
      radius,
    );
    self.border_offset = self.config.border_offset.to_offset(dpi);
    self.border_padding = self.drawer.effects.max_padding();
    self.current_dpi = dpi;
    if is_window_arranged(self.tracking_hwnd) {
      self.sync_border_radius();
    }
  }

  fn compute_radius(&self, border_width: i32, dpi: u32) -> f32 {
    let adjusted = |r: f32| {
      if r == 0.0 {
        0.0
      } else {
        #[allow(clippy::cast_precision_loss)]
        let scaled = r * dpi as f32 / 96.0 + (border_width as f32 / 2.0);
        scaled
      }
    };

    match self.config.border_radius {
      BorderRadiusConfig::Auto | BorderRadiusConfig::Custom(-1.0) => {
        match window_corner_preference(self.tracking_hwnd)
          .unwrap_or(DWMWCP_DEFAULT)
        {
          DWMWCP_DEFAULT => {
            if is_windows_11() {
              adjusted(8.0)
            } else {
              0.0
            }
          }
          DWMWCP_ROUND => adjusted(8.0),
          DWMWCP_ROUNDSMALL => adjusted(4.0),
          _ => 0.0,
        }
      }
      BorderRadiusConfig::Square => 0.0,
      BorderRadiusConfig::Round => adjusted(8.0),
      BorderRadiusConfig::RoundSmall => adjusted(4.0),
      BorderRadiusConfig::Custom(r) => adjusted(r.max(0.0)),
    }
  }

  fn is_radius_auto(&self) -> bool {
    matches!(
      self.config.border_radius,
      BorderRadiusConfig::Auto | BorderRadiusConfig::Custom(-1.0)
    )
  }

  fn sync_border_radius(&mut self) -> bool {
    let arranged = is_window_arranged(self.tracking_hwnd);
    let next = if self.is_radius_auto() && arranged {
      self.arranged_override_active = true;
      0.0
    } else {
      self.arranged_override_active = false;
      self.compute_radius(self.drawer.stroke_width, self.current_dpi)
    };
    if (self.drawer.corner_radius - next).abs() > f32::EPSILON {
      self.drawer.corner_radius = next;
      true
    } else {
      false
    }
  }

  fn target_renderer_size(&self) -> Result<D2D_SIZE_U, String> {
    let mi = get_monitor_info(self.current_monitor)
      .map_err(|e| format!("get_monitor_info: {e}"))?;
    let mw = mi.rcMonitor.right - mi.rcMonitor.left;
    let mh = mi.rcMonitor.bottom - mi.rcMonitor.top;
    let sw = self.drawer.stroke_width;
    let off = self.border_offset;
    let pad = self.border_padding;

    Ok(D2D_SIZE_U {
      width: (mw + sw * 2 + off.left + off.right + pad * 2)
        .max(1)
        .cast_unsigned(),
      height: (mh + sw * 2 + off.top + off.bottom + pad * 2)
        .max(1)
        .cast_unsigned(),
    })
  }

  fn init_drawer(&mut self) -> Result<(), String> {
    let size = self.target_renderer_size()?;
    let bounds = self.compute_bounds();
    let devices_guard = self
      .shared
      .directx_devices
      .read()
      .map_err(|_| "directx_devices lock poisoned".to_string())?;
    let devices = devices_guard
      .as_ref()
      .ok_or_else(|| "directx_devices unavailable".to_string())?;
    self.drawer.init(
      &self.shared.render_factory,
      devices,
      size.width,
      size.height,
      self.border_hwnd.0,
      bounds,
    )
  }

  #[allow(clippy::unnecessary_wraps)]
  fn init_border(&mut self, check_delay: u64) -> Result<(), String> {
    self.update_color(Some(check_delay));
    let _ = self.update_window_rect();
    if self.should_show_border() {
      let _ = self.update_position(Some(SWP_SHOWWINDOW));
      let _ = self.render();

      thread::sleep(Duration::from_millis(5));
      let _ = self.update_position(Some(SWP_SHOWWINDOW));
      let _ = self.render();

      self.drawer.animations.set_timer_if_needed(
        self.border_hwnd.0,
        &mut self.drawer.last_anim_time,
      );
    }

    if is_window_minimized(self.tracking_hwnd) {
      let _ = unsafe {
        windows::Win32::UI::WindowsAndMessaging::PostMessageW(
          self.border_hwnd.0,
          WM_APP_MINIMIZESTART,
          WPARAM(0),
          LPARAM(0),
        )
      };
    }

    Ok(())
  }

  fn should_show_border(&self) -> bool {
    (!self.config.follow_native_border
      || has_native_border(self.tracking_hwnd))
      && is_window_visible(self.tracking_hwnd)
      && !is_window_cloaked(self.tracking_hwnd)
      && !is_window_minimized(self.tracking_hwnd)
  }

  fn update_window_rect(&mut self) -> Result<(), String> {
    #[allow(clippy::cast_possible_truncation)]
    let rect_size = std::mem::size_of::<RECT>() as u32;
    let ok = unsafe {
      DwmGetWindowAttribute(
        self.tracking_hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        ptr::addr_of_mut!(self.window_rect).cast(),
        rect_size,
      )
    };
    if let Err(err) = ok {
      self.cleanup_and_quit();
      return Err(format!("DwmGetWindowAttribute: {err}"));
    }

    let sw = self.drawer.stroke_width;
    let pad = self.border_padding;
    self.window_rect.top -= sw + self.border_offset.top + pad;
    self.window_rect.left -= sw + self.border_offset.left + pad;
    self.window_rect.right += sw + self.border_offset.right + pad;
    self.window_rect.bottom += sw + self.border_offset.bottom + pad;
    Ok(())
  }

  fn update_position(
    &mut self,
    extra_flags: Option<SET_WINDOW_POS_FLAGS>,
  ) -> Result<(), String> {
    let mut flags = SWP_NOSENDCHANGING
      | SWP_NOACTIVATE
      | SWP_NOREDRAW
      | extra_flags.unwrap_or_default();

    let insert_after = match self.config.border_z_order {
      BorderZOrder::AboveWindow => {
        let prev = unsafe { GetWindow(self.tracking_hwnd, GW_HWNDPREV) };
        if prev == self.border_hwnd.0 {
          flags |= SWP_NOZORDER;
        }
        if prev.0 == 0 {
          HWND_TOP
        } else {
          prev
        }
      }
      BorderZOrder::BelowWindow => self.tracking_hwnd,
    };

    let res = unsafe {
      SetWindowPos(
        self.border_hwnd.0,
        insert_after,
        self.window_rect.left,
        self.window_rect.top,
        (self.window_rect.right - self.window_rect.left).max(1),
        (self.window_rect.bottom - self.window_rect.top).max(1),
        flags,
      )
    };
    if let Err(err) = res {
      self.cleanup_and_quit();
      return Err(format!("SetWindowPos: {err}"));
    }
    Ok(())
  }

  fn update_color(&mut self, check_delay: Option<u64>) {
    self.is_active = self.tracking_hwnd.0 == get_active_hwnd(&self.shared);
    let has_fade = self
      .drawer
      .animations
      .contains_type(self.is_active, BorderAnimType::Fade);
    match has_fade {
      false => self.set_immediate_opacities(),
      true if check_delay == Some(0) => {
        self.set_immediate_opacities();
        self.drawer.animations.update_fade_progress(self.is_active);
      }
      true => {}
    }
  }

  fn set_immediate_opacities(&self) {
    let (top, bottom) = if self.is_active {
      (&self.drawer.active_color, &self.drawer.inactive_color)
    } else {
      (&self.drawer.inactive_color, &self.drawer.active_color)
    };
    let _ = top.set_opacity(1.0);
    let _ = bottom.set_opacity(0.0);
  }

  fn compute_bounds(&self) -> D2D_RECT_F {
    #[allow(clippy::cast_precision_loss)]
    let pad = self.border_padding as f32;
    #[allow(clippy::cast_precision_loss)]
    let width = (self.window_rect.right - self.window_rect.left) as f32;
    #[allow(clippy::cast_precision_loss)]
    let height = (self.window_rect.bottom - self.window_rect.top) as f32;
    D2D_RECT_F {
      left: pad,
      top: pad,
      right: width - pad,
      bottom: height - pad,
    }
  }

  fn render(&mut self) -> Result<(), String> {
    let bounds = self.compute_bounds();
    let res = self.drawer.render(
      &self.shared.render_factory,
      bounds,
      self.is_active,
    );
    if let Err(err) = res {
      tracing::debug!("Border render error (attempting recovery): {err}");
      if self.recreate_drawer_if_needed().is_ok() {
        let retry = self.drawer.render(
          &self.shared.render_factory,
          bounds,
          self.is_active,
        );
        if retry.is_ok() {
          return Ok(());
        }
      }
      self.cleanup_and_quit();
      return Err(err);
    }
    Ok(())
  }

  fn recreate_drawer_if_needed(&mut self) -> Result<(), String> {
    let needs = match &self.drawer.backend {
      Some(backend) => {
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(0) }
          .map_err(|e| format!("CreateDXGIFactory2: {e}"))?;
        let adapter: IDXGIAdapter = unsafe {
          factory
            .EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_UNSPECIFIED)
        }
        .map_err(|e| format!("EnumAdapterByGpuPreference: {e}"))?;
        let mut desc = DXGI_ADAPTER_DESC::default();
        unsafe { adapter.GetDesc(&raw mut desc) }
          .map_err(|e| format!("GetDesc: {e}"))?;
        let luid = desc.AdapterLuid;
        backend.adapter_luid != luid
      }
      None => true,
    };

    if needs {
      self.init_drawer()?;
      self.update_color(None);
      self.render()?;
    }
    Ok(())
  }

  fn rescale_and_resize_if_needed(
    &mut self,
    monitor: HMONITOR,
  ) -> Result<bool, String> {
    let mut updated = false;
    let new_dpi = get_dpi_for_monitor(monitor, MDT_DEFAULT).unwrap_or(96);
    if new_dpi != self.current_dpi {
      self.apply_config(new_dpi);
      if let Some(backend) = &self.drawer.backend {
        let _ = self.drawer.effects.init_command_lists(backend);
      }
      updated = true;
    }

    let target = self.target_renderer_size()?;
    let actual = self.drawer.backend.as_ref().map(|b| b.surface_size);
    if actual != Some(target) {
      self.drawer.resize_renderer(target.width, target.height)?;
      updated = true;
    }
    Ok(updated)
  }

  fn cleanup_and_quit(&mut self) {
    self.is_paused = true;
    self.drawer.animations.destroy_timer();
    unsafe { PostQuitMessage(0) };
  }

  pub(crate) unsafe extern "system" fn s_wnd_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
  ) -> LRESULT {
    let mut ptr = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut Self;
    if ptr.is_null() && message == WM_CREATE {
      let create_struct = lparam.0 as *mut CREATESTRUCTW;
      if !create_struct.is_null() {
        ptr = (*create_struct).lpCreateParams.cast::<Self>();
        SetWindowLongPtrW(window, GWLP_USERDATA, ptr as isize);
      }
    }

    if ptr.is_null() {
      DefWindowProcW(window, message, wparam, lparam)
    } else {
      (*ptr).wnd_proc(window, message, wparam, lparam)
    }
  }

  #[allow(clippy::too_many_lines)]
  unsafe fn wnd_proc(
    &mut self,
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
  ) -> LRESULT {
    match message {
      WM_APP_LOCATIONCHANGE => {
        if self.is_paused {
          return LRESULT(0);
        }
        if !is_window(self.tracking_hwnd) {
          self.cleanup_and_quit();
          return LRESULT(0);
        }
        if !self.should_show_border() {
          let _ = self.update_position(Some(SWP_HIDEWINDOW));
          self.drawer.animations.destroy_timer();
          return LRESULT(0);
        }

        let mut needs_render = false;
        let new_monitor = monitor_from_window(self.tracking_hwnd);
        if new_monitor != self.current_monitor {
          self.current_monitor = new_monitor;
          if let Ok(u) = self.rescale_and_resize_if_needed(new_monitor) {
            needs_render |= u;
          }
        }

        if self.is_radius_auto()
          && is_window_arranged(self.tracking_hwnd)
            != self.arranged_override_active
        {
          needs_render |= self.sync_border_radius();
        }

        let prev = self.window_rect;
        if self.update_window_rect().is_err() {
          return LRESULT(0);
        }
        let same_size = (self.window_rect.right - self.window_rect.left)
          == (prev.right - prev.left)
          && (self.window_rect.bottom - self.window_rect.top)
            == (prev.bottom - prev.top);
        needs_render |= !same_size;

        let flags = (!is_window_visible(self.border_hwnd.0))
          .then_some(SWP_SHOWWINDOW);
        let _ = self.update_position(flags);
        if needs_render {
          let _ = self.render();
        }
        self.drawer.animations.set_timer_if_needed(
          self.border_hwnd.0,
          &mut self.drawer.last_anim_time,
        );
      }
      WM_APP_REORDER => {
        const MAX_BURST: u64 = 8;
        const DEBOUNCE: Duration = Duration::from_millis(16);
        if !is_window(self.tracking_hwnd) {
          self.cleanup_and_quit();
          return LRESULT(0);
        }

        let mut dummy = MSG::default();
        while PeekMessageW(
          &raw mut dummy,
          self.border_hwnd.0,
          WM_APP_REORDER,
          WM_APP_REORDER,
          PM_REMOVE,
        )
        .as_bool()
        {}

        if let Some(last) = self.last_reorder_time {
          let elapsed = last.elapsed();
          if elapsed < DEBOUNCE {
            self.consecutive_reorders += 1;
            if self.consecutive_reorders >= MAX_BURST {
              if !self.is_debouncing_reorder {
                #[allow(clippy::cast_possible_truncation)]
                let timeout_ms =
                  DEBOUNCE.saturating_sub(elapsed).as_millis() as u32;
                SetTimer(
                  self.border_hwnd.0,
                  REORDER_TIMER_ID,
                  timeout_ms,
                  None,
                );
                self.is_debouncing_reorder = true;
              }
              return LRESULT(0);
            }
          } else {
            self.consecutive_reorders = 0;
          }
        } else {
          self.consecutive_reorders = 0;
        }
        self.handle_reorder();
      }
      WM_TIMER => {
        if wparam.0 == REORDER_TIMER_ID {
          let _ = KillTimer(window, REORDER_TIMER_ID);
          self.is_debouncing_reorder = false;
          self.consecutive_reorders = 0;
          self.handle_reorder();
        }
      }
      WM_APP_FOREGROUND => {
        if !is_window(self.tracking_hwnd) {
          self.cleanup_and_quit();
          return LRESULT(0);
        }
        self.update_color(None);
        let _ = self.update_position(None);
        let _ = self.render();
      }
      WM_APP_SHOWUNCLOAKED => {
        if !is_window_visible(self.tracking_hwnd)
          || is_window_cloaked(self.tracking_hwnd)
          || is_window_minimized(self.tracking_hwnd)
        {
          return LRESULT(0);
        }
        if self.should_show_border() {
          self.update_color(None);
          let _ = self.update_window_rect();
          let _ = self.update_position(Some(SWP_SHOWWINDOW));
          let _ = self.render();
          self.drawer.animations.set_timer_if_needed(
            self.border_hwnd.0,
            &mut self.drawer.last_anim_time,
          );
        }
        self.is_paused = false;
      }
      WM_APP_HIDECLOAKED => {
        let _ = self.update_position(Some(SWP_HIDEWINDOW));
        self.drawer.animations.destroy_timer();
        self.is_paused = true;
      }
      WM_APP_MINIMIZESTART => {
        let _ = self.update_position(Some(SWP_HIDEWINDOW));
        let _ = self.drawer.active_color.set_opacity(0.0);
        let _ = self.drawer.inactive_color.set_opacity(0.0);
        self.drawer.animations.destroy_timer();
        self.is_paused = true;
      }
      WM_APP_MINIMIZEEND => {
        if !is_window_visible(self.tracking_hwnd)
          || is_window_cloaked(self.tracking_hwnd)
          || is_window_minimized(self.tracking_hwnd)
        {
          return LRESULT(0);
        }
        if self.config.unminimize_delay > 0 {
          thread::sleep(Duration::from_millis(
            self.config.unminimize_delay,
          ));
        }
        if self.should_show_border() {
          self.update_color(Some(self.config.unminimize_delay));
          let _ = self.update_window_rect();
          let _ = self.update_position(Some(SWP_SHOWWINDOW));
          let _ = self.render();
          self.drawer.animations.set_timer_if_needed(
            self.border_hwnd.0,
            &mut self.drawer.last_anim_time,
          );
        }
        self.is_paused = false;
      }
      WM_APP_ANIMATE => {
        if self.is_paused {
          return LRESULT(0);
        }
        let bounds = self.compute_bounds();
        let _ = self.drawer.animate(
          &self.shared.render_factory,
          bounds,
          self.is_active,
        );
      }
      WM_PAINT => {
        let _ = ValidateRect(window, None);
      }
      WM_NCDESTROY => {
        SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        self.cleanup_and_quit();
      }
      WM_DISPLAYCHANGE => {
        if self
          .rescale_and_resize_if_needed(self.current_monitor)
          .unwrap_or(false)
          && is_window_visible(self.border_hwnd.0)
        {
          let _ = self.render();
        }
      }
      WM_DPICHANGED => {
        #[allow(clippy::cast_possible_truncation)]
        let new_dpi = u32::from((wparam.0 & 0xFFFF) as u16);
        if new_dpi != self.current_dpi && new_dpi > 0 {
          self.apply_config(new_dpi);
          if let Ok(target) = self.target_renderer_size() {
            let _ =
              self.drawer.resize_renderer(target.width, target.height);
          }
          let _ = self.render();
        }
      }
      #[allow(clippy::cast_possible_truncation)]
      WM_DEVICECHANGE if wparam.0 as u32 == DBT_DEVNODES_CHANGED => {
        if let Ok(mut guard) = self.shared.directx_devices.write() {
          if let Some(devices) = guard.as_mut() {
            let _ =
              devices.recreate_if_needed(&self.shared.render_factory);
          }
        }
        let _ = self.recreate_drawer_if_needed();
      }
      WM_APP_RECREATE_DRAWER => {
        let _ = self.recreate_drawer_if_needed();
      }
      #[allow(clippy::cast_possible_truncation)]
      WM_POWERBROADCAST => match wparam.0 as u32 {
        PBT_APMSUSPEND => {
          self.drawer.animations.destroy_timer();
          self.drawer.uninit();
        }
        PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC
          if self.drawer.backend.is_none() =>
        {
          if self.init_drawer().is_ok() {
            let _ = self.init_border(0);
          } else {
            self.cleanup_and_quit();
          }
        }
        _ => {}
      },
      WM_WINDOWPOSCHANGING | WM_WINDOWPOSCHANGED => {}
      _ => return DefWindowProcW(window, message, wparam, lparam),
    }
    LRESULT(0)
  }

  fn handle_reorder(&mut self) {
    let matches = match self.config.border_z_order {
      BorderZOrder::AboveWindow => {
        (unsafe { GetWindow(self.tracking_hwnd, GW_HWNDPREV) })
          == self.border_hwnd.0
      }
      BorderZOrder::BelowWindow => {
        (unsafe { GetWindow(self.tracking_hwnd, GW_HWNDNEXT) })
          == self.border_hwnd.0
      }
    };
    if !matches {
      let _ = self.update_position(None);
    }
    self.last_reorder_time = Some(Instant::now());
  }
}

fn window_corner_preference(
  hwnd: HWND,
) -> Option<DWM_WINDOW_CORNER_PREFERENCE> {
  let mut pref = DWM_WINDOW_CORNER_PREFERENCE::default();
  #[allow(clippy::cast_possible_truncation)]
  let pref_size =
    std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32;
  unsafe {
    DwmGetWindowAttribute(
      hwnd,
      DWMWA_WINDOW_CORNER_PREFERENCE,
      ptr::addr_of_mut!(pref).cast(),
      pref_size,
    )
  }
  .ok()
  .map(|()| pref)
}
