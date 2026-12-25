use std::{
  cell::{Cell, RefCell},
  collections::VecDeque,
  sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc, Arc, Condvar, Mutex, OnceLock, PoisonError,
  },
  thread::{self, JoinHandle},
};

use windows::{
  core::{w, PCWSTR},
  Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
      GetMonitorInfoW, MonitorFromPoint, MONITORINFO,
      MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    },
    System::{
      LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId,
    },
    UI::{
      Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
      Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD,
        KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY,
        VK_ESCAPE, VK_LMENU, VK_LWIN, VK_RMENU, VK_RWIN,
      },
      WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
        GetAncestor, GetMessageW, GetWindowRect, LoadCursorW,
        PeekMessageW, PostThreadMessageW, RegisterClassW, SetCursor,
        SetWindowPos, SetWindowsHookExW, UnhookWindowsHookEx,
        WindowFromPoint, EVENT_SYSTEM_DESKTOPSWITCH, GA_ROOT, HCURSOR,
        HWND_TOPMOST, IDC_SIZEALL, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
        SET_WINDOW_POS_FLAGS, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOREDRAW, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW, WH_MOUSE_LL, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN,
        WM_SETCURSOR, WM_XBUTTONDOWN, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP,
      },
    },
  },
};

use super::FOREGROUND_INPUT_IDENTIFIER;
use crate::{
  grab_listener::{GrabShared, MoveOutcome, ReleaseOutcome},
  platform_impl, GrabEnd, GrabEvent, GrabModifier, Point, Rect, WindowId,
};

/// Marker stamped into `dwExtraInfo` of the synthetic key tap that masks
/// modifier release (so the keyboard hook ignores it).
pub(crate) const SENT_KEY_MARKER: usize = 0x4757_4D4B;

const WM_MASK_MODIFIERS: u32 = WM_APP + 1;
const WM_CANCEL_GESTURE: u32 = WM_APP + 3;
const WM_SYNC_CURSOR: u32 = WM_APP + 4;
const MASK_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
const CURSOR_CLASS_NAME: PCWSTR = w!("GlazeFork_GrabCursor");
const CURSOR_WIN_SIZE: i32 = 256;

static GESTURE_THREAD: AtomicU32 = AtomicU32::new(0);
static ESCAPE_TAKEN: AtomicBool = AtomicBool::new(false);

/// Set when a grab began with a modifier held, so that the modifier's
/// release gets masked too (see [`mask_on_release`]).
static MASK_ON_RELEASE: AtomicBool = AtomicBool::new(false);
static CURSOR_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

thread_local! {
  static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
  static CURSOR_SHAPE: Cell<HCURSOR> = const { Cell::new(HCURSOR(0)) };
  static CURSOR_SHOWN: Cell<bool> = const { Cell::new(false) };
}

struct GrabCursor {
  hwnd: HWND,
}

impl GrabCursor {
  fn new() -> Option<Self> {
    CURSOR_CLASS_REGISTERED.get_or_init(|| {
      let hinstance =
        unsafe { GetModuleHandleW(None) }.unwrap_or_default();
      let wc = WNDCLASSW {
        lpfnWndProc: Some(cursor_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: CURSOR_CLASS_NAME,
        ..Default::default()
      };
      unsafe {
        let _ = RegisterClassW(&raw const wc);
      }
    });

    let hwnd = unsafe {
      CreateWindowExW(
        WS_EX_TOPMOST
          | WS_EX_TOOLWINDOW
          | WS_EX_NOACTIVATE
          | WS_EX_NOREDIRECTIONBITMAP,
        CURSOR_CLASS_NAME,
        w!(""),
        WS_POPUP,
        0,
        0,
        CURSOR_WIN_SIZE,
        CURSOR_WIN_SIZE,
        None,
        None,
        None,
        None,
      )
    };
    (hwnd.0 != 0).then_some(Self { hwnd })
  }

  fn show(&self, point: &Point) {
    let Ok(cursor) = (unsafe { LoadCursorW(None, IDC_SIZEALL) }) else {
      return;
    };
    CURSOR_SHAPE.set(cursor);
    CURSOR_SHOWN.set(true);
    place_cursor_win(self.hwnd, point, HWND_TOPMOST, SWP_SHOWWINDOW);
  }

  fn follow(&self, point: &Point) {
    if CURSOR_SHOWN.get() {
      place_cursor_win(self.hwnd, point, HWND(0), SWP_NOZORDER);
    }
  }

  fn hide(&self) {
    hide_cursor_win(self.hwnd);
  }
}

fn place_cursor_win(
  hwnd: HWND,
  point: &Point,
  insert_after: HWND,
  flags: SET_WINDOW_POS_FLAGS,
) {
  unsafe {
    let _ = SetWindowPos(
      hwnd,
      insert_after,
      point.x - CURSOR_WIN_SIZE / 2,
      point.y - CURSOR_WIN_SIZE / 2,
      CURSOR_WIN_SIZE,
      CURSOR_WIN_SIZE,
      flags | SWP_NOACTIVATE | SWP_NOSENDCHANGING | SWP_NOREDRAW,
    );
  }
}

fn hide_cursor_win(hwnd: HWND) {
  if !CURSOR_SHOWN.replace(false) {
    return;
  }
  unsafe {
    let _ = SetWindowPos(
      hwnd,
      HWND(0),
      0,
      0,
      0,
      0,
      SWP_HIDEWINDOW
        | SWP_NOMOVE
        | SWP_NOSIZE
        | SWP_NOZORDER
        | SWP_NOACTIVATE
        | SWP_NOSENDCHANGING,
    );
  }
}

unsafe extern "system" fn cursor_wnd_proc(
  hwnd: HWND,
  msg: u32,
  wparam: WPARAM,
  lparam: LPARAM,
) -> LRESULT {
  match msg {
    WM_SETCURSOR if CURSOR_SHAPE.get().0 != 0 => {
      unsafe { SetCursor(CURSOR_SHAPE.get()) };
      LRESULT(1)
    }
    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
      hide_cursor_win(hwnd);
      LRESULT(0)
    }
    _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
  }
}

struct HookState {
  shared: Arc<GrabShared>,
  mover: Arc<Mover>,
  desktop_switch: HWINEVENTHOOK,
  cursor: Option<GrabCursor>,
}

impl Drop for HookState {
  fn drop(&mut self) {
    if !self.desktop_switch.is_invalid() {
      let _ = unsafe { UnhookWinEvent(self.desktop_switch) };
    }
  }
}

/// Single dedicated `WH_MOUSE_LL` hook thread for move-only window grabs.
/// Right-clicks, middle-clicks, and scroll wheel events pass straight
/// through to `CallNextHookEx` untouched.
pub(crate) struct GrabHook {
  thread_id: u32,
  hook_thread: Option<JoinHandle<()>>,
  mover: Arc<Mover>,
  mover_thread: Option<JoinHandle<()>>,
}

impl GrabHook {
  pub(crate) fn new(shared: Arc<GrabShared>) -> crate::Result<Self> {
    let mover = Arc::new(Mover::default());

    let mover_thread = {
      let mover = mover.clone();
      let shared = shared.clone();
      thread::Builder::new()
        .name("grab-mover".to_string())
        .spawn(move || mover.run(&shared))?
    };

    let (started_tx, started_rx) = mpsc::channel();
    let hook_thread = {
      let mover = mover.clone();
      thread::Builder::new()
        .name("grab-hook".to_string())
        .spawn(move || {
          let desktop_switch = unsafe {
            SetWinEventHook(
              EVENT_SYSTEM_DESKTOPSWITCH,
              EVENT_SYSTEM_DESKTOPSWITCH,
              None,
              Some(on_desktop_switch),
              0,
              0,
              windows::Win32::UI::WindowsAndMessaging::WINEVENT_OUTOFCONTEXT,
            )
          };
          let cursor = GrabCursor::new();
          HOOK.with(|hook| {
            *hook.borrow_mut() = Some(HookState {
              shared,
              mover,
              desktop_switch,
              cursor,
            });
          });

          let mut msg = MSG::default();
          unsafe {
            let _ = PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE);
          }

          let hooked = unsafe {
            SetWindowsHookExW(
              WH_MOUSE_LL,
              Some(hook_proc),
              HINSTANCE::default(),
              0,
            )
          };
          let handle = match hooked {
            Ok(h) => h,
            Err(err) => {
              let _ = started_tx.send(Err(err.into()));
              return;
            }
          };

          let _ = started_tx.send(Ok(unsafe { GetCurrentThreadId() }));

          while unsafe { GetMessageW(&raw mut msg, None, 0, 0) }.0 > 0 {
            on_message(&msg);
          }

          if let Err(err) = unsafe { UnhookWindowsHookEx(handle) } {
            tracing::warn!("Failed to unhook grab mouse hook: {err}");
          }
          HOOK.with(|hook| {
            *hook.borrow_mut() = None;
          });
        })?
    };

    match started_rx.recv() {
      Ok(Ok(thread_id)) => Ok(Self {
        thread_id,
        hook_thread: Some(hook_thread),
        mover,
        mover_thread: Some(mover_thread),
      }),
      Ok(Err(err)) => {
        mover.quit();
        let _ = hook_thread.join();
        let _ = mover_thread.join();
        Err(err)
      }
      Err(_) => {
        mover.quit();
        let _ = hook_thread.join();
        let _ = mover_thread.join();
        Err(crate::Error::Platform(
          "Grab hook thread exited before hooking mouse.".to_string(),
        ))
      }
    }
  }

  pub(crate) fn end_gesture(&self) {
    self.mover.lock().target = None;
    GESTURE_THREAD.store(0, Ordering::Relaxed);
    unsafe {
      let _ = PostThreadMessageW(
        self.thread_id,
        WM_SYNC_CURSOR,
        WPARAM(0),
        LPARAM(0),
      );
    }
  }

  pub(crate) fn terminate(&mut self) {
    if let Some(thread) = self.hook_thread.take() {
      unsafe {
        let _ = PostThreadMessageW(
          self.thread_id,
          WM_QUIT,
          WPARAM(0),
          LPARAM(0),
        );
      }
      let _ = thread.join();
    }
    self.mover.quit();
    if let Some(thread) = self.mover_thread.take() {
      let _ = thread.join();
    }
    GESTURE_THREAD.store(0, Ordering::Relaxed);
  }
}

impl Drop for GrabHook {
  fn drop(&mut self) {
    self.terminate();
  }
}

/// Arms modifier-release masking for the next `Win` or `Alt` key-up so
/// an intercepted shortcut doesn't open the Start menu or menu bar.
pub(crate) fn arm_mask_on_release() {
  MASK_ON_RELEASE.store(true, Ordering::Relaxed);
}

/// Clears any armed modifier-release mask without injecting `MASK_KEY`
/// (used when a key remapper such as `PowerToys` already released and
/// masked the modifier).
pub(crate) fn clear_mask_on_release() {
  MASK_ON_RELEASE.store(false, Ordering::Relaxed);
}

/// Called by the keyboard hook for every key event. Right before the
/// release of a modifier that was held during a grab or intercepted
/// shortcut reaches the OS, taps an unassigned key so that the release
/// doesn't open the Start menu (or the menu bar for Alt).
pub(crate) fn mask_on_release(vk: u16, is_keypress: bool) {
  if is_keypress
    || ![VK_LWIN, VK_RWIN, VK_LMENU, VK_RMENU]
      .iter()
      .any(|key| key.0 == vk)
  {
    return;
  }

  if MASK_ON_RELEASE.swap(false, Ordering::Relaxed) {
    mask_modifier_release();
  }
}

/// Returns whether the keyboard hook should swallow `vk` (Escape cancels
/// an active grab gesture).
pub(crate) fn takes_key(vk: u16, is_keypress: bool) -> bool {
  if vk != VK_ESCAPE.0 {
    return false;
  }

  if !is_keypress {
    return ESCAPE_TAKEN.swap(false, Ordering::Relaxed);
  }

  if ESCAPE_TAKEN.load(Ordering::Relaxed) {
    return true;
  }

  let thread = GESTURE_THREAD.load(Ordering::Relaxed);
  if thread == 0 {
    return false;
  }

  let is_posted = unsafe {
    PostThreadMessageW(thread, WM_CANCEL_GESTURE, WPARAM(0), LPARAM(0))
  }
  .is_ok();
  ESCAPE_TAKEN.store(is_posted, Ordering::Relaxed);
  is_posted
}

extern "system" fn hook_proc(
  code: i32,
  wparam: WPARAM,
  lparam: LPARAM,
) -> LRESULT {
  let pass_on = || unsafe { CallNextHookEx(None, code, wparam, lparam) };

  #[allow(clippy::cast_possible_truncation)]
  let message = wparam.0 as u32;

  // Move-only: only inspect left-button and mouse-move messages.
  // Right-click, middle-click, and wheel events always pass through.
  if code != 0
    || !matches!(message, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP)
  {
    return pass_on();
  }

  let should_swallow = HOOK.with(|hook| {
    hook
      .borrow()
      .as_ref()
      .is_some_and(|hook| hook.handle(message, lparam))
  });

  if should_swallow {
    LRESULT(1)
  } else {
    pass_on()
  }
}

unsafe extern "system" fn on_desktop_switch(
  _hook: HWINEVENTHOOK,
  _event: u32,
  _hwnd: HWND,
  _object: i32,
  _child: i32,
  _thread: u32,
  _time: u32,
) {
  ESCAPE_TAKEN.store(false, Ordering::Relaxed);
  HOOK.with(|hook| {
    if let Some(hook) = hook.borrow().as_ref() {
      hook.lose();
    }
  });
}

fn on_message(msg: &MSG) {
  if msg.hwnd.0 != 0 {
    unsafe { DispatchMessageW(msg) };
    return;
  }

  HOOK.with(|hook| {
    let hook = hook.borrow();
    let Some(hook) = hook.as_ref() else {
      return;
    };

    match msg.message {
      WM_MASK_MODIFIERS => mask_modifier_release(),
      WM_CANCEL_GESTURE => {
        if let Some((window, restore)) = hook.shared.tracker().cancel() {
          GESTURE_THREAD.store(0, Ordering::Relaxed);
          hook.hide_cursor();
          hook.mover.finish(Finish {
            window,
            restore: Some(restore),
            end: GrabEnd::Cancelled,
          });
        }
      }
      WM_SYNC_CURSOR if !hook.shared.tracker().is_live() => {
        hook.hide_cursor();
      }
      _ => {}
    }
  });
}

impl HookState {
  fn handle(&self, message: u32, lparam: LPARAM) -> bool {
    let is_held = self.shared.is_held.load(Ordering::Relaxed);
    if message == WM_MOUSEMOVE && !is_held {
      return false;
    }

    let input = unsafe { *(lparam.0 as *const MSLLHOOKSTRUCT) };
    if input.dwExtraInfo == FOREGROUND_INPUT_IDENTIFIER as usize {
      return false;
    }

    let point = Point {
      x: input.pt.x,
      y: input.pt.y,
    };

    match message {
      WM_LBUTTONDOWN => self.pressed(&point),
      WM_LBUTTONUP if is_held => self.released(),
      WM_MOUSEMOVE => self.moved(&point),
      _ => false,
    }
  }

  fn pressed(&self, point: &Point) -> bool {
    if self.shared.tracker().holds_left() {
      self.lose();
    }

    let Some(window) =
      self
        .shared
        .press(point, || window_at(point), is_modifier_down)
    else {
      return false;
    };

    GESTURE_THREAD
      .store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);

    if let Some(cursor) = &self.cursor {
      cursor.show(point);
    }

    self.mover.started(window);

    // Prevent releasing `lwin` (or `alt`) from opening the Start Menu or
    // menu bar once the mouse press is swallowed.
    mask_modifiers_later();
    MASK_ON_RELEASE.store(true, Ordering::Relaxed);
    true
  }

  fn released(&self) -> bool {
    match self.shared.tracker().released() {
      ReleaseOutcome::Pass => false,
      ReleaseOutcome::Swallow {
        window,
        restore,
        was_live,
      } => {
        self.shared.is_held.store(false, Ordering::Relaxed);
        self.hide_cursor();
        GESTURE_THREAD.store(0, Ordering::Relaxed);
        if was_live {
          self.mover.finish(Finish {
            window,
            restore,
            end: GrabEnd::Released,
          });
        } else {
          let _ = self.shared.event_tx.send(GrabEvent::Ended {
            window: platform_impl::NativeWindow::new(window.0).into(),
            end: GrabEnd::Released,
          });
        }
        true
      }
    }
  }

  fn moved(&self, point: &Point) -> bool {
    let cursor = onto_desktop(point);
    if let Some(grab_cursor) = &self.cursor {
      grab_cursor.follow(&cursor);
    }
    if let MoveOutcome::MoveWindow { window, position } =
      self.shared.tracker().moved(&cursor)
    {
      self.mover.move_to(window, position);
    }
    false
  }

  fn hide_cursor(&self) {
    if let Some(cursor) = &self.cursor {
      cursor.hide();
    }
  }

  fn lose(&self) {
    if let Some((window, was_live)) = self.shared.tracker().drop_held() {
      self.shared.is_held.store(false, Ordering::Relaxed);
      self.hide_cursor();
      GESTURE_THREAD.store(0, Ordering::Relaxed);
      if was_live {
        self.mover.finish(Finish {
          window,
          restore: None,
          end: GrabEnd::Lost,
        });
      } else {
        let _ = self.shared.event_tx.send(GrabEvent::Ended {
          window: platform_impl::NativeWindow::new(window.0).into(),
          end: GrabEnd::Lost,
        });
      }
    }
  }
}

#[derive(Default)]
struct Mover {
  state: Mutex<MoverState>,
  signal: Condvar,
}

#[derive(Default)]
struct MoverState {
  target: Option<(WindowId, Point)>,
  events: VecDeque<MoverEvent>,
  quit: bool,
}

enum MoverEvent {
  Started(WindowId),
  Finish(Finish),
}

struct Finish {
  window: WindowId,
  restore: Option<Point>,
  end: GrabEnd,
}

impl Mover {
  fn lock(&self) -> std::sync::MutexGuard<'_, MoverState> {
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn move_to(&self, window: WindowId, position: Point) {
    self.lock().target = Some((window, position));
    self.signal.notify_one();
  }

  fn started(&self, window: WindowId) {
    self.lock().events.push_back(MoverEvent::Started(window));
    self.signal.notify_one();
  }

  fn finish(&self, finish: Finish) {
    self.lock().events.push_back(MoverEvent::Finish(finish));
    self.signal.notify_one();
  }

  fn quit(&self) {
    self.lock().quit = true;
    self.signal.notify_one();
  }

  fn run(&self, shared: &GrabShared) {
    loop {
      let (target, event) = {
        let mut state = self.lock();
        while state.target.is_none()
          && state.events.is_empty()
          && !state.quit
        {
          state = self
            .signal
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner);
        }

        if state.quit {
          return;
        }

        let event = state.events.pop_front();
        let has_restore_queued = matches!(
          event,
          Some(MoverEvent::Finish(Finish {
            restore: Some(_),
            ..
          }))
        ) || state.events.iter().any(|ev| {
          matches!(
            ev,
            MoverEvent::Finish(Finish {
              restore: Some(_),
              ..
            })
          )
        });
        let target = state.target.take().filter(|_| !has_restore_queued);
        (target, event)
      };

      if let Some((window, position)) = target {
        move_window(window, &position);
      }

      match event {
        Some(MoverEvent::Started(window)) => {
          let _ = shared.event_tx.send(GrabEvent::Started {
            window: platform_impl::NativeWindow::new(window.0).into(),
          });
        }
        Some(MoverEvent::Finish(finish)) => {
          if let Some(position) = &finish.restore {
            move_window(finish.window, position);
          }

          let _ = shared.event_tx.send(GrabEvent::Ended {
            window: platform_impl::NativeWindow::new(finish.window.0)
              .into(),
            end: finish.end,
          });
        }
        None => {}
      }
    }
  }
}

fn move_window(window: WindowId, position: &Point) {
  unsafe {
    let _ = SetWindowPos(
      HWND(window.0),
      HWND(0),
      position.x,
      position.y,
      0,
      0,
      SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
  }
}

fn window_at(point: &Point) -> Option<(WindowId, Rect)> {
  let pt = POINT {
    x: point.x,
    y: point.y,
  };
  let hwnd = unsafe { WindowFromPoint(pt) };
  if hwnd.0 == 0 {
    return None;
  }
  let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
  if root.0 == 0 {
    return None;
  }
  let mut rect = RECT::default();
  unsafe { GetWindowRect(root, &raw mut rect) }.ok()?;
  Some((
    WindowId(root.0),
    Rect::from_ltrb(rect.left, rect.top, rect.right, rect.bottom),
  ))
}

fn is_async_key_down(vk: VIRTUAL_KEY) -> bool {
  unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
}

fn is_modifier_down(modifier: GrabModifier) -> bool {
  match modifier {
    GrabModifier::Lwin => is_async_key_down(VK_LWIN),
    GrabModifier::Win => {
      is_async_key_down(VK_LWIN) || is_async_key_down(VK_RWIN)
    }
    GrabModifier::Alt => {
      is_async_key_down(VK_LMENU) || is_async_key_down(VK_RMENU)
    }
  }
}

fn mask_modifiers_later() {
  if [VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN]
    .into_iter()
    .any(is_async_key_down)
  {
    unsafe {
      let _ = PostThreadMessageW(
        GetCurrentThreadId(),
        WM_MASK_MODIFIERS,
        WPARAM(0),
        LPARAM(0),
      );
    }
  }
}

fn mask_modifier_release() {
  let input = |flags| INPUT {
    r#type: INPUT_KEYBOARD,
    Anonymous: INPUT_0 {
      ki: KEYBDINPUT {
        wVk: MASK_KEY,
        wScan: 0,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: SENT_KEY_MARKER,
      },
    },
  };
  let inputs = [input(KEYBD_EVENT_FLAGS(0)), input(KEYEVENTF_KEYUP)];
  #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
  let sent =
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
  if sent as usize != inputs.len() {
    tracing::warn!("Failed to mask held modifier release.");
  }
}

fn onto_desktop(point: &Point) -> Point {
  let pt = POINT {
    x: point.x,
    y: point.y,
  };
  if !unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONULL) }.is_invalid() {
    return point.clone();
  }

  let mut info = MONITORINFO {
    #[allow(clippy::cast_possible_truncation)]
    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
    ..Default::default()
  };
  let found = unsafe {
    let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    GetMonitorInfoW(monitor, &raw mut info).as_bool()
  };
  if !found {
    return point.clone();
  }

  let bounds = info.rcMonitor;
  Point {
    x: point.x.clamp(bounds.left, bounds.right - 1),
    y: point.y.clamp(bounds.top, bounds.bottom - 1),
  }
}
