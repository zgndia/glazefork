//! Native Direct2D + DirectComposition window border engine.
//!
//! Design and rendering pipeline adapted from MIT-licensed
//! `luke-you/tacky-borders`
//! (<https://github.com/luke-you/tacky-borders>), Copyright (c) 2024
//! luke-you. See `THIRD_PARTY_LICENSES.md` for the verbatim MIT
//! permission notice. Distributed as part of `zgndia/glazewm` under GNU
//! GPL v3.0 (`LICENSE.md`).

mod animations;
mod colors;
mod drawer;
mod effects;
mod window_border;

use std::{
  collections::{HashMap, HashSet},
  ffi::OsString,
  os::windows::ffi::OsStringExt,
  path::PathBuf,
  ptr,
  sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    Arc, Mutex, OnceLock, RwLock,
  },
  thread::{self, JoinHandle},
  time::Duration,
};

use regex::Regex;
use window_border::WindowBorder;
use windows::{
  core::{s, w, ComInterface, PCWSTR, PWSTR},
  Win32::{
    Foundation::{
      CloseHandle, BOOL, ERROR_CLASS_ALREADY_EXISTS, HANDLE, HMODULE,
      HWND, LPARAM, TRUE, WAIT_OBJECT_0, WPARAM,
    },
    Graphics::{
      Direct2D::{
        D2D1CreateFactory, ID2D1Device, ID2D1Factory1,
        D2D1_FACTORY_TYPE_MULTI_THREADED,
      },
      Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL,
        D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_9_1, D3D_FEATURE_LEVEL_9_2,
        D3D_FEATURE_LEVEL_9_3,
      },
      Direct3D11::{
        D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_SDK_VERSION,
      },
      Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
      Dxgi::{
        CreateDXGIFactory2, IDXGIAdapter, IDXGIDevice, IDXGIFactory6,
        DXGI_ADAPTER_DESC, DXGI_GPU_PREFERENCE_UNSPECIFIED,
      },
      Gdi::{
        GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
      },
    },
    System::{
      LibraryLoader::{GetModuleHandleW, GetProcAddress},
      Threading::{
        OpenProcess, OpenThread, QueryFullProcessImageNameW,
        WaitForMultipleObjects, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, THREAD_SYNCHRONIZE,
      },
    },
    UI::{
      Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
      HiDpi::{GetDpiForMonitor, MONITOR_DPI_TYPE},
      WindowsAndMessaging::{
        DispatchMessageW, EnumWindows, GetForegroundWindow, GetMessageW,
        GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId,
        IsIconic, IsWindow, IsWindowVisible, LoadCursorW, PostMessageW,
        PostThreadMessageW, RealGetWindowClassW, RegisterClassExW,
        SendNotifyMessageW, SetLayeredWindowAttributes, TranslateMessage,
        CHILDID_SELF, EVENT_MAX, EVENT_MIN, EVENT_OBJECT_CLOAKED,
        EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
        EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_REORDER,
        EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED,
        EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
        EVENT_SYSTEM_MINIMIZESTART, GWL_EXSTYLE, GWL_STYLE, IDC_ARROW,
        LWA_ALPHA, MSG, OBJID_CLIENT, OBJID_CURSOR, OBJID_WINDOW,
        WINDOW_EX_STYLE, WINDOW_STYLE, WINEVENT_OUTOFCONTEXT,
        WINEVENT_SKIPOWNPROCESS, WM_APP, WM_NCDESTROY, WM_QUIT,
        WNDCLASSEXW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_WINDOWEDGE, WS_MAXIMIZE,
      },
    },
  },
};

use crate::{
  BorderEnableMode, BorderRuleMatchKind, BorderRuleMatchStrategy,
  BorderWindowRuleConfig, BordersConfig,
};

pub(crate) const BORDER_CLASS_NAME: PCWSTR = w!("GlazeFork_Border");

pub(crate) const WM_APP_LOCATIONCHANGE: u32 = WM_APP;
pub(crate) const WM_APP_REORDER: u32 = WM_APP + 1;
pub(crate) const WM_APP_FOREGROUND: u32 = WM_APP + 2;
pub(crate) const WM_APP_SHOWUNCLOAKED: u32 = WM_APP + 3;
pub(crate) const WM_APP_HIDECLOAKED: u32 = WM_APP + 4;
pub(crate) const WM_APP_MINIMIZESTART: u32 = WM_APP + 5;
pub(crate) const WM_APP_MINIMIZEEND: u32 = WM_APP + 6;
pub(crate) const WM_APP_ANIMATE: u32 = WM_APP + 7;
pub(crate) const WM_APP_RECREATE_DRAWER: u32 = WM_APP + 9;

static ACTIVE_SHARED: OnceLock<RwLock<Option<Arc<BorderSharedState>>>> =
  OnceLock::new();

fn active_shared_slot() -> &'static RwLock<Option<Arc<BorderSharedState>>>
{
  ACTIVE_SHARED.get_or_init(|| RwLock::new(None))
}

fn current_shared() -> Option<Arc<BorderSharedState>> {
  active_shared_slot().read().ok()?.clone()
}

/// Returns `true` when GlazeFork's native border engine is currently
/// active.
#[must_use]
pub fn is_native_borders_active() -> bool {
  current_shared().is_some()
}

/// Hides the native border overlay belonging to `src_hwnd` during DWM
/// proxy animations, returning `(border_hwnd, original_alpha)`.
#[must_use]
pub(crate) fn hide_native_border(src_hwnd: HWND) -> Option<(HWND, u8)> {
  let shared = current_shared()?;
  let border_isize = *shared.borders.lock().ok()?.get(&src_hwnd.0)?;
  let border_hwnd = HWND(border_isize);
  unsafe { SetLayeredWindowAttributes(border_hwnd, None, 0, LWA_ALPHA) }
    .ok()?;
  Some((border_hwnd, 255))
}

pub(crate) struct DirectXDevices {
  pub(crate) dxgi_device: IDXGIDevice,
  pub(crate) d2d_device: ID2D1Device,
}

impl DirectXDevices {
  fn new(factory: &ID2D1Factory1) -> Result<Self, String> {
    let levels = [
      D3D_FEATURE_LEVEL_11_1,
      D3D_FEATURE_LEVEL_11_0,
      D3D_FEATURE_LEVEL_10_1,
      D3D_FEATURE_LEVEL_10_0,
      D3D_FEATURE_LEVEL_9_3,
      D3D_FEATURE_LEVEL_9_2,
      D3D_FEATURE_LEVEL_9_1,
    ];
    let mut d3d_device: Option<ID3D11Device> = None;
    let mut achieved = D3D_FEATURE_LEVEL::default();

    unsafe {
      D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        HMODULE(0),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        Some(&levels),
        D3D11_SDK_VERSION,
        Some(&raw mut d3d_device),
        Some(&raw mut achieved),
        None,
      )
      .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
    }

    let d3d = d3d_device
      .ok_or_else(|| "D3D11CreateDevice returned None".to_string())?;
    let dxgi_device: IDXGIDevice =
      d3d.cast().map_err(|e| format!("cast IDXGIDevice: {e}"))?;
    let d2d_device = unsafe { factory.CreateDevice(&dxgi_device) }
      .map_err(|e| format!("CreateDevice(D2D): {e}"))?;

    Ok(Self {
      dxgi_device,
      d2d_device,
    })
  }

  pub(crate) fn recreate_if_needed(
    &mut self,
    factory: &ID2D1Factory1,
  ) -> Result<(), String> {
    let dxgi_factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(0) }
      .map_err(|e| format!("CreateDXGIFactory2: {e}"))?;
    let new_adapter: IDXGIAdapter = unsafe {
      dxgi_factory
        .EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_UNSPECIFIED)
    }
    .map_err(|e| format!("EnumAdapterByGpuPreference: {e}"))?;
    let mut new_desc = DXGI_ADAPTER_DESC::default();
    unsafe { new_adapter.GetDesc(&raw mut new_desc) }
      .map_err(|e| format!("GetDesc(new): {e}"))?;
    let new_luid = new_desc.AdapterLuid;

    let curr_adapter: IDXGIAdapter =
      unsafe { self.dxgi_device.GetAdapter() }
        .map_err(|e| format!("GetAdapter(curr): {e}"))?;
    let mut curr_desc = DXGI_ADAPTER_DESC::default();
    unsafe { curr_adapter.GetDesc(&raw mut curr_desc) }
      .map_err(|e| format!("GetDesc(curr): {e}"))?;
    let curr_luid = curr_desc.AdapterLuid;

    if curr_luid != new_luid {
      tracing::info!("Recreating DirectX devices after adapter change.");
      *self = Self::new(factory)?;
    }
    Ok(())
  }
}

pub(crate) struct BorderSharedState {
  pub(crate) borders: Mutex<HashMap<isize, isize>>,
  pub(crate) initial_windows: Mutex<HashSet<isize>>,
  pub(crate) active_window: AtomicIsize,
  pub(crate) config: BordersConfig,
  pub(crate) render_factory: ID2D1Factory1,
  pub(crate) directx_devices: RwLock<Option<DirectXDevices>>,
  pub(crate) stop_flag: AtomicBool,
}

// SAFETY: Direct2D factory is created with
// `D2D1_FACTORY_TYPE_MULTI_THREADED`, and all mutable access is guarded by
// Mutex/RwLock/Atomics.
unsafe impl Send for BorderSharedState {}
unsafe impl Sync for BorderSharedState {}

/// Manages the lifecycle of GlazeFork's native Direct2D/DirectComposition
/// border overlay windows.
pub struct BorderManager {
  config: BordersConfig,
  shared: Option<Arc<BorderSharedState>>,
  hook_thread_id: u32,
  hook_thread: Option<JoinHandle<()>>,
  poller_thread: Option<JoinHandle<()>>,
}

impl BorderManager {
  /// Starts the native border engine using `config`.
  #[allow(clippy::too_many_lines)]
  pub fn start(config: BordersConfig) -> Result<Self, String> {
    if !config.enabled {
      return Ok(Self {
        config,
        shared: None,
        hook_thread_id: 0,
        hook_thread: None,
        poller_thread: None,
      });
    }

    register_border_class()?;

    let render_factory: ID2D1Factory1 = unsafe {
      D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)
        .map_err(|e| format!("D2D1CreateFactory: {e}"))?
    };
    let devices = DirectXDevices::new(&render_factory)?;

    let shared = Arc::new(BorderSharedState {
      borders: Mutex::new(HashMap::new()),
      initial_windows: Mutex::new(HashSet::new()),
      active_window: AtomicIsize::new(unsafe { GetForegroundWindow() }.0),
      config: config.clone(),
      render_factory,
      directx_devices: RwLock::new(Some(devices)),
      stop_flag: AtomicBool::new(false),
    });

    if let Ok(mut slot) = active_shared_slot().write() {
      *slot = Some(Arc::clone(&shared));
    }

    // Spawn the WinEventHook thread with its own message pump.
    let (tid_tx, tid_rx) = std::sync::mpsc::channel();
    let hook_shared = Arc::clone(&shared);
    let hook_thread = thread::Builder::new()
      .name("glazewm-borders-hook".into())
      .spawn(move || {
        let tid = unsafe {
          windows::Win32::System::Threading::GetCurrentThreadId()
        };
        let hook = unsafe {
          SetWinEventHook(
            EVENT_MIN,
            EVENT_MAX,
            HMODULE(0),
            Some(process_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
          )
        };
        let _ = tid_tx.send(tid);

        let mut msg = MSG::default();
        while unsafe { GetMessageW(&raw mut msg, HWND(0), 0, 0) }.as_bool()
        {
          if hook_shared.stop_flag.load(Ordering::Relaxed) {
            break;
          }
          unsafe {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
          }
        }

        if hook.0 != 0 {
          unsafe {
            let _ = UnhookWinEvent(hook);
          }
        }
      })
      .map_err(|e| format!("spawn borders hook thread: {e}"))?;

    let hook_thread_id = tid_rx.recv().unwrap_or(0);

    // Enumerate existing visible top-level windows.
    unsafe {
      let _ = EnumWindows(
        Some(enumerate_windows_callback),
        LPARAM(Arc::as_ptr(&shared) as isize),
      );
    }

    // Spawn 100ms poller for foreground fallback & dead-HWND reaping.
    let poller_shared = Arc::clone(&shared);
    let poller_thread = thread::Builder::new()
      .name("glazewm-borders-poll".into())
      .spawn(move || {
        while !poller_shared.stop_flag.load(Ordering::Relaxed) {
          let old_active =
            poller_shared.active_window.load(Ordering::Relaxed);
          let new_active = unsafe { GetForegroundWindow() }.0;
          if new_active != 0 && new_active != old_active {
            handle_foreground_event(
              &poller_shared,
              HWND(new_active),
              HWND(old_active),
            );
          }

          let dead: Vec<HWND> = poller_shared
            .borders
            .lock()
            .ok()
            .map_or_else(Vec::new, |map| {
              map
                .keys()
                .map(|&k| HWND(k))
                .filter(|&hwnd| !is_window(hwnd))
                .collect()
            });
          for hwnd in dead {
            destroy_border_for_window(&poller_shared, hwnd);
          }

          thread::sleep(Duration::from_millis(100));
        }
      })
      .map_err(|e| format!("spawn borders poll thread: {e}"))?;

    Ok(Self {
      config,
      shared: Some(shared),
      hook_thread_id,
      hook_thread: Some(hook_thread),
      poller_thread: Some(poller_thread),
    })
  }

  /// Reloads borders if `config` changed.
  pub fn reload(&mut self, config: BordersConfig) -> Result<(), String> {
    if self.config == config {
      return Ok(());
    }

    self.stop();
    let next = Self::start(config)?;
    *self = next;
    Ok(())
  }

  /// Stops all border threads and destroys every overlay window cleanly.
  pub fn stop(&mut self) {
    let Some(shared) = self.shared.take() else {
      return;
    };

    shared.stop_flag.store(true, Ordering::Relaxed);

    if let Ok(mut slot) = active_shared_slot().write() {
      *slot = None;
    }

    if self.hook_thread_id != 0 {
      unsafe {
        let _ = PostThreadMessageW(
          self.hook_thread_id,
          WM_QUIT,
          WPARAM(0),
          LPARAM(0),
        );
      }
      self.hook_thread_id = 0;
    }

    if let Some(handle) = self.hook_thread.take() {
      let _ = handle.join();
    }
    if let Some(handle) = self.poller_thread.take() {
      let _ = handle.join();
    }

    let border_hwnds: Vec<HWND> =
      shared.borders.lock().ok().map_or_else(Vec::new, |map| {
        map.values().map(|&v| HWND(v)).collect()
      });

    let thread_ids: HashSet<u32> = border_hwnds
      .iter()
      .filter_map(|&hwnd| {
        let tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
        (tid != 0).then_some(tid)
      })
      .collect();

    let thread_handles: Vec<HANDLE> = thread_ids
      .into_iter()
      .filter_map(|tid| {
        unsafe { OpenThread(THREAD_SYNCHRONIZE, false, tid) }.ok()
      })
      .collect();

    for hwnd in border_hwnds {
      unsafe {
        let _ =
          SendNotifyMessageW(hwnd, WM_NCDESTROY, WPARAM(0), LPARAM(0));
      }
    }

    if !thread_handles.is_empty() {
      let res =
        unsafe { WaitForMultipleObjects(&thread_handles, true, 1000) };
      let start = WAIT_OBJECT_0.0;
      #[allow(clippy::cast_possible_truncation)]
      let end = start + thread_handles.len() as u32;
      if !(start..end).contains(&res.0) {
        tracing::warn!("Timed out waiting for border threads to exit.");
      }
      for h in thread_handles {
        unsafe {
          let _ = CloseHandle(h);
        }
      }
    }
  }
}

impl Drop for BorderManager {
  fn drop(&mut self) {
    self.stop();
  }
}

fn register_border_class() -> Result<(), String> {
  unsafe {
    let hinstance = GetModuleHandleW(None)
      .map_err(|e| format!("GetModuleHandleW: {e}"))?;
    #[allow(clippy::cast_possible_truncation)]
    let cb_size = std::mem::size_of::<WNDCLASSEXW>() as u32;
    let wnd_class = WNDCLASSEXW {
      cbSize: cb_size,
      lpfnWndProc: Some(WindowBorder::s_wnd_proc),
      hInstance: hinstance.into(),
      lpszClassName: BORDER_CLASS_NAME,
      hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
      ..Default::default()
    };

    if RegisterClassExW(&raw const wnd_class) == 0 {
      let err = windows::core::Error::from_win32();
      if err.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
        return Err(format!("RegisterClassExW(GlazeFork_Border): {err}"));
      }
    }
  }
  Ok(())
}

unsafe extern "system" fn enumerate_windows_callback(
  hwnd: HWND,
  lparam: LPARAM,
) -> BOOL {
  let shared = &*(lparam.0 as *const BorderSharedState);
  let Some(shared_arc) = current_shared() else {
    return BOOL(0);
  };
  let _ = shared;

  if is_window_top_level(hwnd) {
    if is_window_visible(hwnd) && !is_window_cloaked(hwnd) {
      let resolved = resolve_border_config(&shared_arc.config, hwnd);
      if let Some(cfg) = resolved {
        create_border_for_window(Arc::clone(&shared_arc), hwnd, cfg, true);
      }
    }
    if let Ok(mut initial) = shared_arc.initial_windows.lock() {
      initial.insert(hwnd.0);
    }
  }
  TRUE
}

extern "system" fn process_win_event(
  _hook: HWINEVENTHOOK,
  event: u32,
  hwnd: HWND,
  id_object: i32,
  id_child: i32,
  _event_thread: u32,
  _event_time: u32,
) {
  if id_object == OBJID_CURSOR.0 {
    return;
  }
  let Some(shared) = current_shared() else {
    return;
  };
  if shared.stop_flag.load(Ordering::Relaxed) {
    return;
  }

  match event {
    EVENT_OBJECT_LOCATIONCHANGE => {
      if id_child != CHILDID_SELF.cast_signed() {
        return;
      }
      if let Some(border) = get_border_for_window(&shared, hwnd) {
        unsafe {
          let _ = SendNotifyMessageW(
            border,
            WM_APP_LOCATIONCHANGE,
            WPARAM(0),
            LPARAM(0),
          );
        }
      }
    }
    EVENT_OBJECT_REORDER => {
      if id_object != OBJID_CLIENT.0 {
        return;
      }
      let borders: Vec<HWND> =
        shared.borders.lock().ok().map_or_else(Vec::new, |m| {
          m.values().map(|&v| HWND(v)).collect()
        });
      for border in borders {
        if is_window_visible(border) {
          unsafe {
            let _ =
              PostMessageW(border, WM_APP_REORDER, WPARAM(0), LPARAM(0));
          }
        }
      }
    }
    EVENT_SYSTEM_FOREGROUND => {
      let best = unsafe { GetForegroundWindow() };
      handle_foreground_event(&shared, best, hwnd);
    }
    EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED => {
      if id_object == OBJID_WINDOW.0 {
        show_border_for_window(&shared, hwnd);
      }
    }
    EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED => {
      if id_object == OBJID_WINDOW.0 {
        if let Some(border) = get_border_for_window(&shared, hwnd) {
          unsafe {
            let _ = PostMessageW(
              border,
              WM_APP_HIDECLOAKED,
              WPARAM(0),
              LPARAM(0),
            );
          }
        }
      }
    }
    EVENT_SYSTEM_MINIMIZESTART => {
      if let Some(border) = get_border_for_window(&shared, hwnd) {
        unsafe {
          let _ = PostMessageW(
            border,
            WM_APP_MINIMIZESTART,
            WPARAM(0),
            LPARAM(0),
          );
        }
      }
    }
    EVENT_SYSTEM_MINIMIZEEND => {
      if let Some(border) = get_border_for_window(&shared, hwnd) {
        unsafe {
          let _ =
            PostMessageW(border, WM_APP_MINIMIZEEND, WPARAM(0), LPARAM(0));
        }
      }
    }
    EVENT_OBJECT_DESTROY
      if id_object == OBJID_WINDOW.0
        && id_child == CHILDID_SELF.cast_signed() =>
    {
      destroy_border_for_window(&shared, hwnd);
    }
    _ => {}
  }
}

fn handle_foreground_event(
  shared: &BorderSharedState,
  best_guess: HWND,
  fallback: HWND,
) {
  let next_active = if best_guess.0 != 0 {
    best_guess.0
  } else {
    fallback.0
  };
  shared.active_window.store(next_active, Ordering::Relaxed);

  let targets: Vec<HWND> =
    shared.borders.lock().ok().map_or_else(Vec::new, |map| {
      map
        .iter()
        .filter_map(|(&src, &border)| {
          let b = HWND(border);
          (is_window_visible(b) || src == next_active).then_some(b)
        })
        .collect()
    });

  for border in targets {
    unsafe {
      let _ =
        PostMessageW(border, WM_APP_FOREGROUND, WPARAM(0), LPARAM(0));
    }
  }
}

fn get_border_for_window(
  shared: &BorderSharedState,
  hwnd: HWND,
) -> Option<HWND> {
  let map = shared.borders.lock().ok()?;
  map.get(&hwnd.0).map(|&v| HWND(v))
}

fn show_border_for_window(shared: &Arc<BorderSharedState>, hwnd: HWND) {
  if let Some(border) = get_border_for_window(shared, hwnd) {
    unsafe {
      let _ =
        PostMessageW(border, WM_APP_SHOWUNCLOAKED, WPARAM(0), LPARAM(0));
    }
    return;
  }

  if is_window_top_level(hwnd)
    && is_window_visible(hwnd)
    && !is_window_cloaked(hwnd)
  {
    let is_initial = shared
      .initial_windows
      .lock()
      .is_ok_and(|s| s.contains(&hwnd.0));
    if let Some(cfg) = resolve_border_config(&shared.config, hwnd) {
      create_border_for_window(Arc::clone(shared), hwnd, cfg, is_initial);
    }
  }
}

fn destroy_border_for_window(shared: &BorderSharedState, hwnd: HWND) {
  if let Some(border) = get_border_for_window(shared, hwnd) {
    unsafe {
      let _ =
        SendNotifyMessageW(border, WM_NCDESTROY, WPARAM(0), LPARAM(0));
    }
  }
}

fn create_border_for_window(
  shared: Arc<BorderSharedState>,
  tracking_hwnd: HWND,
  config: BordersConfig,
  is_initial: bool,
) {
  let tracking_isize = tracking_hwnd.0;

  let _ = thread::Builder::new().name("glazewm-border".into()).spawn(
    move || {
      if shared.stop_flag.load(Ordering::Relaxed) {
        return;
      }

      let tracking_hwnd = HWND(tracking_isize);
      let mut border = {
        let Ok(mut map) = shared.borders.lock() else {
          return;
        };
        if map.contains_key(&tracking_isize) {
          return;
        }
        let Ok(border) = WindowBorder::new(
          tracking_hwnd,
          config,
          Arc::clone(&shared),
          is_initial,
        ) else {
          return;
        };
        map.insert(tracking_isize, border.border_hwnd.0 .0);
        border
      };

      if let Err(err) = border.init() {
        tracing::debug!("Failed to initialize native border: {err}");
      } else {
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&raw mut msg, HWND(0), 0, 0) }.as_bool()
        {
          unsafe {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
          }
        }
      }

      if let Ok(mut map) = shared.borders.lock() {
        map.remove(&tracking_isize);
      }
    },
  );
}

fn resolve_border_config(
  global: &BordersConfig,
  hwnd: HWND,
) -> Option<BordersConfig> {
  let matched = match_border_rule(&global.window_rules, hwnd);
  if let Some(rule) = matched {
    match rule.enabled {
      Some(BorderEnableMode::Bool(false)) => return None,
      Some(BorderEnableMode::Bool(true)) => {
        return Some(apply_rule(global, rule));
      }
      _ => {
        if has_filtered_style(hwnd) {
          return None;
        }
        return Some(apply_rule(global, rule));
      }
    }
  }

  if has_filtered_style(hwnd) {
    return None;
  }
  Some(global.clone())
}

fn apply_rule(
  global: &BordersConfig,
  rule: &BorderWindowRuleConfig,
) -> BordersConfig {
  BordersConfig {
    enabled: global.enabled,
    border_width: rule.border_width.unwrap_or(global.border_width),
    border_offset: rule.border_offset.unwrap_or(global.border_offset),
    border_radius: rule.border_radius.unwrap_or(global.border_radius),
    border_z_order: rule.border_z_order.unwrap_or(global.border_z_order),
    follow_native_border: rule
      .follow_native_border
      .unwrap_or(global.follow_native_border),
    initialize_delay: rule
      .initialize_delay
      .unwrap_or(global.initialize_delay),
    unminimize_delay: rule
      .unminimize_delay
      .unwrap_or(global.unminimize_delay),
    active_color: rule
      .active_color
      .clone()
      .unwrap_or_else(|| global.active_color.clone()),
    inactive_color: rule
      .inactive_color
      .clone()
      .unwrap_or_else(|| global.inactive_color.clone()),
    animations: rule
      .animations
      .clone()
      .unwrap_or_else(|| global.animations.clone()),
    effects: rule
      .effects
      .clone()
      .unwrap_or_else(|| global.effects.clone()),
    window_rules: Vec::new(),
  }
}

fn match_border_rule(
  rules: &[BorderWindowRuleConfig],
  hwnd: HWND,
) -> Option<&BorderWindowRuleConfig> {
  let mut title_cache: Option<String> = None;
  let mut class_cache: Option<String> = None;
  let mut proc_cache: Option<String> = None;

  for rule in rules {
    let (Some(kind), Some(target)) = (rule.kind, rule.name.as_deref())
    else {
      continue;
    };

    let subject = match kind {
      BorderRuleMatchKind::Title => {
        title_cache.get_or_insert_with(|| get_window_title(hwnd))
      }
      BorderRuleMatchKind::Class => {
        class_cache.get_or_insert_with(|| get_window_class(hwnd))
      }
      BorderRuleMatchKind::Process => {
        proc_cache.get_or_insert_with(|| get_window_process_name(hwnd))
      }
    };

    let is_match = match rule.strategy.unwrap_or_default() {
      BorderRuleMatchStrategy::Equals => {
        subject.eq_ignore_ascii_case(target)
      }
      BorderRuleMatchStrategy::Contains => {
        subject.to_lowercase().contains(&target.to_lowercase())
      }
      BorderRuleMatchStrategy::Regex => {
        Regex::new(target).is_ok_and(|re| re.is_match(subject))
      }
    };

    if is_match {
      return Some(rule);
    }
  }
  None
}

pub(crate) fn get_active_hwnd(shared: &BorderSharedState) -> isize {
  shared.active_window.load(Ordering::Relaxed)
}

pub(crate) fn is_window(hwnd: HWND) -> bool {
  hwnd.0 != 0 && unsafe { IsWindow(hwnd) }.as_bool()
}

pub(crate) fn is_window_visible(hwnd: HWND) -> bool {
  unsafe { IsWindowVisible(hwnd) }.as_bool()
}

pub(crate) fn is_window_minimized(hwnd: HWND) -> bool {
  unsafe { IsIconic(hwnd) }.as_bool()
}

pub(crate) fn is_window_arranged(hwnd: HWND) -> bool {
  type IsWindowArrangedFn = unsafe extern "system" fn(HWND) -> BOOL;
  static FN_PTR: OnceLock<Option<IsWindowArrangedFn>> = OnceLock::new();

  let func = *FN_PTR.get_or_init(|| unsafe {
    let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
    let proc = GetProcAddress(user32, s!("IsWindowArranged"))?;
    Some(std::mem::transmute::<
      unsafe extern "system" fn() -> isize,
      IsWindowArrangedFn,
    >(proc))
  });

  func.is_some_and(|f| unsafe { f(hwnd) }.as_bool())
}

pub(crate) fn is_window_cloaked(hwnd: HWND) -> bool {
  let mut cloaked = 0u32;
  #[allow(clippy::cast_possible_truncation)]
  let cloaked_size = std::mem::size_of::<u32>() as u32;
  unsafe {
    DwmGetWindowAttribute(
      hwnd,
      DWMWA_CLOAKED,
      ptr::addr_of_mut!(cloaked).cast(),
      cloaked_size,
    )
  }
  .is_ok()
    && cloaked != 0
}

fn is_window_top_level(hwnd: HWND) -> bool {
  let style = unsafe {
    WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE).cast_unsigned())
  };
  !style.contains(WS_CHILD)
}

fn has_filtered_style(hwnd: HWND) -> bool {
  let ex_style = unsafe {
    WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE).cast_unsigned())
  };
  ex_style.contains(WS_EX_TOOLWINDOW)
    || ex_style.contains(WS_EX_NOACTIVATE)
}

pub(crate) fn has_native_border(hwnd: HWND) -> bool {
  let style = unsafe {
    WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE).cast_unsigned())
  };
  let ex_style = unsafe {
    WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE).cast_unsigned())
  };
  !style.contains(WS_MAXIMIZE) && ex_style.contains(WS_EX_WINDOWEDGE)
}

fn get_window_title(hwnd: HWND) -> String {
  let mut buf = [0u16; 256];
  let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
  if len <= 0 {
    return String::new();
  }
  #[allow(clippy::cast_sign_loss)]
  let len = len as usize;
  String::from_utf16_lossy(&buf[..len])
}

fn get_window_class(hwnd: HWND) -> String {
  let mut buf = [0u16; 256];
  let len = unsafe { RealGetWindowClassW(hwnd, &mut buf) };
  if len == 0 {
    return String::new();
  }
  String::from_utf16_lossy(&buf[..len as usize])
}

fn get_window_process_name(hwnd: HWND) -> String {
  let mut pid = 0u32;
  if unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) } == 0
    || pid == 0
  {
    return String::new();
  }
  let Ok(process) = (unsafe {
    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
  }) else {
    return String::new();
  };

  let mut buf = [0u16; 260];
  #[allow(clippy::cast_possible_truncation)]
  let mut size = buf.len() as u32;
  let ok = unsafe {
    QueryFullProcessImageNameW(
      process,
      PROCESS_NAME_WIN32,
      PWSTR(buf.as_mut_ptr()),
      &raw mut size,
    )
  }
  .is_ok();
  unsafe {
    let _ = CloseHandle(process);
  }
  if !ok || size == 0 {
    return String::new();
  }
  let path = PathBuf::from(OsString::from_wide(&buf[..size as usize]));
  path
    .file_stem()
    .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
}

pub(crate) fn monitor_from_window(hwnd: HWND) -> HMONITOR {
  unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
}

pub(crate) fn get_dpi_for_monitor(
  monitor: HMONITOR,
  dpi_type: MONITOR_DPI_TYPE,
) -> Option<u32> {
  let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
  unsafe {
    GetDpiForMonitor(monitor, dpi_type, &raw mut dpi_x, &raw mut dpi_y)
  }
  .ok()
  .map(|()| dpi_x)
}

pub(crate) fn get_monitor_info(
  monitor: HMONITOR,
) -> Result<MONITORINFO, String> {
  #[allow(clippy::cast_possible_truncation)]
  let cb_size = std::mem::size_of::<MONITORINFO>() as u32;
  let mut mi = MONITORINFO {
    cbSize: cb_size,
    ..Default::default()
  };
  if !unsafe { GetMonitorInfoW(monitor, &raw mut mi) }.as_bool() {
    return Err("GetMonitorInfoW failed".into());
  }
  Ok(mi)
}

pub(crate) fn is_windows_11() -> bool {
  static IS_WIN11: OnceLock<bool> = OnceLock::new();
  *IS_WIN11.get_or_init(|| {
    // Windows 11 is NT 10.0 build >= 22000; check CurrentBuildNumber via
    // registry to avoid adding Wdk feature dependency.
    let mut buf = [0u16; 32];
    #[allow(clippy::cast_possible_truncation)]
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
      windows::Win32::System::Registry::RegGetValueW(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
        w!("CurrentBuildNumber"),
        windows::Win32::System::Registry::RRF_RT_REG_SZ,
        None,
        Some(buf.as_mut_ptr().cast()),
        Some(&raw mut size),
      )
    };
    if status.is_err() {
      return true;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..len]);
    s.trim().parse::<u32>().is_ok_and(|b| b >= 22000)
  })
}
