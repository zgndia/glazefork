use std::{
  collections::HashMap,
  sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc as std_mpsc, Mutex, OnceLock, PoisonError,
  },
  thread::JoinHandle,
  time::{Duration, Instant},
};

use tokio::sync::mpsc;
use windows::{
  core::w,
  Win32::{
    Foundation::{COLORREF, HWND, LPARAM, WPARAM},
    Graphics::{
      Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
      Gdi::{
        RedrawWindow, HRGN, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME,
        RDW_INVALIDATE,
      },
    },
    System::Threading::{
      GetCurrentThread, GetCurrentThreadId, SetThreadPriority,
      THREAD_PRIORITY_HIGHEST,
    },
    UI::{
      Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
      WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, DispatchMessageW, GetAncestor,
        GetClassNameW, GetLayeredWindowAttributes, GetMessageW, GetWindow,
        GetWindowLongPtrW, IsWindow, IsWindowVisible, KillTimer,
        PeekMessageW, PostThreadMessageW, RegisterShellHookWindow,
        RegisterWindowMessageW, SetLayeredWindowAttributes, SetTimer,
        SetWindowLongPtrW, TranslateMessage, EVENT_OBJECT_CLOAKED,
        EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
        EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE,
        EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED,
        EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
        EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND,
        EVENT_SYSTEM_MOVESIZESTART, GA_ROOT, GWL_EXSTYLE, GWL_STYLE,
        GW_OWNER, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA,
        LWA_COLORKEY, MSG, MSGFLT_ALLOW, OBJID_WINDOW, PM_NOREMOVE,
        WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_TIMER,
        WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_THICKFRAME,
      },
    },
  },
};

use super::NativeWindow;
use crate::{Dispatcher, DispatcherExtWindows, WindowEvent, WindowId};

/// Shell hook code for a window's taskbar button flashing.
const HSHELL_FLASH: u32 = 0x8006;

/// Timer ID on the hidden message window for sweeping expired pre-hidden
/// windows so no window can ever remain hidden if it is never managed.
const PRE_HIDE_TIMER_ID: usize = 0x5048_4944;

/// Interval for the pre-hide failsafe sweep timer.
const PRE_HIDE_TIMER_INTERVAL_MS: u32 = 250;

/// Maximum time a newly created window may remain pre-hidden before being
/// unconditionally restored to opaque.
const PRE_HIDE_FAILSAFE_TIMEOUT: Duration = Duration::from_millis(600);

/// Maximum number of concurrent worker threads allowed to perform
/// cross-thread `SetWindowLongPtrW(WS_EX_LAYERED)` calls so one busy
/// target window cannot stall `EVENT_OBJECT_CREATE` handling for others.
const MAX_PRE_HIDE_WORKERS: usize = 8;

static ACTIVE_PRE_HIDE_WORKERS: AtomicUsize = AtomicUsize::new(0);

struct PreHideWorkerGuard;

impl Drop for PreHideWorkerGuard {
  fn drop(&mut self) {
    ACTIVE_PRE_HIDE_WORKERS.fetch_sub(1, Ordering::AcqRel);
  }
}

fn try_acquire_pre_hide_worker() -> Option<PreHideWorkerGuard> {
  ACTIVE_PRE_HIDE_WORKERS
    .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
      (count < MAX_PRE_HIDE_WORKERS).then_some(count + 1)
    })
    .ok()
    .map(|_| PreHideWorkerGuard)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PreHideState {
  Pending,
  Applied(Instant),
}

/// Tracks top-level windows temporarily made transparent (`alpha = 0`) on
/// `EVENT_OBJECT_CREATE` so they never paint a center-screen flash before
/// GlazeFork positions them.
#[derive(Debug, Default)]
struct PreHiddenRegistry {
  entries: HashMap<WindowId, PreHideState>,
}

impl PreHiddenRegistry {
  fn mark_pending(&mut self, window_id: WindowId) -> bool {
    if self.entries.contains_key(&window_id) {
      return false;
    }
    self.entries.insert(window_id, PreHideState::Pending);
    true
  }

  fn is_pending(&self, window_id: WindowId) -> bool {
    matches!(self.entries.get(&window_id), Some(PreHideState::Pending))
  }

  fn mark_applied(&mut self, window_id: WindowId, now: Instant) -> bool {
    if self.is_pending(window_id) {
      self.entries.insert(window_id, PreHideState::Applied(now));
      true
    } else {
      false
    }
  }

  fn clear_pending(&mut self, window_id: WindowId) {
    if self.is_pending(window_id) {
      self.entries.remove(&window_id);
    }
  }

  fn take(&mut self, window_id: WindowId) -> bool {
    matches!(
      self.entries.remove(&window_id),
      Some(PreHideState::Applied(_))
    )
  }

  fn drain_expired(
    &mut self,
    now: Instant,
    timeout: Duration,
  ) -> Vec<WindowId> {
    let expired = self
      .entries
      .iter()
      .filter_map(|(&id, state)| match *state {
        PreHideState::Applied(ts)
          if now.saturating_duration_since(ts) >= timeout =>
        {
          Some(id)
        }
        _ => None,
      })
      .collect::<Vec<_>>();
    for id in &expired {
      self.entries.remove(id);
    }
    expired
  }

  fn drain_all(&mut self) -> Vec<WindowId> {
    self
      .entries
      .drain()
      .filter_map(|(id, state)| {
        matches!(state, PreHideState::Applied(_)).then_some(id)
      })
      .collect()
  }
}

static PRE_HIDDEN: OnceLock<Mutex<PreHiddenRegistry>> = OnceLock::new();

fn pre_hidden_registry() -> &'static Mutex<PreHiddenRegistry> {
  PRE_HIDDEN.get_or_init(|| Mutex::new(PreHiddenRegistry::default()))
}

fn is_pre_hide_pending(window_id: WindowId) -> bool {
  pre_hidden_registry()
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .is_pending(window_id)
}

/// Removes `window_id` from the pre-hidden set (canceling any in-flight
/// worker) and returns `true` if `alpha = 0` had already been applied.
pub fn take_pre_hidden(window_id: WindowId) -> bool {
  pre_hidden_registry()
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .take(window_id)
}

/// Strips `WS_EX_LAYERED` from `window_id` if it is still valid and
/// fully transparent (`LWA_ALPHA = 0`), making it opaque again without
/// clobbering user-configured transparency effects.
pub fn restore_pre_hidden_opacity(window_id: WindowId) {
  unsafe {
    restore_hwnd_opacity(HWND(window_id.0));
  }
}

/// If `window_id` was pre-hidden, removes it from the registry and
/// restores it to opaque immediately.
pub fn restore_pre_hidden(window_id: WindowId) {
  if take_pre_hidden(window_id) {
    restore_pre_hidden_opacity(window_id);
  }
}

fn restore_expired_pre_hidden() {
  let expired = {
    let mut guard = pre_hidden_registry()
      .lock()
      .unwrap_or_else(PoisonError::into_inner);
    if guard.entries.is_empty() {
      return;
    }
    guard.drain_expired(Instant::now(), PRE_HIDE_FAILSAFE_TIMEOUT)
  };

  for id in expired {
    restore_pre_hidden_opacity(id);
  }
}

fn restore_all_pre_hidden() {
  let all = pre_hidden_registry()
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .drain_all();

  for id in all {
    restore_pre_hidden_opacity(id);
  }
}

unsafe fn restore_hwnd_opacity(hwnd: HWND) {
  if hwnd.0 == 0 || !IsWindow(hwnd).as_bool() {
    return;
  }

  let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
  #[allow(clippy::cast_possible_wrap)]
  let layered_flag = WS_EX_LAYERED.0 as isize;
  if (ex_style & layered_flag) == 0 {
    return;
  }

  let mut alpha = u8::MAX;
  let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
  let ok = GetLayeredWindowAttributes(
    hwnd,
    None,
    Some(&raw mut alpha),
    Some(&raw mut flags),
  )
  .is_ok();
  if !ok
    || !flags.contains(LWA_ALPHA)
    || flags.contains(LWA_COLORKEY)
    || alpha != 0
  {
    return;
  }

  let _ =
    SetLayeredWindowAttributes(hwnd, COLORREF(0), u8::MAX, LWA_ALPHA);
  SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !layered_flag);
  let _ = RedrawWindow(
    hwnd,
    None,
    HRGN::default(),
    RDW_ERASE | RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN,
  );
}

/// Returns `true` for transient browser transition windows whose
/// layered alpha animations must never be altered by pre-hiding.
fn is_excluded_pre_hide_class(class_name: &str) -> bool {
  class_name == "MozillaTransitionWindowClass"
}

/// Returns `true` when window styles indicate a resizable top-level app
/// window suitable for pre-hiding.
///
/// Requiring `WS_THICKFRAME` skips internal WinUI/COM message and adapter
/// windows (e.g. `DcppUserAdapterWindowClass`,
/// `SystemUserAdapterWindowClass`, `URL Moniker Notification Window`)
/// that carry `WS_CAPTION` without being tileable app windows.
fn is_pre_hide_style(style: u32, ex_style: u32) -> bool {
  if (style & WS_CHILD.0) != 0 {
    return false;
  }

  if (style & WS_THICKFRAME.0) == 0 {
    return false;
  }

  (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0))
    == 0
}

/// Returns `true` if `handle` is a candidate top-level application window
/// safe to pre-hide on `EVENT_OBJECT_CREATE`.
unsafe fn should_pre_hide(handle: HWND) -> bool {
  if IsWindowVisible(handle).as_bool() {
    return false;
  }

  if GetAncestor(handle, GA_ROOT) != handle {
    return false;
  }

  let mut class_buf = [0u16; 128];
  let class_len = GetClassNameW(handle, &mut class_buf);
  if class_len > 0 {
    #[allow(clippy::cast_sign_loss)]
    let class_name =
      String::from_utf16_lossy(&class_buf[..class_len as usize]);
    if is_excluded_pre_hide_class(&class_name) {
      return false;
    }
  }

  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let style = GetWindowLongPtrW(handle, GWL_STYLE) as u32;
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let ex_style = GetWindowLongPtrW(handle, GWL_EXSTYLE) as u32;
  if !is_pre_hide_style(style, ex_style) {
    return false;
  }

  if GetWindow(handle, GW_OWNER) != HWND(0) && (style & WS_CAPTION.0) == 0
  {
    return false;
  }

  let mut cloaked = 0u32;
  #[allow(clippy::cast_possible_truncation)]
  let cloaked_ok = DwmGetWindowAttribute(
    handle,
    DWMWA_CLOAKED,
    std::ptr::from_mut::<u32>(&mut cloaked).cast(),
    std::mem::size_of::<u32>() as u32,
  )
  .is_ok();
  if cloaked_ok && cloaked != 0 {
    return false;
  }

  !NativeWindow::new(handle.0).is_out_of_reach()
}

unsafe fn apply_pre_hide(hwnd: HWND) {
  let window_id = WindowId(hwnd.0);
  if !is_pre_hide_pending(window_id)
    || !IsWindow(hwnd).as_bool()
    || IsWindowVisible(hwnd).as_bool()
  {
    pre_hidden_registry()
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clear_pending(window_id);
    return;
  }

  let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
  #[allow(clippy::cast_possible_wrap)]
  let layered_flag = WS_EX_LAYERED.0 as isize;
  if (ex_style & layered_flag) != 0 {
    pre_hidden_registry()
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clear_pending(window_id);
    return;
  }

  // `SetWindowLongPtrW(GWL_EXSTYLE)` sends synchronous cross-thread
  // `WM_STYLECHANGING`/`WM_STYLECHANGED`, so it runs on a bounded worker
  // thread instead of blocking `PreHideThread`.
  SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | layered_flag);

  if !is_pre_hide_pending(window_id)
    || !IsWindow(hwnd).as_bool()
    || IsWindowVisible(hwnd).as_bool()
  {
    pre_hidden_registry()
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clear_pending(window_id);
    // Remove the transient `WS_EX_LAYERED` bit only if no caller has
    // configured layered attributes on this window yet, so
    // `layered_alpha_state()` never mistakes an aborted pre-hide for an
    // opaque `UpdateLayeredWindow` surface.
    let mut alpha = u8::MAX;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
    let has_attrs = GetLayeredWindowAttributes(
      hwnd,
      None,
      Some(&raw mut alpha),
      Some(&raw mut flags),
    )
    .is_ok();
    if !has_attrs
      && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) == (ex_style | layered_flag)
    {
      SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);
    }
    return;
  }

  if SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA).is_ok() {
    let still_active = pre_hidden_registry()
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .mark_applied(window_id, Instant::now());
    if !still_active {
      restore_hwnd_opacity(hwnd);
    }
  } else {
    pre_hidden_registry()
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clear_pending(window_id);
    let current_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if current_ex == (ex_style | layered_flag) {
      SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);
    }
  }
}

unsafe fn pre_hide_window(handle: HWND) {
  if !should_pre_hide(handle) {
    return;
  }

  let Some(worker_guard) = try_acquire_pre_hide_worker() else {
    return;
  };

  let window_id = WindowId(handle.0);
  let inserted = pre_hidden_registry()
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
    .mark_pending(window_id);
  if !inserted {
    return;
  }

  let raw_hwnd = handle.0;
  let spawn_res = std::thread::Builder::new()
    .name("glazefork-pre-hide-worker".to_string())
    .spawn(move || {
      let _worker_guard = worker_guard;
      apply_pre_hide(HWND(raw_hwnd));
    });

  if spawn_res.is_err() {
    pre_hidden_registry()
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clear_pending(window_id);
  }
}

thread_local! {
  /// Sender for window events. For use with hook procedure.
  static EVENT_TX: OnceLock<mpsc::UnboundedSender<WindowEvent>> = const { OnceLock::new() };
}

/// Platform-specific implementation of [`WindowEventNotification`].
#[derive(Clone, Debug)]
pub struct WindowEventNotificationInner;

#[derive(Debug)]
struct PreHideThread {
  os_thread_id: u32,
  join_handle: Option<JoinHandle<()>>,
}

impl PreHideThread {
  fn start() -> crate::Result<Self> {
    let (ready_tx, ready_rx) =
      std_mpsc::sync_channel::<crate::Result<u32>>(1);

    let join_handle = std::thread::Builder::new()
      .name("glazefork-pre-hide".to_string())
      .spawn(move || {
        unsafe {
          let _ =
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);

          // Ensure this thread has a message queue before signaling ready
          // so `PostThreadMessageW(WM_QUIT)` cannot race startup.
          let mut msg = MSG::default();
          let _ = PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE);

          let hook_handle = SetWinEventHook(
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_CREATE,
            None,
            Some(Self::pre_hide_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
          );

          if hook_handle.is_invalid() {
            let _ = ready_tx.send(Err(crate::Error::Platform(
              "Failed to set pre-hide window event hook.".to_string(),
            )));
            return;
          }

          let _ = ready_tx.send(Ok(GetCurrentThreadId()));

          while GetMessageW(&raw mut msg, None, 0, 0).as_bool() {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
          }

          let _ = UnhookWinEvent(hook_handle);
        }
      })
      .map_err(|err| {
        crate::Error::Platform(format!(
          "Failed to spawn pre-hide hook thread: {err}"
        ))
      })?;

    let os_thread_id = ready_rx.recv().map_err(|_| {
      crate::Error::Platform(
        "Pre-hide hook thread exited before initialization.".to_string(),
      )
    })??;

    Ok(Self {
      os_thread_id,
      join_handle: Some(join_handle),
    })
  }

  fn stop(&mut self) {
    if let Some(join_handle) = self.join_handle.take() {
      unsafe {
        let _ = PostThreadMessageW(
          self.os_thread_id,
          WM_QUIT,
          WPARAM(0),
          LPARAM(0),
        );
      }
      let _ = join_handle.join();
    }
  }

  extern "system" fn pre_hide_event_proc(
    _hook: HWINEVENTHOOK,
    event_type: u32,
    handle: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
  ) {
    if event_type == EVENT_OBJECT_CREATE
      && id_object == OBJID_WINDOW.0
      && id_child == 0
      && handle != HWND(0)
    {
      unsafe {
        pre_hide_window(handle);
      }
    }
  }
}

/// Platform-specific implementation of [`WindowListener`].
#[derive(Debug)]
pub(crate) struct WindowListener {
  hook_handles: Vec<HWINEVENTHOOK>,
  pre_hide_thread: Option<PreHideThread>,
  shell_hook_callback_id: Option<usize>,
  pre_hide_timer_callback_id: Option<usize>,
  dispatcher: Dispatcher,
}

impl WindowListener {
  /// Implements [`WindowListener::new`].
  pub(crate) fn new(
    event_tx: mpsc::UnboundedSender<WindowEvent>,
    dispatcher: &Dispatcher,
  ) -> crate::Result<Self> {
    let shell_event_tx = event_tx.clone();
    let hook_handles = dispatcher.dispatch_sync(move || {
      EVENT_TX.with(|lock| lock.set(event_tx)).map_err(|_| {
        crate::Error::Platform(
          "Window event sender already set.".to_string(),
        )
      })?;

      Self::hook_win_events()
    })??;

    // Run `EVENT_OBJECT_CREATE` pre-hiding on a dedicated high-priority
    // hook thread so it never waits behind WM event traffic or stalls the
    // main dispatcher during synchronous style updates.
    let pre_hide_thread = PreHideThread::start()
      .inspect_err(|err| {
        tracing::warn!("Failed to start pre-hide hook thread: {err}");
      })
      .ok();

    let shell_hook_callback_id =
      Self::hook_shell_events(shell_event_tx, dispatcher)
        .inspect_err(|err| {
          tracing::warn!(
            "Failed to register shell hook for window urgency: {err}"
          );
        })
        .ok();

    let pre_hide_timer_callback_id = Self::hook_pre_hide_timer(dispatcher)
      .inspect_err(|err| {
        tracing::warn!(
          "Failed to register pre-hide failsafe timer: {err}"
        );
      })
      .ok();

    Ok(Self {
      hook_handles,
      pre_hide_thread,
      shell_hook_callback_id,
      pre_hide_timer_callback_id,
      dispatcher: dispatcher.clone(),
    })
  }

  /// Implements [`WindowListener::terminate`].
  pub(crate) fn terminate(&mut self) {
    if let Some(mut pre_hide_thread) = self.pre_hide_thread.take() {
      pre_hide_thread.stop();
    }

    let handles = std::mem::take(&mut self.hook_handles);
    let _ = self.dispatcher.dispatch_sync(move || {
      for handle in handles {
        let _ = unsafe { UnhookWinEvent(handle) };
      }
    });

    if let Some(id) = self.shell_hook_callback_id.take() {
      let _ = self.dispatcher.deregister_wndproc_callback(id);
    }

    if let Some(id) = self.pre_hide_timer_callback_id.take() {
      let message_window = HWND(self.dispatcher.message_window_handle());
      let _ = self.dispatcher.dispatch_sync(move || unsafe {
        let _ = KillTimer(message_window, PRE_HIDE_TIMER_ID);
      });
      let _ = self.dispatcher.deregister_wndproc_callback(id);
    }

    restore_all_pre_hidden();
  }

  /// Registers a periodic timer on the event loop's hidden message window
  /// to restore any pre-hidden windows that exceeded the failsafe timeout.
  fn hook_pre_hide_timer(dispatcher: &Dispatcher) -> crate::Result<usize> {
    let message_window = HWND(dispatcher.message_window_handle());
    dispatcher.dispatch_sync(move || unsafe {
      SetTimer(
        message_window,
        PRE_HIDE_TIMER_ID,
        PRE_HIDE_TIMER_INTERVAL_MS,
        None,
      );
    })?;

    dispatcher.register_wndproc_callback(Box::new(
      move |_hwnd, message, wparam, _lparam| {
        if message == WM_TIMER && wparam == PRE_HIDE_TIMER_ID {
          restore_expired_pre_hidden();
          return Some(0);
        }
        None
      },
    ))
  }

  /// Subscribes to shell hook notifications (`HSHELL_FLASH`) on the event
  /// loop's message window to detect flashing apps requesting attention.
  fn hook_shell_events(
    event_tx: mpsc::UnboundedSender<WindowEvent>,
    dispatcher: &Dispatcher,
  ) -> crate::Result<usize> {
    let message_window = HWND(dispatcher.message_window_handle());

    let shell_hook_message = dispatcher
      .dispatch_sync(move || unsafe {
        let message = RegisterWindowMessageW(w!("SHELLHOOK"));
        let _ = ChangeWindowMessageFilterEx(
          message_window,
          message,
          MSGFLT_ALLOW,
          None,
        );
        RegisterShellHookWindow(message_window)
          .as_bool()
          .then_some(message)
      })?
      .ok_or_else(|| {
        crate::Error::Platform(
          "Failed to register shell hook window.".to_string(),
        )
      })?;

    dispatcher.register_wndproc_callback(Box::new(
      move |_hwnd, message, wparam, lparam| {
        if message != shell_hook_message {
          return None;
        }

        #[allow(clippy::cast_possible_truncation)]
        if wparam as u32 == HSHELL_FLASH {
          let event = WindowEvent::AttentionRequested {
            window: NativeWindow::new(lparam).into(),
            notification: crate::WindowEventNotification(None),
          };

          if let Err(err) = event_tx.send(event) {
            tracing::warn!("Failed to send window event: {err}");
          }
        }

        Some(0)
      },
    ))
  }

  /// Creates several window event hooks via `SetWinEventHook`.
  ///
  /// Separate hooks are created per event range, which is more performant
  /// than a single hook covering all events.
  fn hook_win_events() -> crate::Result<Vec<HWINEVENTHOOK>> {
    let event_ranges = [
      (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
      (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
      (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
      (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
      (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE),
      (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];

    event_ranges
      .iter()
      .try_fold(Vec::new(), |mut handles, (min, max)| {
        // Create a window hook for the event range.
        let hook_handle = unsafe {
          SetWinEventHook(
            *min,
            *max,
            None,
            Some(Self::window_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
          )
        };

        if hook_handle.is_invalid() {
          return Err(crate::Error::Platform(
            "Failed to set window event hook.".to_string(),
          ));
        }

        handles.push(hook_handle);
        Ok(handles)
      })
  }

  /// Callback passed to `SetWinEventHook`.
  ///
  /// This function is called on selected window events, and forwards them
  /// through an MPSC channel.
  extern "system" fn window_event_proc(
    _hook: HWINEVENTHOOK,
    event_type: u32,
    handle: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
  ) {
    // Check whether the event is associated with a window object rather
    // than a UI control.
    let is_window_event =
      id_object == OBJID_WINDOW.0 && id_child == 0 && handle != HWND(0);

    if !is_window_event {
      return;
    }

    restore_expired_pre_hidden();

    let Some(event_tx) = EVENT_TX.with(|lock| lock.get().cloned()) else {
      return;
    };

    let notification = crate::WindowEventNotification(None);

    let event = match event_type {
      EVENT_OBJECT_DESTROY => {
        let window_id = WindowId(handle.0);
        let _ = take_pre_hidden(window_id);
        WindowEvent::Destroyed {
          window_id,
          notification,
        }
      }
      EVENT_SYSTEM_FOREGROUND => WindowEvent::Focused {
        window: NativeWindow::new(handle.0).into(),
        notification,
      },
      EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED => WindowEvent::Hidden {
        window: NativeWindow::new(handle.0).into(),
        notification,
      },
      EVENT_OBJECT_LOCATIONCHANGE => WindowEvent::MovedOrResized {
        window: NativeWindow::new(handle.0).into(),
        is_interactive_start: false,
        is_interactive_end: false,
        notification,
      },
      EVENT_SYSTEM_MINIMIZESTART => WindowEvent::Minimized {
        window: NativeWindow::new(handle.0).into(),
        notification,
      },
      EVENT_SYSTEM_MINIMIZEEND => WindowEvent::MinimizeEnded {
        window: NativeWindow::new(handle.0).into(),
        notification,
      },
      EVENT_SYSTEM_MOVESIZESTART => WindowEvent::MovedOrResized {
        window: NativeWindow::new(handle.0).into(),
        is_interactive_start: true,
        is_interactive_end: false,
        notification,
      },
      EVENT_SYSTEM_MOVESIZEEND => WindowEvent::MovedOrResized {
        window: NativeWindow::new(handle.0).into(),
        is_interactive_start: false,
        is_interactive_end: true,
        notification,
      },
      EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED => WindowEvent::Shown {
        window: NativeWindow::new(handle.0).into(),
        notification,
      },
      EVENT_OBJECT_NAMECHANGE => WindowEvent::TitleChanged {
        window: NativeWindow::new(handle.0).into(),
        notification,
      },
      _ => return,
    };

    if let Err(err) = event_tx.send(event) {
      tracing::warn!("Failed to send window event: {}.", err);
    }
  }
}

impl Drop for WindowListener {
  fn drop(&mut self) {
    self.terminate();
  }
}

#[cfg(test)]
mod tests {
  use std::time::{Duration, Instant};

  use super::PreHiddenRegistry;
  use crate::WindowId;

  #[test]
  fn take_removes_entry() {
    let mut reg = PreHiddenRegistry::default();
    let win = WindowId(123);
    assert!(reg.mark_pending(win));
    assert!(!reg.mark_pending(win));
    assert!(reg.mark_applied(win, Instant::now()));

    assert!(reg.take(win));
    assert!(!reg.take(win));
  }

  #[test]
  fn take_cancels_pending_without_reporting_applied() {
    let mut reg = PreHiddenRegistry::default();
    let win = WindowId(456);
    assert!(reg.mark_pending(win));
    assert!(reg.is_pending(win));
    assert!(!reg.take(win));
    assert!(!reg.is_pending(win));
    assert!(!reg.mark_applied(win, Instant::now()));
  }

  #[test]
  fn drain_expired_only_returns_old_applied_entries() {
    let mut reg = PreHiddenRegistry::default();
    let base = Instant::now();
    let pending = WindowId(0);
    let old = WindowId(1);
    let fresh = WindowId(2);
    assert!(reg.mark_pending(pending));
    assert!(reg.mark_pending(old));
    assert!(reg.mark_applied(old, base));
    assert!(reg.mark_pending(fresh));
    assert!(reg.mark_applied(fresh, base + Duration::from_millis(500)));

    let expired = reg.drain_expired(
      base + Duration::from_millis(700),
      Duration::from_millis(600),
    );
    assert_eq!(expired, vec![old]);
    assert!(reg.is_pending(pending));
    assert!(reg.take(fresh));
    assert!(!reg.take(old));
  }

  #[test]
  fn pre_hide_style_requires_thickframe_and_excludes_helper_flags() {
    use windows::Win32::UI::WindowsAndMessaging::{
      WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
      WS_EX_TOOLWINDOW, WS_THICKFRAME,
    };

    // Real resizable app windows (`Notepad`, `CabinetWClass`: 0x04cf0000).
    assert!(super::is_pre_hide_style(
      WS_CAPTION.0 | WS_THICKFRAME.0,
      0x100
    ));
    assert!(super::is_pre_hide_style(WS_THICKFRAME.0, 0));

    // Internal WinUI/COM helper windows (0x04c00000: caption, no
    // thickframe).
    assert!(!super::is_pre_hide_style(WS_CAPTION.0, 0x100));
    assert!(!super::is_pre_hide_style(WS_CHILD.0 | WS_THICKFRAME.0, 0));
    assert!(!super::is_pre_hide_style(
      WS_THICKFRAME.0,
      WS_EX_TOOLWINDOW.0
    ));
    assert!(!super::is_pre_hide_style(
      WS_THICKFRAME.0,
      WS_EX_NOACTIVATE.0
    ));
    assert!(!super::is_pre_hide_style(WS_THICKFRAME.0, WS_EX_LAYERED.0));
  }

  #[test]
  fn excludes_gecko_transition_window_from_pre_hide() {
    assert!(super::is_excluded_pre_hide_class(
      "MozillaTransitionWindowClass"
    ));
    assert!(!super::is_excluded_pre_hide_class("MozillaWindowClass"));
    assert!(!super::is_excluded_pre_hide_class("Chrome_WidgetWin_1"));
  }
}
