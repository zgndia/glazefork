use wm_common::{
  FocusAnimationEffect, WindowEffectConfig, WindowEffectsConfig,
  WindowFocusAnimationConfig,
};
use wm_platform::{
  Color, NativeWindow, NativeWindowWindowsExt, OpacityValue, WS_EX_LAYERED,
};

use super::{interpolate_color, interpolate_f32, AnimationSteps};

/// Border color that the `glow` effect fades towards when the focused
/// window has no border color configured. Close to the default Windows 11
/// window border.
const NEUTRAL_BORDER: Color = Color {
  r: 64,
  g: 64,
  b: 64,
  a: 255,
};

/// Animation of a window gaining focus, along with which window effects
/// it takes over.
pub struct FocusAnimation {
  pub steps: AnimationSteps,

  /// Whether the animation sets the window's final transparency, in which
  /// case the transparency effect shouldn't be applied separately.
  pub animates_transparency: bool,

  /// Whether the animation sets the window's final border color, in which
  /// case the border effect shouldn't be applied separately.
  pub animates_border: bool,
}

/// Builds the focus animation for a window.
///
/// Returns `None` if none of the configured effects apply to the window.
pub fn focus_animation(
  native: &NativeWindow,
  animation_config: &WindowFocusAnimationConfig,
  effects_config: &WindowEffectsConfig,
) -> Option<FocusAnimation> {
  let fade = animation_config
    .effects
    .contains(&FocusAnimationEffect::Fade)
    .then(|| {
      FadeEffect::new(
        animation_config,
        effects_config,
        native.has_window_style_ex(WS_EX_LAYERED),
      )
    })
    .flatten();

  let glow = animation_config
    .effects
    .contains(&FocusAnimationEffect::Glow)
    .then(|| GlowEffect::new(animation_config, effects_config));

  build_focus_animation(native, fade, glow)
}

/// Builds a symmetric transparency fade animation for focus transitions
/// between `focused_window` and `other_windows` opacities.
pub fn transparency_transition_animation(
  native: &NativeWindow,
  effects_config: &WindowEffectsConfig,
  is_focusing: bool,
  glow_config: Option<&WindowFocusAnimationConfig>,
) -> Option<FocusAnimation> {
  let fade = FadeEffect::for_focus_transition(effects_config, is_focusing);
  let glow = if is_focusing {
    glow_config
      .filter(|c| c.effects.contains(&FocusAnimationEffect::Glow))
      .map(|c| GlowEffect::new(c, effects_config))
  } else {
    None
  };

  build_focus_animation(native, fade, glow)
}

/// Returns the effective opacity (`0.0..=1.0`) for a window effect config.
pub fn effective_transparency_opacity(effect: &WindowEffectConfig) -> f32 {
  if effect.transparency.enabled {
    effect.transparency.opacity.0.clamp(0.0, 1.0)
  } else {
    1.0
  }
}

/// Returns whether focused and unfocused window transparency produce
/// different Win32 alpha values.
pub fn has_transparency_focus_delta(
  effects_config: &WindowEffectsConfig,
) -> bool {
  if !effects_config.focused_window.transparency.enabled
    && !effects_config.other_windows.transparency.enabled
  {
    return false;
  }

  let focused =
    effective_transparency_opacity(&effects_config.focused_window);
  let other =
    effective_transparency_opacity(&effects_config.other_windows);

  OpacityValue(focused).to_alpha() != OpacityValue(other).to_alpha()
}

fn build_focus_animation(
  native: &NativeWindow,
  fade: Option<FadeEffect>,
  glow: Option<GlowEffect>,
) -> Option<FocusAnimation> {
  if fade.is_none() && glow.is_none() {
    return None;
  }

  let animates_transparency = fade.is_some();
  let animates_border = glow.is_some();

  let frame_native = native.clone();
  let frame_fade = fade.clone();
  let frame_glow = glow.clone();
  let native = native.clone();
  let mut last_alpha: Option<u8> = None;
  let mut last_color: Option<(u8, u8, u8, u8)> = None;

  let steps = AnimationSteps {
    frame: Box::new(move |eased| {
      let fade_res = frame_fade.as_ref().map_or(Ok(()), |fade| {
        let opacity = fade.opacity_at(eased);
        let alpha = OpacityValue(opacity).to_alpha();
        if last_alpha == Some(alpha) {
          return Ok(());
        }
        fade.draw_alpha(&frame_native, alpha)?;
        last_alpha = Some(alpha);
        Ok(())
      });

      let glow_res = frame_glow.as_ref().map_or(Ok(()), |glow| {
        let color = glow.color_at(eased);
        let rgba = (color.r, color.g, color.b, color.a);
        if last_color == Some(rgba) {
          return Ok(());
        }
        frame_native.set_border_color(Some(&color))?;
        last_color = Some(rgba);
        Ok(())
      });

      // A single effect can fail without the window being gone (e.g.
      // border colors are unsupported on Windows 10), in which case the
      // other effect keeps animating.
      if let Err(err) = fade_res.and(glow_res) {
        if !frame_native.is_valid() {
          return Err(err);
        }

        tracing::trace!("Failed to draw focus animation frame: {err}");
      }

      Ok(())
    }),
    finish: Box::new(move || {
      if let Some(fade) = &fade {
        if let Err(err) = fade.finish(&native) {
          tracing::debug!("Failed to finish fade animation: {err}");
        }
      }

      if let Some(glow) = &glow {
        if let Err(err) = glow.finish(&native) {
          tracing::debug!("Failed to finish glow animation: {err}");
        }
      }
    }),
    // The window's transparency and border are only set by the animation,
    // so it has to finish even when it's interrupted.
    finish_on_cancel: true,
    target: None,
    delay: std::time::Duration::ZERO,
    on_start: None,
  };

  Some(FocusAnimation {
    steps,
    animates_transparency,
    animates_border,
  })
}

/// Fades the window in to its focused opacity.
#[derive(Clone, Debug, PartialEq)]
struct FadeEffect {
  from: f32,
  to: f32,

  /// Whether to remove the window's layered style once faded in, since no
  /// transparency effect is configured.
  clear_when_done: bool,
}

impl FadeEffect {
  /// Creates the effect, or returns `None` if the window shouldn't fade.
  fn new(
    animation_config: &WindowFocusAnimationConfig,
    effects_config: &WindowEffectsConfig,
    is_layered: bool,
  ) -> Option<Self> {
    let focused_transparency = &effects_config.focused_window.transparency;
    let is_transparency_enabled = focused_transparency.enabled
      || effects_config.other_windows.transparency.enabled;

    // A layered window that the transparency effect doesn't manage does
    // its own layering (e.g. per-pixel alpha), which setting its opacity
    // would break.
    if is_layered && !is_transparency_enabled {
      return None;
    }

    let to = if focused_transparency.enabled {
      focused_transparency.opacity.0.clamp(0.0, 1.0)
    } else {
      1.0
    };

    let from = animation_config.fade_from.0.clamp(0.0, 1.0);

    (from < to).then_some(Self {
      from,
      to,
      clear_when_done: !is_transparency_enabled,
    })
  }

  /// Creates a fade between focused and unfocused transparency opacities.
  fn for_focus_transition(
    effects_config: &WindowEffectsConfig,
    is_focusing: bool,
  ) -> Option<Self> {
    let focused_enabled =
      effects_config.focused_window.transparency.enabled;
    let other_enabled = effects_config.other_windows.transparency.enabled;

    if !focused_enabled && !other_enabled {
      return None;
    }

    let focused =
      effective_transparency_opacity(&effects_config.focused_window);
    let other =
      effective_transparency_opacity(&effects_config.other_windows);

    let (from, to, target_enabled) = if is_focusing {
      (other, focused, focused_enabled)
    } else {
      (focused, other, other_enabled)
    };

    (OpacityValue(from).to_alpha() != OpacityValue(to).to_alpha())
      .then_some(Self {
        from,
        to,
        clear_when_done: !target_enabled,
      })
  }

  /// Computes the clamped opacity at `eased` progress for either fade
  /// direction (`from < to` or `from > to`).
  fn opacity_at(&self, eased: f32) -> f32 {
    let (lo, hi) = if self.from <= self.to {
      (self.from, self.to)
    } else {
      (self.to, self.from)
    };

    interpolate_f32(self.from, self.to, eased).clamp(lo, hi)
  }

  /// Draws a pre-quantized alpha byte.
  #[allow(clippy::unused_self)]
  fn draw_alpha(
    &self,
    native: &NativeWindow,
    alpha: u8,
  ) -> anyhow::Result<()> {
    native.set_transparency(&OpacityValue::from_alpha(alpha))?;
    Ok(())
  }

  /// Sets the window's final opacity.
  fn finish(&self, native: &NativeWindow) -> anyhow::Result<()> {
    if self.clear_when_done {
      native.clear_transparency()?;
    } else {
      native.set_transparency(&OpacityValue(self.to))?;
    }

    Ok(())
  }
}

/// Fades the window's border from a glow color to its focused color.
#[derive(Clone, Debug)]
struct GlowEffect {
  from: Color,

  /// Focused border color, or `None` for the system default.
  to: Option<Color>,
}

impl GlowEffect {
  /// Creates the effect.
  fn new(
    animation_config: &WindowFocusAnimationConfig,
    effects_config: &WindowEffectsConfig,
  ) -> Self {
    let border = &effects_config.focused_window.border;

    Self {
      from: animation_config.glow_color.clone(),
      to: border.enabled.then(|| border.color.clone()),
    }
  }

  /// Computes the border color at `eased` progress.
  fn color_at(&self, eased: f32) -> Color {
    let to = self.to.as_ref().unwrap_or(&NEUTRAL_BORDER);
    interpolate_color(&self.from, to, eased)
  }

  /// Sets the window's final border color.
  fn finish(&self, native: &NativeWindow) -> anyhow::Result<()> {
    native.set_border_color(self.to.as_ref())?;
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use wm_common::{WindowEffectsConfig, WindowFocusAnimationConfig};
  use wm_platform::OpacityValue;

  use super::{has_transparency_focus_delta, FadeEffect};

  fn fade(
    effects: &WindowEffectsConfig,
    is_layered: bool,
  ) -> Option<FadeEffect> {
    FadeEffect::new(
      &WindowFocusAnimationConfig::default(),
      effects,
      is_layered,
    )
  }

  #[test]
  fn fades_to_opaque_and_clears_without_transparency_effect() {
    let effect = fade(&WindowEffectsConfig::default(), false);

    assert_eq!(
      effect,
      Some(FadeEffect {
        from: 0.6,
        to: 1.0,
        clear_when_done: true,
      })
    );
  }

  #[test]
  fn skips_self_layered_windows() {
    assert_eq!(fade(&WindowEffectsConfig::default(), true), None);
  }

  #[test]
  fn fades_to_focused_transparency() {
    let mut effects = WindowEffectsConfig::default();
    effects.focused_window.transparency.enabled = true;
    effects.focused_window.transparency.opacity = OpacityValue(0.9);

    let effect = fade(&effects, true).expect("fade");

    assert!((effect.to - 0.9).abs() < 1e-6);
    assert!(!effect.clear_when_done);
  }

  #[test]
  fn skips_when_already_at_or_below_start_opacity() {
    let mut effects = WindowEffectsConfig::default();
    effects.focused_window.transparency.enabled = true;
    effects.focused_window.transparency.opacity = OpacityValue(0.5);

    assert_eq!(fade(&effects, false), None);
  }

  #[test]
  fn has_transparency_focus_delta_checks_alpha_difference() {
    let mut effects = WindowEffectsConfig::default();
    assert!(!has_transparency_focus_delta(&effects));

    effects.focused_window.transparency.enabled = true;
    effects.focused_window.transparency.opacity = OpacityValue(0.99);
    effects.other_windows.transparency.enabled = true;
    effects.other_windows.transparency.opacity = OpacityValue(0.97);
    assert!(has_transparency_focus_delta(&effects));

    effects.focused_window.transparency.opacity = OpacityValue(0.97);
    assert!(!has_transparency_focus_delta(&effects));
  }

  #[test]
  fn for_focus_transition_builds_symmetric_fade_in_and_out() {
    let mut effects = WindowEffectsConfig::default();
    effects.focused_window.transparency.enabled = true;
    effects.focused_window.transparency.opacity = OpacityValue(0.99);
    effects.other_windows.transparency.enabled = true;
    effects.other_windows.transparency.opacity = OpacityValue(0.97);

    assert_eq!(
      FadeEffect::for_focus_transition(&effects, true),
      Some(FadeEffect {
        from: 0.97,
        to: 0.99,
        clear_when_done: false,
      })
    );
    assert_eq!(
      FadeEffect::for_focus_transition(&effects, false),
      Some(FadeEffect {
        from: 0.99,
        to: 0.97,
        clear_when_done: false,
      })
    );

    effects.other_windows.transparency.enabled = false;
    assert_eq!(
      FadeEffect::for_focus_transition(&effects, false),
      Some(FadeEffect {
        from: 0.99,
        to: 1.0,
        clear_when_done: true,
      })
    );
  }

  #[test]
  fn fade_effect_clamps_opacity_in_both_directions() {
    let fade_in = FadeEffect {
      from: 0.97,
      to: 0.99,
      clear_when_done: false,
    };
    assert!((fade_in.opacity_at(-0.2) - 0.97).abs() < 1e-6);
    assert!((fade_in.opacity_at(0.0) - 0.97).abs() < 1e-6);
    assert!((fade_in.opacity_at(0.5) - 0.98).abs() < 1e-6);
    assert!((fade_in.opacity_at(1.0) - 0.99).abs() < 1e-6);
    assert!((fade_in.opacity_at(1.2) - 0.99).abs() < 1e-6);

    let fade_out = FadeEffect {
      from: 0.99,
      to: 0.97,
      clear_when_done: false,
    };
    assert!((fade_out.opacity_at(-0.2) - 0.99).abs() < 1e-6);
    assert!((fade_out.opacity_at(0.0) - 0.99).abs() < 1e-6);
    assert!((fade_out.opacity_at(0.5) - 0.98).abs() < 1e-6);
    assert!((fade_out.opacity_at(1.0) - 0.97).abs() < 1e-6);
    assert!((fade_out.opacity_at(1.2) - 0.97).abs() < 1e-6);
  }

  #[test]
  fn fade_effect_deduplicates_to_distinct_alpha_bytes() {
    let fade_in = FadeEffect {
      from: 0.97,
      to: 0.99,
      clear_when_done: false,
    };

    let mut distinct = Vec::new();
    for step in 0..=100u8 {
      let eased = f32::from(step) / 100.0;
      let alpha = OpacityValue(fade_in.opacity_at(eased)).to_alpha();
      if distinct.last().copied() != Some(alpha) {
        distinct.push(alpha);
      }
    }

    assert_eq!(distinct.len(), 6);
    assert_eq!(distinct.first().copied(), Some(247));
    assert_eq!(distinct.last().copied(), Some(252));
  }
}
