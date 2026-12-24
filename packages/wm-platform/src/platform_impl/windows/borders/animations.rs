//! Border animations (`Spiral`, `ReverseSpiral`, `Fade`) and per-window
//! animation timer. Adapted from MIT-licensed `luke-you/tacky-borders`.

use std::{
  sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
  },
  thread,
  time::{Duration, Instant},
};

use windows::Win32::{
  Foundation::{HWND, LPARAM, WPARAM},
  Graphics::Direct2D::Common::D2D_RECT_F,
  UI::WindowsAndMessaging::PostMessageW,
};

use super::{
  colors::{matrix_rotation_around, ColorBrush},
  WM_APP_ANIMATE,
};
use crate::{BorderAnimType, BorderAnimationsConfig};

#[derive(Debug)]
pub(crate) struct AnimationTimer {
  stop_flag: Arc<AtomicBool>,
}

impl AnimationTimer {
  pub(crate) fn new(hwnd: HWND, interval_ms: u64) -> Self {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_flag_clone = Arc::clone(&stop_flag);
    let hwnd_isize = hwnd.0;
    let interval = Duration::from_millis(interval_ms.max(4));

    thread::Builder::new()
      .name("glazewm-border-anim".into())
      .spawn(move || {
        let hwnd = HWND(hwnd_isize);
        while !stop_flag_clone.load(Ordering::Relaxed) {
          if unsafe {
            PostMessageW(hwnd, WM_APP_ANIMATE, WPARAM(0), LPARAM(0))
          }
          .is_err()
          {
            break;
          }
          thread::sleep(interval);
        }
      })
      .ok();

    Self { stop_flag }
  }
}

impl Drop for AnimationTimer {
  fn drop(&mut self) {
    self.stop_flag.store(true, Ordering::Relaxed);
  }
}

#[derive(Clone)]
pub(crate) struct AnimParams {
  pub(crate) anim_type: BorderAnimType,
  pub(crate) duration_ms: f32,
  pub(crate) easing_fn: Arc<dyn Fn(f32) -> f32 + Send + Sync>,
}

impl std::fmt::Debug for AnimParams {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("AnimParams")
      .field("anim_type", &self.anim_type)
      .field("duration_ms", &self.duration_ms)
      .finish_non_exhaustive()
  }
}

#[derive(Debug, Default)]
pub(crate) struct BorderAnimations {
  pub(crate) active: Vec<AnimParams>,
  pub(crate) inactive: Vec<AnimParams>,
  pub(crate) timer: Option<AnimationTimer>,
  pub(crate) fps: u32,
  pub(crate) fade_progress: f32,
  pub(crate) spiral_progress: f32,
}

impl BorderAnimations {
  pub(crate) fn from_config(config: &BorderAnimationsConfig) -> Self {
    if !config.enabled {
      return Self::default();
    }

    let convert = |entry: &crate::BorderAnimParamsConfig| {
      let duration_ms = entry.duration.unwrap_or(match entry.anim_type {
        BorderAnimType::Spiral | BorderAnimType::ReverseSpiral => 1800.0,
        BorderAnimType::Fade => 200.0,
      });
      let points = entry.easing.unwrap_or_default().to_points();
      let easing_fn = cubic_bezier(&points).unwrap_or_else(|| {
        tracing::warn!(
          "Invalid border cubic-bezier points {points:?}; falling back to linear"
        );
        cubic_bezier(&[0.0, 0.0, 1.0, 1.0]).expect("linear bezier is valid")
      });

      AnimParams {
        anim_type: entry.anim_type,
        duration_ms: duration_ms.max(1.0),
        easing_fn: Arc::new(easing_fn),
      }
    };

    Self {
      active: config.active.iter().map(convert).collect(),
      inactive: config.inactive.iter().map(convert).collect(),
      timer: None,
      fps: config.fps.max(1),
      fade_progress: 0.0,
      spiral_progress: 0.0,
    }
  }

  pub(crate) fn current(&self, is_active: bool) -> &[AnimParams] {
    if is_active {
      &self.active
    } else {
      &self.inactive
    }
  }

  pub(crate) fn contains_type(
    &self,
    is_active: bool,
    anim_type: BorderAnimType,
  ) -> bool {
    self
      .current(is_active)
      .iter()
      .any(|p| p.anim_type == anim_type)
  }

  pub(crate) fn set_timer_if_needed(
    &mut self,
    border_window: HWND,
    last_anim_time: &mut Option<Instant>,
  ) {
    if self.timer.is_none()
      && (!self.active.is_empty() || !self.inactive.is_empty())
    {
      #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
      )]
      let interval_ms =
        (1000.0 / self.fps.max(1) as f32).round().max(4.0) as u64;
      self.timer = Some(AnimationTimer::new(border_window, interval_ms));
      *last_anim_time = Some(Instant::now());
    }
  }

  pub(crate) fn destroy_timer(&mut self) {
    self.timer = None;
  }

  pub(crate) fn update_fade_progress(&mut self, is_active: bool) {
    self.fade_progress = if is_active { 1.0 } else { 0.0 };
  }

  pub(crate) fn animate_spiral(
    &mut self,
    bounds: &D2D_RECT_F,
    active_color: &ColorBrush,
    inactive_color: &ColorBrush,
    elapsed: &Duration,
    params: &AnimParams,
  ) {
    let direction = if params.anim_type == BorderAnimType::ReverseSpiral {
      -1.0
    } else {
      1.0
    };

    let delta =
      elapsed.as_secs_f32() * 1000.0 / params.duration_ms * direction;
    self.spiral_progress += delta;
    if !(0.0..=1.0).contains(&self.spiral_progress) {
      self.spiral_progress = self.spiral_progress.rem_euclid(1.0);
    }

    let eased = (params.easing_fn)(self.spiral_progress);
    let cx = bounds.left + (bounds.right - bounds.left) / 2.0;
    let cy = bounds.top + (bounds.bottom - bounds.top) / 2.0;
    let transform = matrix_rotation_around(360.0 * eased, cx, cy);

    active_color.set_transform(&transform);
    inactive_color.set_transform(&transform);
  }

  pub(crate) fn animate_fade(
    &mut self,
    is_active: bool,
    active_color: &ColorBrush,
    inactive_color: &ColorBrush,
    elapsed: &Duration,
    params: &AnimParams,
  ) -> Result<(), String> {
    const MAX_NEGATIVE: f32 = -f32::MIN_POSITIVE;
    let prev_active = active_color.get_opacity()?;
    let prev_inactive = inactive_color.get_opacity()?;

    if prev_active == 0.0 || prev_inactive == 0.0 {
      self.fade_progress = if is_active { 0.0 } else { 1.0 };
    }

    let direction = if is_active { 1.0 } else { -1.0 };
    let delta =
      elapsed.as_secs_f32() * 1000.0 / params.duration_ms * direction;
    self.fade_progress += delta;

    if !(0.0..=1.0).contains(&self.fade_progress) {
      let final_opacity = self.fade_progress.clamp(0.0, 1.0);
      active_color.set_opacity(final_opacity)?;
      inactive_color.set_opacity(1.0 - final_opacity)?;
      self.fade_progress = final_opacity;
      return Ok(());
    }

    let eased = (params.easing_fn)(self.fade_progress);
    let diff = f32::min(
      (eased - prev_active).abs(),
      (eased - (1.0 - prev_inactive)).abs(),
    ) * direction;

    let next_active = f32::max(prev_active + diff, MAX_NEGATIVE);
    let next_inactive = f32::max(prev_inactive - diff, MAX_NEGATIVE);

    active_color.set_opacity(next_active)?;
    inactive_color.set_opacity(next_inactive)?;
    Ok(())
  }
}

const SUBDIVISION_PRECISION: f32 = 0.0001;
const SUBDIVISION_MAX_ITERATIONS: u32 = 10;

fn lerp(t: f32, p1: f32, p2: f32) -> f32 {
  p1 + (p2 - p1) * t
}

fn de_casteljau(t: f32, pi: f32, p1: f32, p2: f32, pf: f32) -> f32 {
  let q1 = lerp(t, pi, p1);
  let q2 = lerp(t, p1, p2);
  let q3 = lerp(t, p2, pf);
  let r1 = lerp(t, q1, q2);
  let r2 = lerp(t, q2, q3);
  lerp(t, r1, r2)
}

pub(crate) fn cubic_bezier(
  control_points: &[f32; 4],
) -> Option<impl Fn(f32) -> f32 + Send + Sync + 'static> {
  let [x1, y1, x2, y2] = *control_points;
  if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
    return None;
  }

  Some(move |x: f32| {
    if (x1 - y1).abs() < f32::EPSILON && (x2 - y2).abs() < f32::EPSILON {
      return x;
    }
    if x == 0.0 || (x - 1.0).abs() < f32::EPSILON {
      return x;
    }

    let mut t0 = 0.0;
    let mut t1 = 1.0;
    let mut t = x;
    for _ in 0..SUBDIVISION_MAX_ITERATIONS {
      let x_val = de_casteljau(t, 0.0, x1, x2, 1.0);
      let err = x - x_val;
      if err.abs() < SUBDIVISION_PRECISION {
        break;
      }
      if err > 0.0 {
        t0 = t;
      } else {
        t1 = t;
      }
      t = f32::midpoint(t0, t1);
    }
    de_casteljau(t, 0.0, y1, y2, 1.0)
  })
}
