use serde::{Deserialize, Serialize};

/// Configuration for native Direct2D / DirectComposition window border
/// overlays (inspired by and adapted from MIT-licensed
/// `luke-you/tacky-borders`).
///
/// Defaults reproduce the fork's signature glowing animated gradient
/// border while remaining fully customizable from `config.yaml`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all(serialize = "camelCase"))]
pub struct BordersConfig {
  /// Whether native custom border overlays are enabled.
  pub enabled: bool,

  /// Border stroke thickness in logical pixels (96 DPI).
  pub border_width: f32,

  /// Border offset relative to the window's extended frame bounds
  /// (logical pixels, 96 DPI). Negative values tuck inward.
  pub border_offset: BorderOffsetConfig,

  /// Border corner radius mode.
  pub border_radius: BorderRadiusConfig,

  /// Whether border overlays sit above or below their tracked window.
  pub border_z_order: BorderZOrder,

  /// Hide borders for maximized or borderless windows without native
  /// window edges.
  pub follow_native_border: bool,

  /// Delay (ms) before showing a border for a newly created window.
  #[serde(alias = "init_delay")]
  pub initialize_delay: u64,

  /// Delay (ms) before showing a border after unminimizing a window.
  #[serde(alias = "restore_delay")]
  pub unminimize_delay: u64,

  /// Color or gradient for the focused (active) window border.
  pub active_color: BorderColorConfig,

  /// Color or gradient for unfocused (inactive) window borders.
  pub inactive_color: BorderColorConfig,

  /// Border animation configuration (spiral rotation, focus fade, fps).
  pub animations: BorderAnimationsConfig,

  /// Border post-processing effects (glow, shadow).
  pub effects: BorderEffectsConfig,

  /// Per-window match rules overriding appearance or disabling borders.
  pub window_rules: Vec<BorderWindowRuleConfig>,
}

impl Default for BordersConfig {
  fn default() -> Self {
    Self {
      enabled: true,
      border_width: 2.0,
      border_offset: BorderOffsetConfig::Uniform(-1),
      border_radius: BorderRadiusConfig::Auto,
      border_z_order: BorderZOrder::AboveWindow,
      follow_native_border: true,
      initialize_delay: 80,
      unminimize_delay: 80,
      active_color: BorderColorConfig::Gradient(BorderGradientConfig {
        colors: vec!["#8dbcff".to_string(), "#6a95e8".to_string()],
        direction: BorderGradientDirection::Angle("45deg".to_string()),
      }),
      inactive_color: BorderColorConfig::Gradient(BorderGradientConfig {
        colors: vec!["#3a4258".to_string(), "#2a3042".to_string()],
        direction: BorderGradientDirection::Coordinates(
          BorderGradientCoordinates {
            start: [0.0, 1.0],
            end: [1.0, 0.0],
          },
        ),
      }),
      animations: BorderAnimationsConfig::default(),
      effects: BorderEffectsConfig::default(),
      window_rules: default_border_window_rules(),
    }
  }
}

fn default_border_window_rules() -> Vec<BorderWindowRuleConfig> {
  let disable =
    |kind: BorderRuleMatchKind, name: &str| BorderWindowRuleConfig {
      kind: Some(kind),
      name: Some(name.to_string()),
      enabled: Some(BorderEnableMode::Bool(false)),
      ..Default::default()
    };

  vec![
    disable(BorderRuleMatchKind::Class, "Windows.UI.Core.CoreWindow"),
    disable(BorderRuleMatchKind::Class, "XamlExplorerHostIslandWindow"),
    disable(BorderRuleMatchKind::Process, "tacky-borders"),
    disable(BorderRuleMatchKind::Process, "zefork"),
    disable(BorderRuleMatchKind::Process, "zebar"),
    disable(BorderRuleMatchKind::Process, "glazefork"),
    disable(BorderRuleMatchKind::Process, "glazewm"),
    disable(BorderRuleMatchKind::Process, "TranslucentTB"),
    disable(BorderRuleMatchKind::Process, "PowerToys.PowerLauncher"),
    disable(BorderRuleMatchKind::Process, "PowerToys.Peek.UI"),
    disable(BorderRuleMatchKind::Title, "Command Palette"),
    disable(BorderRuleMatchKind::Title, "komorebi-bar"),
    disable(BorderRuleMatchKind::Title, "keyviz"),
    disable(BorderRuleMatchKind::Title, "Picture-in-Picture"),
    disable(BorderRuleMatchKind::Process, "seelen-ui"),
    disable(BorderRuleMatchKind::Process, "FluentSearch"),
  ]
}

/// Solid color, linear gradient, or theme-aware pair for borders.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub enum BorderColorConfig {
  Solid(String),
  Gradient(BorderGradientConfig),
  ThemeAware(BorderThemeAwareColor),
}

impl Default for BorderColorConfig {
  fn default() -> Self {
    Self::Solid("accent".to_string())
  }
}

/// Light/dark theme-aware border color pair.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BorderThemeAwareColor {
  pub dark: Box<BorderColorConfig>,
  pub light: Box<BorderColorConfig>,
}

/// Linear gradient configuration for borders.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BorderGradientConfig {
  pub colors: Vec<String>,
  pub direction: BorderGradientDirection,
}

/// Gradient axis given as an angle string (e.g. `"45deg"`) or
/// normalized `[start, end]` coordinates.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub enum BorderGradientDirection {
  Angle(String),
  Coordinates(BorderGradientCoordinates),
}

/// Normalized `[0.0..=1.0]` start and end points for linear gradients.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BorderGradientCoordinates {
  pub start: [f32; 2],
  pub end: [f32; 2],
}

/// Uniform or per-side border offset in logical pixels (96 DPI).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum BorderOffsetConfig {
  Uniform(i32),
  PerSide(BorderOffset),
}

impl Default for BorderOffsetConfig {
  fn default() -> Self {
    Self::Uniform(-1)
  }
}

impl BorderOffsetConfig {
  #[must_use]
  #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
  pub fn to_offset(self, dpi: u32) -> BorderOffset {
    let scale = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
    match self {
      Self::Uniform(v) => {
        let s = scale(v);
        BorderOffset {
          top: s,
          left: s,
          right: s,
          bottom: s,
        }
      }
      Self::PerSide(o) => BorderOffset {
        top: scale(o.top),
        left: scale(o.left),
        right: scale(o.right),
        bottom: scale(o.bottom),
      },
    }
  }
}

/// Per-side pixel offset.
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize,
)]
#[serde(default)]
pub struct BorderOffset {
  pub top: i32,
  pub left: i32,
  pub right: i32,
  pub bottom: i32,
}

/// Border corner radius mode (accepts `PascalCase` or `snake_case`, or a
/// numeric radius in logical pixels).
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize,
)]
pub enum BorderRadiusConfig {
  #[default]
  #[serde(alias = "auto")]
  Auto,
  #[serde(alias = "square")]
  Square,
  #[serde(alias = "round")]
  Round,
  #[serde(alias = "round_small")]
  RoundSmall,
  #[serde(untagged)]
  Custom(f32),
}

/// Border overlay z-order relative to its tracked window.
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize,
)]
pub enum BorderZOrder {
  #[default]
  #[serde(alias = "above_window")]
  AboveWindow,
  #[serde(alias = "below_window")]
  BelowWindow,
}

/// Border animation settings.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct BorderAnimationsConfig {
  pub active: Vec<BorderAnimParamsConfig>,
  pub inactive: Vec<BorderAnimParamsConfig>,
  pub fps: u32,
  pub enabled: bool,
}

impl Default for BorderAnimationsConfig {
  fn default() -> Self {
    Self {
      active: vec![
        BorderAnimParamsConfig {
          anim_type: BorderAnimType::ReverseSpiral,
          duration: Some(4000.0),
          easing: Some(BorderAnimEasing::Linear),
        },
        BorderAnimParamsConfig {
          anim_type: BorderAnimType::Fade,
          duration: Some(220.0),
          easing: Some(BorderAnimEasing::EaseInOutQuad),
        },
      ],
      inactive: vec![BorderAnimParamsConfig {
        anim_type: BorderAnimType::Fade,
        duration: Some(220.0),
        easing: Some(BorderAnimEasing::EaseInOutQuad),
      }],
      fps: 60,
      enabled: true,
    }
  }
}

/// Parameters for a single border animation entry.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BorderAnimParamsConfig {
  #[serde(rename = "type")]
  pub anim_type: BorderAnimType,
  pub duration: Option<f32>,
  pub easing: Option<BorderAnimEasing>,
}

/// Supported border animation types.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum BorderAnimType {
  #[serde(alias = "spiral")]
  Spiral,
  #[serde(alias = "reverse_spiral")]
  ReverseSpiral,
  #[serde(alias = "fade")]
  Fade,
}

/// Easing curves for border animations.
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize,
)]
pub enum BorderAnimEasing {
  #[default]
  #[serde(alias = "linear")]
  Linear,

  #[serde(alias = "ease_in")]
  EaseIn,
  #[serde(alias = "ease_in_sine")]
  EaseInSine,
  #[serde(alias = "ease_in_quad")]
  EaseInQuad,
  #[serde(alias = "ease_in_cubic")]
  EaseInCubic,
  #[serde(alias = "ease_in_quart")]
  EaseInQuart,
  #[serde(alias = "ease_in_quint")]
  EaseInQuint,
  #[serde(alias = "ease_in_expo")]
  EaseInExpo,
  #[serde(alias = "ease_in_circ")]
  EaseInCirc,
  #[serde(alias = "ease_in_back")]
  EaseInBack,

  #[serde(alias = "ease_out")]
  EaseOut,
  #[serde(alias = "ease_out_sine")]
  EaseOutSine,
  #[serde(alias = "ease_out_quad")]
  EaseOutQuad,
  #[serde(alias = "ease_out_cubic")]
  EaseOutCubic,
  #[serde(alias = "ease_out_quart")]
  EaseOutQuart,
  #[serde(alias = "ease_out_quint")]
  EaseOutQuint,
  #[serde(alias = "ease_out_expo")]
  EaseOutExpo,
  #[serde(alias = "ease_out_circ")]
  EaseOutCirc,
  #[serde(alias = "ease_out_back")]
  EaseOutBack,

  #[serde(alias = "ease_in_out")]
  EaseInOut,
  #[serde(alias = "ease_in_out_sine")]
  EaseInOutSine,
  #[serde(alias = "ease_in_out_quad")]
  EaseInOutQuad,
  #[serde(alias = "ease_in_out_cubic")]
  EaseInOutCubic,
  #[serde(alias = "ease_in_out_quart")]
  EaseInOutQuart,
  #[serde(alias = "ease_in_out_quint")]
  EaseInOutQuint,
  #[serde(alias = "ease_in_out_expo")]
  EaseInOutExpo,
  #[serde(alias = "ease_in_out_circ")]
  EaseInOutCirc,
  #[serde(alias = "ease_in_out_back")]
  EaseInOutBack,

  #[serde(untagged)]
  CubicBezier([f32; 4]),
}

impl BorderAnimEasing {
  #[must_use]
  pub fn to_points(self) -> [f32; 4] {
    match self {
      Self::Linear => [0.0, 0.0, 1.0, 1.0],
      Self::EaseIn => [0.42, 0.0, 1.0, 1.0],
      Self::EaseInSine => [0.12, 0.0, 0.39, 0.0],
      Self::EaseInQuad => [0.11, 0.0, 0.5, 0.0],
      Self::EaseInCubic => [0.32, 0.0, 0.67, 0.0],
      Self::EaseInQuart => [0.5, 0.0, 0.75, 0.0],
      Self::EaseInQuint => [0.64, 0.0, 0.78, 0.0],
      Self::EaseInExpo => [0.7, 0.0, 0.84, 0.0],
      Self::EaseInCirc => [0.55, 0.0, 1.0, 0.45],
      Self::EaseInBack => [0.36, 0.0, 0.66, -0.56],
      Self::EaseOut => [0.0, 0.0, 0.58, 1.0],
      Self::EaseOutSine => [0.61, 1.0, 0.88, 1.0],
      Self::EaseOutQuad => [0.5, 1.0, 0.89, 1.0],
      Self::EaseOutCubic => [0.33, 1.0, 0.68, 1.0],
      Self::EaseOutQuart => [0.25, 1.0, 0.5, 1.0],
      Self::EaseOutQuint => [0.22, 1.0, 0.36, 1.0],
      Self::EaseOutExpo => [0.16, 1.0, 0.3, 1.0],
      Self::EaseOutCirc => [0.0, 0.55, 0.45, 1.0],
      Self::EaseOutBack => [0.34, 1.56, 0.64, 1.0],
      Self::EaseInOut => [0.42, 0.0, 0.58, 1.0],
      Self::EaseInOutSine => [0.37, 0.0, 0.63, 1.0],
      Self::EaseInOutQuad => [0.45, 0.0, 0.55, 1.0],
      Self::EaseInOutCubic => [0.65, 0.0, 0.35, 1.0],
      Self::EaseInOutQuart => [0.76, 0.0, 0.24, 1.0],
      Self::EaseInOutQuint => [0.83, 0.0, 0.17, 1.0],
      Self::EaseInOutExpo => [0.87, 0.0, 0.13, 1.0],
      Self::EaseInOutCirc => [0.85, 0.0, 0.15, 1.0],
      Self::EaseInOutBack => [0.68, -0.6, 0.32, 1.6],
      Self::CubicBezier(points) => points,
    }
  }
}

/// Border glow/shadow effect settings.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct BorderEffectsConfig {
  pub active: Vec<BorderEffectParamsConfig>,
  pub inactive: Vec<BorderEffectParamsConfig>,
  pub enabled: bool,
}

impl Default for BorderEffectsConfig {
  fn default() -> Self {
    Self {
      active: vec![
        BorderEffectParamsConfig {
          effect_type: BorderEffectType::Glow,
          std_dev: 4.0,
          spread: 0.0,
          opacity: 0.35,
          translation: BorderTranslation::default(),
        },
        BorderEffectParamsConfig {
          effect_type: BorderEffectType::Shadow,
          std_dev: 2.0,
          spread: 0.0,
          opacity: 0.2,
          translation: BorderTranslation { x: 0.0, y: 2.0 },
        },
      ],
      inactive: Vec::new(),
      enabled: true,
    }
  }
}

fn default_effect_blur() -> f32 {
  8.0
}

fn default_effect_opacity() -> f32 {
  1.0
}

/// Parameters for a single glow or shadow effect.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BorderEffectParamsConfig {
  #[serde(rename = "type")]
  pub effect_type: BorderEffectType,
  #[serde(
    alias = "blur",
    alias = "radius",
    default = "default_effect_blur"
  )]
  pub std_dev: f32,
  #[serde(default)]
  pub spread: f32,
  #[serde(default = "default_effect_opacity")]
  pub opacity: f32,
  #[serde(default)]
  pub translation: BorderTranslation,
}

/// Supported border post-processing effects.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum BorderEffectType {
  #[serde(alias = "glow")]
  Glow,
  #[serde(alias = "shadow")]
  Shadow,
}

/// 2D offset for glow/shadow effects (logical pixels, 96 DPI).
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize,
)]
#[serde(default)]
pub struct BorderTranslation {
  pub x: f32,
  pub y: f32,
}

/// Per-window rule overriding native border properties or visibility.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct BorderWindowRuleConfig {
  #[serde(rename = "match")]
  pub kind: Option<BorderRuleMatchKind>,
  pub name: Option<String>,
  pub strategy: Option<BorderRuleMatchStrategy>,
  pub border_width: Option<f32>,
  pub border_offset: Option<BorderOffsetConfig>,
  pub border_radius: Option<BorderRadiusConfig>,
  pub border_z_order: Option<BorderZOrder>,
  pub follow_native_border: Option<bool>,
  pub active_color: Option<BorderColorConfig>,
  pub inactive_color: Option<BorderColorConfig>,
  pub animations: Option<BorderAnimationsConfig>,
  pub effects: Option<BorderEffectsConfig>,
  #[serde(alias = "init_delay")]
  pub initialize_delay: Option<u64>,
  #[serde(alias = "restore_delay")]
  pub unminimize_delay: Option<u64>,
  pub enabled: Option<BorderEnableMode>,
}

/// Window attribute matched by a [`BorderWindowRuleConfig`].
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum BorderRuleMatchKind {
  #[serde(alias = "title")]
  Title,
  #[serde(alias = "class")]
  Class,
  #[serde(alias = "process")]
  Process,
}

/// String match strategy for a [`BorderWindowRuleConfig`].
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize,
)]
pub enum BorderRuleMatchStrategy {
  #[default]
  #[serde(alias = "equals")]
  Equals,
  #[serde(alias = "contains")]
  Contains,
  #[serde(alias = "regex")]
  Regex,
}

/// Whether a window rule forces borders on, off, or uses style heuristics.
#[derive(
  Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize,
)]
pub enum BorderEnableMode {
  #[default]
  #[serde(alias = "auto")]
  Auto,
  #[serde(untagged)]
  Bool(bool),
}
