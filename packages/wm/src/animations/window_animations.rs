// LINT: Animations are only started on Windows.
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::{
  collections::HashMap,
  sync::{Arc, Mutex, MutexGuard, PoisonError},
  time::{Duration, Instant},
};
#[cfg(target_os = "windows")]
use std::{
  collections::VecDeque,
  sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, SyncSender},
    Condvar,
  },
  thread::{self, JoinHandle},
};

#[cfg(not(target_os = "windows"))]
use tokio::{task::JoinHandle, time::MissedTickBehavior};
use wm_common::AnimationEasing;
#[cfg(target_os = "windows")]
use wm_platform::{
  dwm_flush, set_current_thread_high_priority, Color, DwmProxyHandle,
  DwmProxyPool, NativeWindow, NativeWindowWindowsExt, OpacityValue,
};
use wm_platform::{Rect, WindowId};

#[cfg(target_os = "windows")]
use super::{interpolate_rect, move_animation::set_frame};

/// Interval between animation frames on non-Windows platforms.
#[cfg(not(target_os = "windows"))]
const FRAME_INTERVAL: Duration = Duration::from_millis(8);

/// Fallback sleep if `DwmFlush()` fails on Windows.
#[cfg(target_os = "windows")]
const DWM_FLUSH_FALLBACK: Duration = Duration::from_millis(4);

/// Kind of window animation. A window runs at most one animation of each
/// kind at a time.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AnimationKind {
  /// Window sliding to a new position.
  Move,

  /// Window gaining focus.
  Focus,
}

/// Callback that draws a frame of an animation.
///
/// Receives the eased progress, which is `0.0` at the start and `1.0` at
/// the end (and can briefly exceed `1.0` for overshooting easings).
/// Returning an error stops the animation without finishing it.
pub type FrameFn = Box<dyn FnMut(f32) -> anyhow::Result<()> + Send>;

/// Callback that puts the window in the animation's final state.
pub type FinishFn = Box<dyn FnMut() + Send>;

/// Describes how an animation draws its frames and how it ends.
pub struct AnimationSteps {
  /// Draws a frame.
  pub frame: FrameFn,

  /// Puts the window in its final state. Called when the animation
  /// completes, and when it's cancelled if `finish_on_cancel` is set.
  pub finish: FinishFn,

  /// Whether cancelling the animation should still put the window in its
  /// final state.
  ///
  /// Animations that are cancelled because the same property is about to
  /// be set again (e.g. a new position) don't need to finish.
  pub finish_on_cancel: bool,

  /// Frame that a move animation ends at, or `None` for animations that
  /// don't move the window.
  ///
  /// Lets a redraw toward the same frame leave the animation running.
  pub target: Option<Rect>,

  /// How long the first frame is held before the animation starts
  /// advancing. Used to stagger animations of several windows.
  pub delay: Duration,

  /// Called once, when the animation starts advancing (right away if it
  /// has no `delay`). Not called if the animation is cancelled first.
  ///
  /// Lets a window stay hidden while its animation waits.
  pub on_start: Option<FinishFn>,
}

/// Parameters for a GPU-composited DWM thumbnail proxy resize/move.
#[cfg(target_os = "windows")]
pub struct ProxyMoveSpec {
  pub native: NativeWindow,
  pub from_visible: Rect,
  pub to_visible: Rect,
  pub to_outer: Rect,
  pub delay: Duration,
  pub move_duration: Duration,
  pub total_duration: Duration,
  pub easing: AnimationEasing,
  pub top_most: bool,
  pub thumb_opacity: u8,
  pub restore_opacity: Option<u8>,
  pub border_color: Option<Color>,
  pub uncloak_on_start: bool,
  pub focus_on_start: bool,
  pub fade_in: bool,
  pub started_at: Option<Instant>,
}

/// Parameters for a GPU-composited DWM thumbnail proxy slide/fade-out
/// animation for an outgoing workspace window.
#[cfg(target_os = "windows")]
pub struct ProxyExitSpec {
  pub native: NativeWindow,
  pub from_visible: Rect,
  pub to_visible: Rect,
  pub started_at: Instant,
  pub duration: Duration,
  pub easing: AnimationEasing,
  pub top_most: bool,
  pub thumb_opacity: u8,
  pub restore_opacity: Option<u8>,
  pub border_color: Option<Color>,
  pub cloak_on_finish: bool,
  pub hide_taskbar_on_finish: bool,
}

/// Steps of an animation, shared between its task/driver and the main
/// thread.
///
/// `None` once the animation has finished or been cancelled. Frames are
/// only drawn while holding the lock, so no frame can land after a
/// cancellation.
type SharedSteps = Arc<Mutex<Option<AnimationSteps>>>;

/// How long after an animation ends that it still counts as animating
/// the window. Frames are applied asynchronously, so the window's events
/// for them can arrive after the animation has ended.
const SETTLE_TIME: Duration = Duration::from_millis(100);

#[cfg(target_os = "windows")]
struct ProxyAppearance {
  thumb_opacity: u8,
  restore_opacity: Option<u8>,
  border_color: Option<Color>,
  restore_border_color: Option<Option<Color>>,
  appearance_overridden: bool,
}

#[cfg(target_os = "windows")]
struct ProxySharedState {
  current_visible: Arc<Mutex<Rect>>,
  appearance: Arc<Mutex<ProxyAppearance>>,
  is_proxy_move: bool,
  is_deferred_cloak_exit: bool,
  proxy_active: Arc<AtomicBool>,
  proxy_released: Arc<AtomicBool>,
  cancelled: Arc<AtomicBool>,
  done: Arc<AtomicBool>,
}

#[cfg(target_os = "windows")]
struct RunningAnimation {
  token: u64,
  steps: Option<SharedSteps>,
  proxy: Option<ProxySharedState>,
  done: Arc<AtomicBool>,
  cancelled: Arc<AtomicBool>,

  /// Frame that the animation moves the window to, if any.
  target: Option<Rect>,

  /// When the animation's delay ends.
  starts_at: Instant,

  /// When the animation ends, plus `SETTLE_TIME`.
  settles_at: Instant,
}

#[cfg(target_os = "windows")]
impl RunningAnimation {
  fn is_finished(&self) -> bool {
    self.done.load(Ordering::Acquire)
  }

  /// Stops the animation, finishing it if `finish_on_cancel` is set, or
  /// synchronously restoring/releasing the DWM proxy overlay.
  fn cancel(self, driver: &DriverClient) {
    self.cancelled.store(true, Ordering::Release);
    driver.remove_entry(self.token);

    if let Some(proxy) = self.proxy {
      driver.release_proxy_sync(self.token, &proxy);
    }

    if let Some(steps_arc) = self.steps {
      if let Some(mut steps) = lock(&steps_arc).take() {
        if steps.finish_on_cancel {
          (steps.finish)();
        }
      }
    }
  }
}

#[cfg(target_os = "windows")]
enum DriverCommand {
  PushEntry {
    token: u64,
    entry: DriverEntry,
  },
  RemoveEntry {
    token: u64,
  },
  AcquireProxy {
    token: u64,
    src: NativeWindow,
    visible_rect: Rect,
    opacity: u8,
    overlay_alpha: u8,
    border_color: Option<Color>,
    top_most: bool,
    manage_tacky_border: bool,
    reply: SyncSender<bool>,
  },
  ReleaseProxy {
    token: u64,
    native: Option<NativeWindow>,
    appearance: Option<Arc<Mutex<ProxyAppearance>>>,
    proxy_active: Option<Arc<AtomicBool>>,
    reply: SyncSender<()>,
  },
}

#[cfg(target_os = "windows")]
struct StepsDriverEntry {
  steps: SharedSteps,
  started_at: Instant,
  delay: Duration,
  duration: Duration,
  easing: AnimationEasing,
  began: bool,
  cancelled: Arc<AtomicBool>,
  done: Arc<AtomicBool>,
}

#[cfg(target_os = "windows")]
struct ProxyDriverEntry {
  native: NativeWindow,
  from_visible: Rect,
  to_visible: Rect,
  last_visible: Rect,
  to_outer: Rect,
  started_at: Instant,
  delay: Duration,
  began: bool,
  move_duration: Duration,
  total_duration: Duration,
  easing: AnimationEasing,
  top_most: bool,
  uncloak_on_start: bool,
  focus_on_start: bool,
  fade_in: bool,
  shared: ProxySharedState,
}

#[cfg(target_os = "windows")]
struct ProxyExitDriverEntry {
  native: NativeWindow,
  from_visible: Rect,
  to_visible: Rect,
  started_at: Instant,
  duration: Duration,
  easing: AnimationEasing,
  cloak_on_finish: bool,
  hide_taskbar_on_finish: bool,
  appearance: Arc<Mutex<ProxyAppearance>>,
  proxy_released: Arc<AtomicBool>,
  cancelled: Arc<AtomicBool>,
  done: Arc<AtomicBool>,
}

#[cfg(target_os = "windows")]
enum DriverEntry {
  Steps(StepsDriverEntry),
  Proxy(ProxyDriverEntry),
  ProxyExit(ProxyExitDriverEntry),
}

#[cfg(target_os = "windows")]
impl DriverEntry {
  fn is_done_or_cancelled(&self) -> bool {
    match self {
      Self::Steps(entry) => {
        entry.done.load(Ordering::Acquire)
          || entry.cancelled.load(Ordering::Acquire)
      }
      Self::Proxy(entry) => {
        entry.shared.done.load(Ordering::Acquire)
          || entry.shared.cancelled.load(Ordering::Acquire)
      }
      Self::ProxyExit(entry) => {
        entry.done.load(Ordering::Acquire)
          || entry.cancelled.load(Ordering::Acquire)
      }
    }
  }
}

#[cfg(target_os = "windows")]
#[derive(Default)]
struct DriverState {
  commands: VecDeque<DriverCommand>,
  shutdown: bool,
}

#[cfg(target_os = "windows")]
struct DriverClient {
  shared: Arc<(Mutex<DriverState>, Condvar)>,
  thread: Option<JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
impl DriverClient {
  fn new() -> Self {
    let shared =
      Arc::new((Mutex::new(DriverState::default()), Condvar::new()));
    let worker_shared = Arc::clone(&shared);

    let thread = thread::Builder::new()
      .name("glazewm-anim".to_string())
      .spawn(move || driver_thread_main(worker_shared))
      .ok();

    Self { shared, thread }
  }

  fn push_entry(&self, token: u64, entry: DriverEntry) {
    let (mutex, cvar) = &*self.shared;
    let mut state = lock(mutex);
    state
      .commands
      .push_back(DriverCommand::PushEntry { token, entry });
    cvar.notify_one();
  }

  fn remove_entry(&self, token: u64) {
    let (mutex, cvar) = &*self.shared;
    let mut state = lock(mutex);
    state
      .commands
      .push_back(DriverCommand::RemoveEntry { token });
    cvar.notify_one();
  }

  fn acquire_proxy_sync(
    &self,
    token: u64,
    src: NativeWindow,
    visible_rect: Rect,
    opacity: u8,
    overlay_alpha: u8,
    border_color: Option<Color>,
    top_most: bool,
    manage_tacky_border: bool,
  ) -> bool {
    let (tx, rx) = mpsc::sync_channel(1);
    let (mutex, cvar) = &*self.shared;
    {
      let mut state = lock(mutex);
      if state.shutdown {
        return false;
      }
      state.commands.push_back(DriverCommand::AcquireProxy {
        token,
        src,
        visible_rect,
        opacity,
        overlay_alpha,
        border_color,
        top_most,
        manage_tacky_border,
        reply: tx,
      });
      cvar.notify_one();
    }
    rx.recv().unwrap_or(false)
  }

  fn release_proxy_sync(&self, token: u64, proxy: &ProxySharedState) {
    let (tx, rx) = mpsc::sync_channel(1);
    let (mutex, cvar) = &*self.shared;
    {
      let mut state = lock(mutex);
      if state.shutdown {
        return;
      }
      state.commands.push_back(DriverCommand::ReleaseProxy {
        token,
        native: None,
        appearance: Some(Arc::clone(&proxy.appearance)),
        proxy_active: Some(Arc::clone(&proxy.proxy_active)),
        reply: tx,
      });
      cvar.notify_one();
    }
    let _ = rx.recv();
  }

  fn release_proxy_no_restore_sync(&self, token: u64) {
    let (tx, rx) = mpsc::sync_channel(1);
    let (mutex, cvar) = &*self.shared;
    {
      let mut state = lock(mutex);
      if state.shutdown {
        return;
      }
      state.commands.push_back(DriverCommand::ReleaseProxy {
        token,
        native: None,
        appearance: None,
        proxy_active: None,
        reply: tx,
      });
      cvar.notify_one();
    }
    let _ = rx.recv();
  }
}

#[cfg(target_os = "windows")]
impl Drop for DriverClient {
  fn drop(&mut self) {
    {
      let (mutex, cvar) = &*self.shared;
      let mut state = lock(mutex);
      state.shutdown = true;
      cvar.notify_all();
    }
    if let Some(handle) = self.thread.take() {
      let _ = handle.join();
    }
  }
}

#[cfg(target_os = "windows")]
fn restore_window_opacity(
  native: &NativeWindow,
  restore_opacity: Option<u8>,
) {
  match restore_opacity {
    Some(alpha) => {
      if let Err(err) =
        native.set_transparency(&OpacityValue::from_alpha(alpha))
      {
        tracing::debug!(
          "Failed to restore window alpha after proxy move: {err}"
        );
      }
    }
    None => {
      if let Err(err) = native.clear_transparency() {
        tracing::debug!(
          "Failed to clear temporary transparency after proxy move: {err}"
        );
      }
    }
  }
}

#[cfg(target_os = "windows")]
fn driver_thread_main(shared: Arc<(Mutex<DriverState>, Condvar)>) {
  set_current_thread_high_priority();

  let mut proxy_pool = DwmProxyPool::new();
  let mut proxy_handles: HashMap<u64, DwmProxyHandle> = HashMap::new();
  let mut proxy_natives: HashMap<u64, NativeWindow> = HashMap::new();
  let mut local_entries: HashMap<u64, DriverEntry> = HashMap::new();
  let mut local_commands: Vec<DriverCommand> = Vec::new();
  let mut finished_tokens: Vec<u64> = Vec::new();

  let (mutex, cvar) = &*shared;
  let mut last_tick = Instant::now();

  loop {
    let had_commands: bool;
    {
      let mut state = lock(mutex);
      local_entries.retain(|_, entry| !entry.is_done_or_cancelled());

      while state.commands.is_empty()
        && local_entries.is_empty()
        && !state.shutdown
      {
        state = cvar.wait(state).unwrap_or_else(PoisonError::into_inner);
      }

      if state.shutdown && state.commands.is_empty() {
        break;
      }

      local_commands.clear();
      local_commands.extend(state.commands.drain(..));
      had_commands = !local_commands.is_empty();
    }

    if had_commands {
      proxy_pool.pump_messages();

      for command in local_commands.drain(..) {
        match command {
          DriverCommand::PushEntry { token, entry } => {
            local_entries.insert(token, entry);
          }
          DriverCommand::RemoveEntry { token } => {
            local_entries.remove(&token);
          }
          DriverCommand::AcquireProxy {
            token,
            src,
            visible_rect,
            opacity,
            overlay_alpha,
            border_color,
            top_most,
            manage_tacky_border,
            reply,
          } => {
            let acquired = proxy_pool.acquire(
              &src,
              &visible_rect,
              opacity,
              overlay_alpha,
              border_color.as_ref(),
              top_most,
              manage_tacky_border,
            );
            let ok = if let Some(handle) = acquired {
              proxy_handles.insert(token, handle);
              if manage_tacky_border {
                proxy_natives.insert(token, src);
              }
              true
            } else {
              false
            };
            let _ = reply.send(ok);
          }
          DriverCommand::ReleaseProxy {
            token,
            native,
            appearance,
            proxy_active,
            reply,
          } => {
            let stored_native = proxy_natives.remove(&token);
            if let Some(handle) = proxy_handles.remove(&token) {
              if let Some(restore_native) =
                native.as_ref().or(stored_native.as_ref())
              {
                if let Some(appearance_arc) = &appearance {
                  let restore_opacity =
                    lock(appearance_arc).restore_opacity;
                  restore_window_opacity(restore_native, restore_opacity);
                }
              }
              proxy_pool.release(handle);
            }
            if let Some(active_flag) = proxy_active {
              active_flag.store(false, Ordering::Release);
            }
            let _ = reply.send(());
          }
        }
      }

      local_entries.retain(|_, entry| !entry.is_done_or_cancelled());
      if local_entries.is_empty()
        || last_tick.elapsed() < Duration::from_millis(5)
      {
        continue;
      }
      // Fall through without waiting for `DwmFlush()` so already-running
      // sibling animations don't drop a 6ms vblank while a second proxy
      // is acquired.
    }

    if !proxy_handles.is_empty() {
      proxy_pool.pump_messages();
    }
    if !had_commands && !dwm_flush() {
      thread::sleep(DWM_FLUSH_FALLBACK);
    }

    let now = Instant::now();
    last_tick = now;
    finished_tokens.clear();

    // Pass 1: advance `Steps` and `Proxy` entries first so Phase 2
    // uncloaks and focuses the incoming workspace's window before any
    // outgoing `ProxyExit` drops focus/cloaks its window on the same tick.
    for (&token, entry) in &mut local_entries {
      match entry {
        DriverEntry::Steps(s) => {
          if s.cancelled.load(Ordering::Acquire) {
            finished_tokens.push(token);
            continue;
          }
          let elapsed_since_start =
            now.saturating_duration_since(s.started_at);
          if elapsed_since_start < s.delay {
            continue;
          }
          if !s.began {
            s.began = true;
            begin(&s.steps);
          }
          let active_elapsed = elapsed_since_start.saturating_sub(s.delay);
          let p = progress(active_elapsed, s.duration);
          if !advance(&s.steps, p, s.easing) {
            s.done.store(true, Ordering::Release);
            finished_tokens.push(token);
          }
        }
        DriverEntry::Proxy(p) => {
          if p.shared.cancelled.load(Ordering::Acquire) {
            finished_tokens.push(token);
            continue;
          }
          let elapsed_since_start =
            now.saturating_duration_since(p.started_at);
          if elapsed_since_start < p.delay {
            continue;
          }

          if !p.began {
            p.began = true;
            let (thumb_opacity, border_color) = {
              let mut guard = lock(&p.shared.appearance);
              if !guard.appearance_overridden {
                if let Some(fresh_restore) = p.native.layered_alpha_state()
                {
                  guard.restore_opacity = fresh_restore;
                  guard.thumb_opacity = fresh_restore.unwrap_or(u8::MAX);
                }
              }
              (guard.thumb_opacity, guard.border_color.clone())
            };
            let initial_overlay_alpha =
              if p.fade_in { 0 } else { u8::MAX };
            let initial_border = if p.fade_in {
              None
            } else {
              border_color.as_ref()
            };
            let acquired = proxy_pool.acquire(
              &p.native,
              &p.from_visible,
              thumb_opacity,
              initial_overlay_alpha,
              initial_border,
              p.top_most,
              true,
            );
            if let Some(handle) = acquired {
              if p
                .native
                .set_transparency(&OpacityValue::from_alpha(0))
                .is_ok()
              {
                proxy_handles.insert(token, handle);
                proxy_natives.insert(token, p.native.clone());
                p.shared.proxy_active.store(true, Ordering::Release);
                if p.uncloak_on_start {
                  let _ = p.native.set_cloaked(false);
                }
                if p.focus_on_start {
                  let _ = p.native.focus();
                }
              } else {
                proxy_pool.release(handle);
                p.shared.proxy_released.store(true, Ordering::Release);
                if p.uncloak_on_start {
                  let _ = p.native.set_cloaked(false);
                }
                if p.focus_on_start {
                  let _ = p.native.focus();
                }
                p.shared.done.store(true, Ordering::Release);
                finished_tokens.push(token);
                continue;
              }
            } else {
              p.shared.proxy_released.store(true, Ordering::Release);
              if p.uncloak_on_start {
                let _ = p.native.set_cloaked(false);
              }
              if p.focus_on_start {
                let _ = p.native.focus();
              }
              p.shared.done.store(true, Ordering::Release);
              finished_tokens.push(token);
              continue;
            }
          }

          let active_elapsed = elapsed_since_start.saturating_sub(p.delay);
          if active_elapsed < p.move_duration {
            let prog = progress(active_elapsed, p.move_duration);
            let eased = p.easing.apply(prog);
            let rect =
              interpolate_rect(&p.from_visible, &p.to_visible, eased);
            if rect != p.last_visible {
              *lock(&p.shared.current_visible) = rect.clone();
              p.last_visible = rect.clone();
            }

            let overlay_alpha = if p.fade_in {
              #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
              )]
              let alpha = ((prog / 0.6).min(1.0) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
              alpha
            } else {
              u8::MAX
            };

            let (thumb_opacity, border_color) = {
              let guard = lock(&p.shared.appearance);
              (guard.thumb_opacity, guard.border_color.clone())
            };
            let effective_border = if p.fade_in && overlay_alpha < 128 {
              None
            } else {
              border_color.as_ref()
            };
            if let Some(handle) = proxy_handles.get_mut(&token) {
              proxy_pool.update(
                handle,
                &rect,
                thumb_opacity,
                overlay_alpha,
                effective_border,
              );
            }
          } else {
            // Glide completed: restore real window opacity first, then
            // release the overlay so there is never a blank frame.
            if let Some(handle) = proxy_handles.remove(&token) {
              proxy_natives.remove(&token);
              let restore_opacity =
                lock(&p.shared.appearance).restore_opacity;
              restore_window_opacity(&p.native, restore_opacity);
              proxy_pool.release(handle);
              p.shared.proxy_active.store(false, Ordering::Release);
              p.shared.proxy_released.store(true, Ordering::Release);
            }

            // Guard target outer frame during any trailing settle tail
            // (and once on final completion).
            if p
              .native
              .frame_with_shadows()
              .is_ok_and(|current| current != p.to_outer)
            {
              if let Err(err) = set_frame(&p.native, &p.to_outer, true) {
                tracing::debug!(
                  "Failed to settle window after proxy move: {err}"
                );
              }
            }

            if active_elapsed >= p.total_duration {
              p.shared.done.store(true, Ordering::Release);
              finished_tokens.push(token);
            }
          }
        }
        DriverEntry::ProxyExit(_) => {}
      }
    }

    // Pass 2: advance and finalize `ProxyExit` entries after Pass 1 has
    // already uncloaked and focused the incoming workspace's window.
    for (&token, entry) in &mut local_entries {
      let DriverEntry::ProxyExit(p) = entry else {
        continue;
      };
      if p.cancelled.load(Ordering::Acquire) {
        finished_tokens.push(token);
        continue;
      }

      let elapsed = now.saturating_duration_since(p.started_at);
      if elapsed < p.duration {
        let prog = progress(elapsed, p.duration);
        let eased = p.easing.apply(prog);
        let rect = interpolate_rect(&p.from_visible, &p.to_visible, eased);
        let (thumb_opacity, border_color) = {
          let guard = lock(&p.appearance);
          (guard.thumb_opacity, guard.border_color.clone())
        };
        // The outgoing window slides out fully opaque; it must never
        // turn transparent during the switch.
        if let Some(handle) = proxy_handles.get_mut(&token) {
          proxy_pool.update(
            handle,
            &rect,
            thumb_opacity,
            u8::MAX,
            border_color.as_ref(),
          );
        }
      } else {
        if p.cloak_on_finish {
          // Cloak while the real window is still `LWA_ALPHA = 0` so there
          // is never a flash, then apply its deferred unfocused effects.
          let _ = p.native.set_cloaked(true);
          if p.hide_taskbar_on_finish {
            let _ = p.native.set_taskbar_visibility(false);
          }
          let (restore_opacity, restore_border_color) = {
            let guard = lock(&p.appearance);
            (guard.restore_opacity, guard.restore_border_color.clone())
          };
          restore_window_opacity(&p.native, restore_opacity);
          if let Some(border_color) = restore_border_color {
            let _ = p.native.set_border_color(border_color.as_ref());
          }
        }
        proxy_natives.remove(&token);
        if let Some(handle) = proxy_handles.remove(&token) {
          proxy_pool.release(handle);
        }
        p.proxy_released.store(true, Ordering::Release);
        p.done.store(true, Ordering::Release);
        finished_tokens.push(token);
      }
    }

    proxy_pool.commit_updates();

    for token in finished_tokens.drain(..) {
      local_entries.remove(&token);
    }
  }

  // Clean up any remaining proxy handles on the owning thread before
  // exiting so no window is stranded invisible or leaves an orphan HWND.
  for (token, handle) in proxy_handles.drain() {
    if let Some(native) = proxy_natives.remove(&token) {
      restore_window_opacity(&native, Some(u8::MAX));
    }
    proxy_pool.release(handle);
  }
}

#[cfg(not(target_os = "windows"))]
struct RunningAnimation {
  steps: SharedSteps,
  handle: JoinHandle<()>,
  target: Option<Rect>,
  starts_at: Instant,
  settles_at: Instant,
}

#[cfg(not(target_os = "windows"))]
impl RunningAnimation {
  fn is_finished(&self) -> bool {
    self.handle.is_finished()
  }

  fn cancel(self) {
    self.handle.abort();

    if let Some(mut steps) = lock(&self.steps).take() {
      if steps.finish_on_cancel {
        (steps.finish)();
      }
    }
  }
}

/// Animations that are currently running on windows.
#[derive(Default)]
pub struct WindowAnimations {
  running: HashMap<(WindowId, AnimationKind), RunningAnimation>,
  #[cfg(target_os = "windows")]
  driver: Option<DriverClient>,
  #[cfg(target_os = "windows")]
  next_token: u64,
}

impl WindowAnimations {
  #[cfg(target_os = "windows")]
  fn ensure_driver(&mut self) -> &DriverClient {
    self.driver.get_or_insert_with(DriverClient::new)
  }

  #[cfg(target_os = "windows")]
  fn alloc_token(&mut self) -> u64 {
    self.next_token = self.next_token.wrapping_add(1).max(1);
    self.next_token
  }

  /// Starts an animation on a window.
  ///
  /// Cancels any running animation of the same kind on the window first.
  /// The first frame is drawn before returning, so the window never shows
  /// its final state before animating.
  pub fn start(
    &mut self,
    window_id: WindowId,
    kind: AnimationKind,
    duration: Duration,
    easing: AnimationEasing,
    steps: AnimationSteps,
  ) {
    self.start_at(
      window_id,
      kind,
      Instant::now(),
      duration,
      easing,
      steps,
    );
  }

  /// Like [`Self::start`], using `started_at` as the animation's clock
  /// origin so paired animations (e.g. two-phase workspace slides) share
  /// the exact same transition tick.
  pub fn start_at(
    &mut self,
    window_id: WindowId,
    kind: AnimationKind,
    started_at: Instant,
    duration: Duration,
    easing: AnimationEasing,
    steps: AnimationSteps,
  ) {
    self.cancel(window_id, kind);

    let now = started_at;
    self.running.retain(|_, animation| {
      !animation.is_finished() || now < animation.settles_at
    });

    let target = steps.target.clone();
    let delay = steps.delay;
    let steps: SharedSteps = Arc::new(Mutex::new(Some(steps)));

    // A delayed animation holds its first frame, so it's drawn even when
    // the animation itself has no duration.
    let first_progress = if delay.is_zero() {
      progress(Duration::ZERO, duration)
    } else {
      0.0
    };

    if delay.is_zero() {
      begin(&steps);
    }

    if !advance(&steps, first_progress, easing) {
      return;
    }

    #[cfg(target_os = "windows")]
    {
      let token = self.alloc_token();
      let cancelled = Arc::new(AtomicBool::new(false));
      let done = Arc::new(AtomicBool::new(false));
      let entry = DriverEntry::Steps(StepsDriverEntry {
        steps: Arc::clone(&steps),
        started_at: now,
        delay,
        duration,
        easing,
        began: delay.is_zero(),
        cancelled: Arc::clone(&cancelled),
        done: Arc::clone(&done),
      });
      self.ensure_driver().push_entry(token, entry);

      self.running.insert(
        (window_id, kind),
        RunningAnimation {
          token,
          steps: Some(steps),
          proxy: None,
          done,
          cancelled,
          target,
          starts_at: now + delay,
          settles_at: now + delay + duration + SETTLE_TIME,
        },
      );
    }

    #[cfg(not(target_os = "windows"))]
    {
      let handle = tokio::spawn(run_animation(
        Arc::clone(&steps),
        delay,
        duration,
        easing,
      ));

      self.running.insert(
        (window_id, kind),
        RunningAnimation {
          steps,
          handle,
          target,
          starts_at: now + delay,
          settles_at: now + delay + duration + SETTLE_TIME,
        },
      );
    }
  }

  /// Starts a 165Hz GPU-composited DWM thumbnail proxy resize/move for
  /// `window_id`, hiding the real window via `LWA_ALPHA = 0` while the
  /// overlay glides smoothly from `from_visible` to `to_visible`.
  ///
  /// When `spec.delay` is non-zero, acquisition and unhiding are deferred
  /// to the driver thread at `t = spec.delay` so outgoing workspace
  /// animations can finish cleanly first.
  ///
  /// Returns `false` if an immediate proxy could not be initialized (the
  /// caller should fall back to direct `SetWindowPos` animation).
  #[cfg(target_os = "windows")]
  pub fn start_proxy_move(
    &mut self,
    window_id: WindowId,
    spec: ProxyMoveSpec,
  ) -> bool {
    self.cancel(window_id, AnimationKind::Move);

    let now = spec.started_at.unwrap_or_else(Instant::now);
    self.running.retain(|_, animation| {
      !animation.is_finished() || now < animation.settles_at
    });

    if spec.move_duration.is_zero() {
      return false;
    }

    let token = self.alloc_token();
    let is_delayed = !spec.delay.is_zero();
    if !is_delayed {
      let initial_overlay_alpha = if spec.fade_in { 0 } else { u8::MAX };
      if !self.ensure_driver().acquire_proxy_sync(
        token,
        spec.native.clone(),
        spec.from_visible.clone(),
        spec.thumb_opacity,
        initial_overlay_alpha,
        spec.border_color.clone(),
        spec.top_most,
        true,
      ) {
        return false;
      }

      // Real window becomes invisible only after the overlay is already
      // visible over `from_visible` pixel-for-pixel.
      if spec
        .native
        .set_transparency(&OpacityValue::from_alpha(0))
        .is_err()
      {
        self.ensure_driver().release_proxy_no_restore_sync(token);
        return false;
      }
    }

    let current_visible = Arc::new(Mutex::new(spec.from_visible.clone()));
    let appearance = Arc::new(Mutex::new(ProxyAppearance {
      thumb_opacity: spec.thumb_opacity,
      restore_opacity: spec.restore_opacity,
      border_color: spec.border_color,
      restore_border_color: None,
      appearance_overridden: false,
    }));
    let proxy_active = Arc::new(AtomicBool::new(!is_delayed));
    let proxy_released = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));

    let total_duration = spec.total_duration.max(spec.move_duration);
    let target = spec.to_outer.clone();

    let shared_for_driver = ProxySharedState {
      current_visible: Arc::clone(&current_visible),
      appearance: Arc::clone(&appearance),
      is_proxy_move: true,
      is_deferred_cloak_exit: false,
      proxy_active: Arc::clone(&proxy_active),
      proxy_released: Arc::clone(&proxy_released),
      cancelled: Arc::clone(&cancelled),
      done: Arc::clone(&done),
    };
    let shared_for_running = ProxySharedState {
      current_visible,
      appearance,
      is_proxy_move: true,
      is_deferred_cloak_exit: false,
      proxy_active,
      proxy_released,
      cancelled: Arc::clone(&cancelled),
      done: Arc::clone(&done),
    };

    let last_visible = spec.from_visible.clone();
    self.ensure_driver().push_entry(
      token,
      DriverEntry::Proxy(ProxyDriverEntry {
        native: spec.native,
        from_visible: spec.from_visible,
        to_visible: spec.to_visible,
        last_visible,
        to_outer: spec.to_outer,
        started_at: now,
        delay: spec.delay,
        began: !is_delayed,
        move_duration: spec.move_duration,
        total_duration,
        easing: spec.easing,
        top_most: spec.top_most,
        uncloak_on_start: spec.uncloak_on_start,
        focus_on_start: spec.focus_on_start,
        fade_in: spec.fade_in,
        shared: shared_for_driver,
      }),
    );

    self.running.insert(
      (window_id, AnimationKind::Move),
      RunningAnimation {
        token,
        steps: None,
        proxy: Some(shared_for_running),
        done,
        cancelled,
        target: Some(target),
        starts_at: now + spec.delay,
        settles_at: now + spec.delay + total_duration + SETTLE_TIME,
      },
    );

    true
  }

  /// Starts a 165Hz GPU-composited DWM thumbnail proxy slide-out for an
  /// outgoing workspace window.
  ///
  /// When `spec.cloak_on_finish` is set, the real window stays uncloaked
  /// (keeping OS focus until Phase 2 focuses the incoming workspace) and
  /// is hidden via `LWA_ALPHA = 0` behind the sliding overlay until the
  /// driver finishes Phase 1.
  #[cfg(target_os = "windows")]
  pub fn start_proxy_exit(
    &mut self,
    window_id: WindowId,
    spec: ProxyExitSpec,
  ) -> bool {
    self.cancel(window_id, AnimationKind::Move);

    let now = spec.started_at;
    self.running.retain(|_, animation| {
      !animation.is_finished() || now < animation.settles_at
    });

    if spec.duration.is_zero() {
      return false;
    }

    let token = self.alloc_token();
    if !self.ensure_driver().acquire_proxy_sync(
      token,
      spec.native.clone(),
      spec.from_visible.clone(),
      spec.thumb_opacity,
      u8::MAX,
      spec.border_color.clone(),
      spec.top_most,
      spec.cloak_on_finish,
    ) {
      return false;
    }

    if spec.cloak_on_finish
      && spec
        .native
        .set_transparency(&OpacityValue::from_alpha(0))
        .is_err()
    {
      self.ensure_driver().release_proxy_no_restore_sync(token);
      return false;
    }

    let cancelled = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let proxy_released = Arc::new(AtomicBool::new(false));
    let appearance = Arc::new(Mutex::new(ProxyAppearance {
      thumb_opacity: spec.thumb_opacity,
      restore_opacity: spec.restore_opacity,
      border_color: spec.border_color,
      restore_border_color: None,
      appearance_overridden: false,
    }));
    let shared_for_running = ProxySharedState {
      current_visible: Arc::new(Mutex::new(spec.from_visible.clone())),
      appearance: Arc::clone(&appearance),
      is_proxy_move: false,
      is_deferred_cloak_exit: spec.cloak_on_finish,
      proxy_active: Arc::new(AtomicBool::new(false)),
      proxy_released: Arc::clone(&proxy_released),
      cancelled: Arc::clone(&cancelled),
      done: Arc::clone(&done),
    };

    self.ensure_driver().push_entry(
      token,
      DriverEntry::ProxyExit(ProxyExitDriverEntry {
        native: spec.native,
        from_visible: spec.from_visible,
        to_visible: spec.to_visible,
        started_at: now,
        duration: spec.duration,
        easing: spec.easing,
        cloak_on_finish: spec.cloak_on_finish,
        hide_taskbar_on_finish: spec.hide_taskbar_on_finish,
        appearance,
        proxy_released,
        cancelled: Arc::clone(&cancelled),
        done: Arc::clone(&done),
      }),
    );

    self.running.insert(
      (window_id, AnimationKind::Move),
      RunningAnimation {
        token,
        steps: None,
        proxy: Some(shared_for_running),
        done,
        cancelled,
        target: None,
        starts_at: now,
        settles_at: now + spec.duration + SETTLE_TIME,
      },
    );

    true
  }

  /// Returns whether `window_id` has an active deferred-cloak exit proxy
  /// whose real window is still uncloaked at `LWA_ALPHA = 0`.
  #[cfg(target_os = "windows")]
  #[must_use]
  pub fn has_deferred_cloak_exit(&self, window_id: WindowId) -> bool {
    self
      .running
      .get(&(window_id, AnimationKind::Move))
      .is_some_and(|animation| {
        !animation.is_finished()
          && animation.proxy.as_ref().is_some_and(|proxy| {
            proxy.is_deferred_cloak_exit
              && !proxy.proxy_released.load(Ordering::Acquire)
          })
      })
  }

  /// Defers unfocused opacity and border-color updates on an active
  /// deferred-cloak exit proxy until Phase 1 finishes, leaving its live
  /// `thumb_opacity` and `border_color` untouched while it slides out.
  #[cfg(target_os = "windows")]
  pub fn defer_proxy_exit_unfocus(
    &self,
    window_id: WindowId,
    restore_opacity: Option<u8>,
    restore_border_color: Option<Option<Color>>,
  ) -> bool {
    let Some(animation) =
      self.running.get(&(window_id, AnimationKind::Move))
    else {
      return false;
    };
    if animation.is_finished() {
      return false;
    }
    let Some(proxy) = animation.proxy.as_ref() else {
      return false;
    };
    if !proxy.is_deferred_cloak_exit
      || proxy.proxy_released.load(Ordering::Acquire)
    {
      return false;
    }

    let mut guard = lock(&proxy.appearance);
    guard.restore_opacity = restore_opacity;
    if restore_border_color.is_some() {
      guard.restore_border_color = restore_border_color;
    }
    drop(guard);
    !animation.is_finished()
      && !proxy.proxy_released.load(Ordering::Acquire)
  }

  /// Returns the current interpolated visible rect of an active DWM
  /// proxy animation on `window_id`, if any.
  #[cfg(target_os = "windows")]
  #[must_use]
  pub fn active_proxy_visible_rect(
    &self,
    window_id: WindowId,
  ) -> Option<Rect> {
    let animation = self.running.get(&(window_id, AnimationKind::Move))?;
    let proxy = animation.proxy.as_ref()?;
    if !proxy.proxy_active.load(Ordering::Acquire) {
      return None;
    }
    Some(lock(&proxy.current_visible).clone())
  }

  /// Returns whether `window_id` has an active or delayed DWM proxy move
  /// animation whose overlay has not yet been released.
  #[cfg(target_os = "windows")]
  #[must_use]
  pub fn has_proxy_move(&self, window_id: WindowId) -> bool {
    self
      .running
      .get(&(window_id, AnimationKind::Move))
      .is_some_and(|animation| {
        !animation.is_finished()
          && animation.proxy.as_ref().is_some_and(|proxy| {
            proxy.is_proxy_move
              && !proxy.proxy_released.load(Ordering::Acquire)
          })
      })
  }

  /// Updates the live thumbnail opacity and deferred restore opacity of
  /// an active or delayed DWM proxy move without unhiding the real window
  /// mid-flight.
  ///
  /// Returns `true` if a proxy move absorbed the update.
  #[cfg(target_os = "windows")]
  pub fn update_proxy_opacity(
    &self,
    window_id: WindowId,
    target_opacity: Option<u8>,
  ) -> bool {
    let Some(animation) =
      self.running.get(&(window_id, AnimationKind::Move))
    else {
      return false;
    };
    if animation.is_finished() {
      return false;
    }
    let Some(proxy) = animation.proxy.as_ref() else {
      return false;
    };
    if !proxy.is_proxy_move || proxy.proxy_released.load(Ordering::Acquire)
    {
      return false;
    }

    let mut guard = lock(&proxy.appearance);
    guard.thumb_opacity = target_opacity.unwrap_or(u8::MAX);
    guard.restore_opacity = target_opacity;
    guard.appearance_overridden = true;
    drop(guard);
    !animation.is_finished()
      && !proxy.proxy_released.load(Ordering::Acquire)
  }

  /// Updates the live thumbnail opacity, deferred restore opacity, and
  /// hardware DWM border color of an active or delayed DWM proxy move
  /// without unhiding the real window mid-flight.
  ///
  /// Returns `true` if a proxy move absorbed the update.
  #[cfg(target_os = "windows")]
  pub fn update_proxy_appearance(
    &self,
    window_id: WindowId,
    target_opacity: Option<u8>,
    border_color: Option<Color>,
  ) -> bool {
    let Some(animation) =
      self.running.get(&(window_id, AnimationKind::Move))
    else {
      return false;
    };
    if animation.is_finished() {
      return false;
    }
    let Some(proxy) = animation.proxy.as_ref() else {
      return false;
    };
    if !proxy.is_proxy_move || proxy.proxy_released.load(Ordering::Acquire)
    {
      return false;
    }

    let mut guard = lock(&proxy.appearance);
    guard.thumb_opacity = target_opacity.unwrap_or(u8::MAX);
    guard.restore_opacity = target_opacity;
    guard.border_color = border_color;
    guard.appearance_overridden = true;
    drop(guard);
    !animation.is_finished()
      && !proxy.proxy_released.load(Ordering::Acquire)
  }

  /// Whether the window has an animation of the given kind that is still
  /// waiting for its delay to end.
  pub fn is_waiting(
    &self,
    window_id: WindowId,
    kind: AnimationKind,
  ) -> bool {
    self
      .running
      .get(&(window_id, kind))
      .is_some_and(|animation| {
        !animation.is_finished() && Instant::now() < animation.starts_at
      })
  }

  /// Whether the window is running an animation of the given kind that
  /// moves it to `target`.
  pub fn is_animating_to(
    &self,
    window_id: WindowId,
    kind: AnimationKind,
    target: &Rect,
  ) -> bool {
    self
      .running
      .get(&(window_id, kind))
      .is_some_and(|animation| {
        !animation.is_finished()
          && animation.target.as_ref() == Some(target)
      })
  }

  /// Whether the window is running an animation of the given kind, or
  /// finished one too recently for its effects to have settled.
  ///
  /// Used to tell the window's own events apart from changes made by the
  /// user or the app.
  pub fn is_animating(
    &self,
    window_id: WindowId,
    kind: AnimationKind,
  ) -> bool {
    self
      .running
      .get(&(window_id, kind))
      .is_some_and(|animation| Instant::now() < animation.settles_at)
  }

  /// Cancels the window's running animation of the given kind, if any.
  pub fn cancel(&mut self, window_id: WindowId, kind: AnimationKind) {
    if let Some(animation) = self.running.remove(&(window_id, kind)) {
      #[cfg(target_os = "windows")]
      if let Some(driver) = &self.driver {
        animation.cancel(driver);
      }
      #[cfg(not(target_os = "windows"))]
      animation.cancel();
    }
  }

  /// Cancels all running animations.
  pub fn cancel_all(&mut self) {
    let entries = self.running.drain().collect::<Vec<_>>();
    #[cfg(target_os = "windows")]
    if let Some(driver) = &self.driver {
      for (_, animation) in entries {
        animation.cancel(driver);
      }
    }
    #[cfg(not(target_os = "windows"))]
    for (_, animation) in entries {
      animation.cancel();
    }
  }
}

#[cfg(target_os = "windows")]
impl Drop for WindowAnimations {
  fn drop(&mut self) {
    self.cancel_all();
  }
}

/// Draws frames of an animation until it completes, after holding its
/// first frame for `delay`.
#[cfg(not(target_os = "windows"))]
async fn run_animation(
  steps: SharedSteps,
  delay: Duration,
  duration: Duration,
  easing: AnimationEasing,
) {
  if !delay.is_zero() {
    tokio::time::sleep(delay).await;
    begin(&steps);
  }

  let start = Instant::now();
  let mut interval = tokio::time::interval(FRAME_INTERVAL);
  interval.set_missed_tick_behavior(MissedTickBehavior::Skip);

  // The first tick completes immediately, and the first frame has already
  // been drawn by `WindowAnimations::start`.
  interval.tick().await;

  loop {
    interval.tick().await;

    if !advance(&steps, progress(start.elapsed(), duration), easing) {
      break;
    }
  }
}

/// Calls the animation's `on_start` callback, unless the animation has
/// already been cancelled.
fn begin(steps: &Mutex<Option<AnimationSteps>>) {
  if let Some(current) = lock(steps).as_mut() {
    if let Some(mut on_start) = current.on_start.take() {
      on_start();
    }
  }
}

/// Draws the frame for `progress`, or finishes the animation once
/// `progress` reaches `1.0`.
///
/// Returns whether the animation is still running.
fn advance(
  steps: &Mutex<Option<AnimationSteps>>,
  progress: f32,
  easing: AnimationEasing,
) -> bool {
  let mut guard = lock(steps);

  let Some(current) = guard.as_mut() else {
    return false;
  };

  if progress >= 1.0 {
    (current.finish)();
    *guard = None;
    return false;
  }

  if let Err(err) = (current.frame)(easing.apply(progress)) {
    tracing::debug!("Stopping animation: {err}");
    *guard = None;
    return false;
  }

  true
}

/// Gets the linear progress of an animation, from `0.0` to `1.0`.
fn progress(elapsed: Duration, duration: Duration) -> f32 {
  if duration.is_zero() {
    return 1.0;
  }

  (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.0)
}

/// Locks the mutex, ignoring poisoning. A frame callback that panicked
/// leaves no invariant broken.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
  use std::{
    sync::{
      atomic::{AtomicUsize, Ordering},
      Arc, Mutex,
    },
    time::Duration,
  };

  use wm_common::AnimationEasing;
  use wm_platform::{Rect, WindowId};

  use super::{AnimationKind, AnimationSteps, WindowAnimations};

  /// Counts the calls to an animation's callbacks.
  #[derive(Clone, Default)]
  struct Calls {
    frames: Arc<Mutex<Vec<f32>>>,
    finishes: Arc<AtomicUsize>,
  }

  impl Calls {
    fn steps(&self, finish_on_cancel: bool) -> AnimationSteps {
      let frames = Arc::clone(&self.frames);
      let finishes = Arc::clone(&self.finishes);

      AnimationSteps {
        frame: Box::new(move |eased| {
          frames.lock().expect("lock").push(eased);
          Ok(())
        }),
        finish: Box::new(move || {
          finishes.fetch_add(1, Ordering::SeqCst);
        }),
        finish_on_cancel,
        target: None,
        delay: Duration::ZERO,
        on_start: None,
      }
    }

    fn frame_count(&self) -> usize {
      self.frames.lock().expect("lock").len()
    }

    fn finish_count(&self) -> usize {
      self.finishes.load(Ordering::SeqCst)
    }
  }

  const WINDOW: WindowId = WindowId(1);

  fn start(
    animations: &mut WindowAnimations,
    calls: &Calls,
    duration: Duration,
    finish_on_cancel: bool,
  ) {
    animations.start(
      WINDOW,
      AnimationKind::Focus,
      duration,
      AnimationEasing::Linear,
      calls.steps(finish_on_cancel),
    );
  }

  #[tokio::test]
  async fn draws_first_frame_and_finishes_once() {
    let mut animations = WindowAnimations::default();
    let calls = Calls::default();

    start(&mut animations, &calls, Duration::from_millis(40), false);
    assert_eq!(calls.frame_count(), 1, "first frame drawn on start");
    assert!(calls.frames.lock().expect("lock")[0].abs() < 1e-6);

    tokio::time::sleep(Duration::from_millis(150)).await;

    assert!(calls.frame_count() > 1, "frames drawn while running");
    assert_eq!(calls.finish_count(), 1);

    // Cancelling a completed animation doesn't finish it again.
    animations.cancel(WINDOW, AnimationKind::Focus);
    assert_eq!(calls.finish_count(), 1);
  }

  #[tokio::test]
  async fn is_animating_until_settled() {
    let mut animations = WindowAnimations::default();
    let calls = Calls::default();

    start(&mut animations, &calls, Duration::from_millis(30), false);
    assert!(animations.is_animating(WINDOW, AnimationKind::Focus));
    assert!(!animations.is_animating(WINDOW, AnimationKind::Move));

    // Still settling right after the animation ends.
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(calls.finish_count(), 1);
    assert!(animations.is_animating(WINDOW, AnimationKind::Focus));

    tokio::time::sleep(super::SETTLE_TIME).await;
    assert!(!animations.is_animating(WINDOW, AnimationKind::Focus));

    start(&mut animations, &calls, Duration::from_secs(10), false);
    animations.cancel(WINDOW, AnimationKind::Focus);
    assert!(!animations.is_animating(WINDOW, AnimationKind::Focus));
  }

  #[tokio::test]
  async fn zero_duration_finishes_immediately() {
    let mut animations = WindowAnimations::default();
    let calls = Calls::default();

    start(&mut animations, &calls, Duration::ZERO, false);

    assert_eq!(calls.frame_count(), 0);
    assert_eq!(calls.finish_count(), 1);
  }

  #[tokio::test]
  async fn cancel_finishes_only_when_requested() {
    let mut animations = WindowAnimations::default();

    let finishing = Calls::default();
    start(&mut animations, &finishing, Duration::from_secs(10), true);
    animations.cancel(WINDOW, AnimationKind::Focus);
    assert_eq!(finishing.finish_count(), 1);

    let skipping = Calls::default();
    start(&mut animations, &skipping, Duration::from_secs(10), false);
    animations.cancel(WINDOW, AnimationKind::Focus);
    assert_eq!(skipping.finish_count(), 0);

    // No frames are drawn after cancelling.
    let frames = skipping.frame_count();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(skipping.frame_count(), frames);
  }

  #[tokio::test]
  async fn starting_again_cancels_previous_animation() {
    let mut animations = WindowAnimations::default();
    let first = Calls::default();
    let second = Calls::default();

    start(&mut animations, &first, Duration::from_secs(10), true);
    start(&mut animations, &second, Duration::from_secs(10), true);

    assert_eq!(first.finish_count(), 1, "previous animation finished");
    assert_eq!(second.finish_count(), 0);

    animations.cancel_all();
    assert_eq!(second.finish_count(), 1);
  }

  #[tokio::test]
  async fn frame_error_stops_without_finishing() {
    let mut animations = WindowAnimations::default();
    let finishes = Arc::new(AtomicUsize::new(0));
    let finishes_clone = Arc::clone(&finishes);

    animations.start(
      WINDOW,
      AnimationKind::Move,
      Duration::from_secs(10),
      AnimationEasing::Linear,
      AnimationSteps {
        frame: Box::new(|_| anyhow::bail!("window destroyed")),
        finish: Box::new(move || {
          finishes_clone.fetch_add(1, Ordering::SeqCst);
        }),
        finish_on_cancel: true,
        target: None,
        delay: Duration::ZERO,
        on_start: None,
      },
    );

    animations.cancel(WINDOW, AnimationKind::Move);
    assert_eq!(finishes.load(Ordering::SeqCst), 0);
  }

  #[tokio::test]
  async fn is_animating_to_its_target_only() {
    let mut animations = WindowAnimations::default();
    let calls = Calls::default();
    let target = Rect::from_xy(10, 20, 300, 400);
    let mut steps = calls.steps(false);
    steps.target = Some(target.clone());
    animations.start(
      WINDOW,
      AnimationKind::Move,
      Duration::from_secs(10),
      AnimationEasing::Linear,
      steps,
    );
    assert!(animations.is_animating_to(
      WINDOW,
      AnimationKind::Move,
      &target
    ));
    assert!(!animations.is_animating_to(
      WINDOW,
      AnimationKind::Move,
      &Rect::from_xy(0, 20, 300, 400),
    ));
    assert!(!animations.is_animating_to(
      WINDOW,
      AnimationKind::Focus,
      &target
    ));
    animations.cancel(WINDOW, AnimationKind::Move);
    assert!(!animations.is_animating_to(
      WINDOW,
      AnimationKind::Move,
      &target
    ));
  }

  #[tokio::test]
  async fn holds_first_frame_for_delay() {
    let mut animations = WindowAnimations::default();
    let calls = Calls::default();
    let mut steps = calls.steps(false);
    steps.delay = Duration::from_millis(80);
    animations.start(
      WINDOW,
      AnimationKind::Move,
      Duration::from_millis(30),
      AnimationEasing::Linear,
      steps,
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(calls.frame_count(), 1, "only the first frame while held");
    assert_eq!(calls.finish_count(), 0);
    assert!(animations.is_animating(WINDOW, AnimationKind::Move));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(calls.finish_count(), 1);
  }

  #[tokio::test]
  async fn zero_duration_with_delay_draws_first_frame() {
    let mut animations = WindowAnimations::default();
    let calls = Calls::default();
    let mut steps = calls.steps(false);
    steps.delay = Duration::from_millis(30);
    animations.start(
      WINDOW,
      AnimationKind::Move,
      Duration::ZERO,
      AnimationEasing::Linear,
      steps,
    );
    assert_eq!(calls.frame_count(), 1);
    assert_eq!(calls.finish_count(), 0);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(calls.finish_count(), 1);
  }

  /// Starts a delayed animation whose `on_start` counts its calls.
  fn start_delayed(
    animations: &mut WindowAnimations,
    delay: Duration,
  ) -> Arc<AtomicUsize> {
    let starts = Arc::new(AtomicUsize::new(0));
    let starts_clone = Arc::clone(&starts);

    let mut steps = Calls::default().steps(false);
    steps.delay = delay;
    steps.on_start = Some(Box::new(move || {
      starts_clone.fetch_add(1, Ordering::SeqCst);
    }));

    animations.start(
      WINDOW,
      AnimationKind::Move,
      Duration::from_millis(30),
      AnimationEasing::Linear,
      steps,
    );

    starts
  }

  #[tokio::test]
  async fn calls_on_start_once_delay_ends() {
    let mut animations = WindowAnimations::default();
    let starts = start_delayed(&mut animations, Duration::from_millis(60));

    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert!(animations.is_waiting(WINDOW, AnimationKind::Move));

    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert!(!animations.is_waiting(WINDOW, AnimationKind::Move));
  }

  #[tokio::test]
  async fn calls_on_start_right_away_without_delay() {
    let mut animations = WindowAnimations::default();
    let starts = start_delayed(&mut animations, Duration::ZERO);

    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert!(!animations.is_waiting(WINDOW, AnimationKind::Move));
  }

  #[tokio::test]
  async fn skips_on_start_when_cancelled_while_waiting() {
    let mut animations = WindowAnimations::default();
    let starts = start_delayed(&mut animations, Duration::from_millis(60));

    animations.cancel(WINDOW, AnimationKind::Move);
    tokio::time::sleep(Duration::from_millis(120)).await;

    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert!(!animations.is_waiting(WINDOW, AnimationKind::Move));
  }

  #[test]
  fn progress_is_clamped() {
    let duration = Duration::from_millis(100);

    assert!(super::progress(Duration::ZERO, duration).abs() < 1e-6);
    assert!(
      (super::progress(Duration::from_millis(50), duration) - 0.5).abs()
        < 1e-6
    );
    assert!(
      (super::progress(Duration::from_secs(1), duration) - 1.0).abs()
        < 1e-6
    );
  }

  #[tokio::test]
  async fn start_at_shares_clock_origin() {
    let mut animations = WindowAnimations::default();
    let origin = std::time::Instant::now()
      .checked_sub(Duration::from_millis(50))
      .expect("instant minus 50ms");
    let calls = Calls::default();
    let mut steps = calls.steps(false);
    steps.delay = Duration::from_millis(80);

    animations.start_at(
      WINDOW,
      AnimationKind::Move,
      origin,
      Duration::from_millis(40),
      AnimationEasing::Linear,
      steps,
    );
    let animation = animations
      .running
      .get(&(WINDOW, AnimationKind::Move))
      .expect("running animation");
    assert_eq!(animation.starts_at, origin + Duration::from_millis(80));
    assert_eq!(
      animation.settles_at,
      origin + Duration::from_millis(120) + super::SETTLE_TIME
    );
  }

  #[cfg(target_os = "windows")]
  #[test]
  fn defer_proxy_exit_unfocus_preserves_live_appearance() {
    use wm_platform::Color;

    let mut animations = WindowAnimations::default();
    let focused_border = Color {
      r: 0x8d,
      g: 0xbc,
      b: 0xff,
      a: 0xff,
    };
    let unfocused_border = Color {
      r: 0x3a,
      g: 0x42,
      b: 0x58,
      a: 0xff,
    };
    let appearance =
      std::sync::Arc::new(std::sync::Mutex::new(super::ProxyAppearance {
        thumb_opacity: 252,
        restore_opacity: Some(252),
        border_color: Some(focused_border.clone()),
        restore_border_color: None,
        appearance_overridden: false,
      }));
    let cancelled =
      std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done =
      std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let proxy_released =
      std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let now = std::time::Instant::now();

    animations.running.insert(
      (WINDOW, AnimationKind::Move),
      super::RunningAnimation {
        token: 1,
        steps: None,
        proxy: Some(super::ProxySharedState {
          current_visible: std::sync::Arc::new(std::sync::Mutex::new(
            Rect::from_xy(0, 0, 100, 100),
          )),
          appearance: std::sync::Arc::clone(&appearance),
          is_proxy_move: false,
          is_deferred_cloak_exit: true,
          proxy_active: std::sync::Arc::new(
            std::sync::atomic::AtomicBool::new(false),
          ),
          proxy_released,
          cancelled,
          done,
        }),
        done: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
          false,
        )),
        cancelled: std::sync::Arc::new(
          std::sync::atomic::AtomicBool::new(false),
        ),
        target: None,
        starts_at: now,
        settles_at: now + Duration::from_millis(200),
      },
    );

    assert!(animations.has_deferred_cloak_exit(WINDOW));
    assert!(animations.defer_proxy_exit_unfocus(
      WINDOW,
      Some(247),
      Some(Some(unfocused_border.clone())),
    ));

    let guard = super::lock(&appearance);
    assert_eq!(guard.thumb_opacity, 252, "live overlay stays focused");
    assert_eq!(
      guard.border_color.as_ref().map(|c| (c.r, c.g, c.b, c.a)),
      Some((0x8d, 0xbc, 0xff, 0xff)),
      "live border stays focused"
    );
    assert_eq!(guard.restore_opacity, Some(247));
    assert_eq!(
      guard
        .restore_border_color
        .as_ref()
        .and_then(|c| c.as_ref())
        .map(|c| (c.r, c.g, c.b, c.a)),
      Some((0x3a, 0x42, 0x58, 0xff))
    );
  }
}
