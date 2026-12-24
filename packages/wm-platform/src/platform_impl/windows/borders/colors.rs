//! Color parsing, Windows accent/theme lookup, and Direct2D brush
//! helpers for native borders. Adapted from MIT-licensed
//! `luke-you/tacky-borders`.

use std::f64::consts::PI;

use windows::{
  core::{w, ComInterface},
  Foundation::Numerics::Matrix3x2,
  Win32::{
    Graphics::Direct2D::{
      Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F},
      ID2D1Brush, ID2D1LinearGradientBrush, ID2D1RenderTarget,
      ID2D1SolidColorBrush, D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP,
      D2D1_GAMMA_2_2, D2D1_GRADIENT_STOP,
      D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    },
    System::Registry::{
      RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    },
  },
};

use crate::{
  BorderColorConfig, BorderGradientCoordinates, BorderGradientDirection,
};

pub(crate) fn matrix_identity() -> Matrix3x2 {
  Matrix3x2 {
    M11: 1.0,
    M12: 0.0,
    M21: 0.0,
    M22: 1.0,
    M31: 0.0,
    M32: 0.0,
  }
}

pub(crate) fn matrix_translation(tx: f32, ty: f32) -> Matrix3x2 {
  Matrix3x2 {
    M11: 1.0,
    M12: 0.0,
    M21: 0.0,
    M22: 1.0,
    M31: tx,
    M32: ty,
  }
}

pub(crate) fn matrix_rotation_around(
  degrees: f32,
  cx: f32,
  cy: f32,
) -> Matrix3x2 {
  let rad = degrees.to_radians();
  let (sin, cos) = rad.sin_cos();
  Matrix3x2 {
    M11: cos,
    M12: sin,
    M21: -sin,
    M22: cos,
    M31: cx - cx * cos + cy * sin,
    M32: cy - cx * sin - cy * cos,
  }
}

#[derive(Clone, Debug)]
pub(crate) enum ColorBrush {
  Solid(SolidBrush),
  Gradient(GradientBrush),
}

impl Default for ColorBrush {
  fn default() -> Self {
    Self::Solid(SolidBrush {
      color: D2D1_COLOR_F::default(),
      brush: None,
    })
  }
}

#[derive(Clone, Debug)]
pub(crate) struct SolidBrush {
  color: D2D1_COLOR_F,
  brush: Option<ID2D1SolidColorBrush>,
}

#[derive(Clone, Debug)]
pub(crate) struct GradientBrush {
  gradient_stops: Vec<D2D1_GRADIENT_STOP>,
  direction: BorderGradientCoordinates,
  brush: Option<ID2D1LinearGradientBrush>,
}

pub(crate) fn color_brush_from_config(
  config: &BorderColorConfig,
  is_active: bool,
) -> ColorBrush {
  match config {
    BorderColorConfig::ThemeAware(pair) => {
      let chosen = if is_light_theme() {
        &pair.light
      } else {
        &pair.dark
      };
      color_brush_from_config(chosen, is_active)
    }
    BorderColorConfig::Solid(value) => {
      let color = if value == "accent" {
        get_accent_color(is_active)
      } else {
        color_from_hex(value)
      };
      ColorBrush::Solid(SolidBrush { color, brush: None })
    }
    BorderColorConfig::Gradient(grad) => {
      if grad.colors.is_empty() {
        return ColorBrush::default();
      }

      #[allow(clippy::cast_precision_loss)]
      let denom = (grad.colors.len().saturating_sub(1)).max(1) as f32;
      let gradient_stops = grad
        .colors
        .iter()
        .enumerate()
        .map(|(i, color)| {
          #[allow(clippy::cast_precision_loss)]
          let position = if grad.colors.len() == 1 {
            0.0
          } else {
            i as f32 / denom
          };
          D2D1_GRADIENT_STOP {
            position,
            color: if color == "accent" {
              get_accent_color(is_active)
            } else {
              color_from_hex(color)
            },
          }
        })
        .collect();

      let direction = match &grad.direction {
        BorderGradientDirection::Angle(angle) => {
          let Some(dir) = angle_to_coordinates(angle) else {
            tracing::warn!("Invalid border gradient angle: {angle}");
            return ColorBrush::default();
          };
          dir
        }
        BorderGradientDirection::Coordinates(coords) => coords.clone(),
      };

      ColorBrush::Gradient(GradientBrush {
        gradient_stops,
        direction,
        brush: None,
      })
    }
  }
}

pub(crate) fn angle_to_coordinates(
  angle: &str,
) -> Option<BorderGradientCoordinates> {
  let degree = angle.strip_suffix("deg")?.trim().parse::<f32>().ok()?;
  let rad = f64::from(degree) * PI / 180.0;
  // Flip Y because Direct2D origin is top-left while CSS/deg expects
  // bottom-left.
  let (x_raw, y_raw) = (rad.cos(), -rad.sin());
  let max_component = f64::max(x_raw.abs(), y_raw.abs());
  if max_component == 0.0 {
    return None;
  }
  let scalar = (1.0 / max_component) * 0.5;
  let (dx, dy) = (x_raw * scalar, y_raw * scalar);

  #[allow(clippy::cast_possible_truncation)]
  Some(BorderGradientCoordinates {
    start: [(0.5 - dx) as f32, (0.5 - dy) as f32],
    end: [(0.5 + dx) as f32, (0.5 + dy) as f32],
  })
}

impl ColorBrush {
  pub(crate) fn init_brush(
    &mut self,
    renderer: &ID2D1RenderTarget,
    bounds: &D2D_RECT_F,
    brush_properties: &D2D1_BRUSH_PROPERTIES,
  ) -> Result<(), String> {
    match self {
      Self::Solid(solid) => unsafe {
        let brush = renderer
          .CreateSolidColorBrush(
            &raw const solid.color,
            Some(&raw const *brush_properties),
          )
          .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))?;
        solid.brush = Some(brush);
      },
      Self::Gradient(gradient) => unsafe {
        let props = gradient.linear_gradient_properties(bounds);
        let stops = renderer
          .CreateGradientStopCollection(
            &gradient.gradient_stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
          )
          .map_err(|e| {
            format!("CreateGradientStopCollection failed: {e}")
          })?;
        let brush = renderer
          .CreateLinearGradientBrush(
            &raw const props,
            Some(&raw const *brush_properties),
            &stops,
          )
          .map_err(|e| format!("CreateLinearGradientBrush failed: {e}"))?;
        gradient.brush = Some(brush);
      },
    }
    Ok(())
  }

  pub(crate) fn get_brush(&self) -> Option<ID2D1Brush> {
    match self {
      Self::Solid(solid) => solid
        .brush
        .as_ref()
        .and_then(|b| b.cast::<ID2D1Brush>().ok()),
      Self::Gradient(gradient) => gradient
        .brush
        .as_ref()
        .and_then(|b| b.cast::<ID2D1Brush>().ok()),
    }
  }

  pub(crate) fn take_brush(&mut self) -> Option<ID2D1Brush> {
    match self {
      Self::Solid(solid) => {
        solid.brush.take().and_then(|b| b.cast::<ID2D1Brush>().ok())
      }
      Self::Gradient(gradient) => gradient
        .brush
        .take()
        .and_then(|b| b.cast::<ID2D1Brush>().ok()),
    }
  }

  pub(crate) fn set_opacity(&self, opacity: f32) -> Result<(), String> {
    match self {
      Self::Solid(solid) => {
        let brush = solid
          .brush
          .as_ref()
          .ok_or_else(|| "solid brush not initialized".to_string())?;
        unsafe { brush.SetOpacity(opacity) };
      }
      Self::Gradient(gradient) => {
        let brush = gradient
          .brush
          .as_ref()
          .ok_or_else(|| "gradient brush not initialized".to_string())?;
        unsafe { brush.SetOpacity(opacity) };
      }
    }
    Ok(())
  }

  pub(crate) fn get_opacity(&self) -> Result<f32, String> {
    match self {
      Self::Solid(solid) => {
        let brush = solid
          .brush
          .as_ref()
          .ok_or_else(|| "solid brush not initialized".to_string())?;
        Ok(unsafe { brush.GetOpacity() })
      }
      Self::Gradient(gradient) => {
        let brush = gradient
          .brush
          .as_ref()
          .ok_or_else(|| "gradient brush not initialized".to_string())?;
        Ok(unsafe { brush.GetOpacity() })
      }
    }
  }

  pub(crate) fn set_transform(&self, transform: &Matrix3x2) {
    match self {
      Self::Solid(solid) => {
        if let Some(brush) = &solid.brush {
          unsafe { brush.SetTransform(transform) };
        }
      }
      Self::Gradient(gradient) => {
        if let Some(brush) = &gradient.brush {
          unsafe { brush.SetTransform(transform) };
        }
      }
    }
  }
}

impl GradientBrush {
  fn linear_gradient_properties(
    &self,
    bounds: &D2D_RECT_F,
  ) -> D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;

    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
      startPoint: D2D_POINT_2F {
        x: bounds.left + self.direction.start[0] * width,
        y: bounds.top + self.direction.start[1] * height,
      },
      endPoint: D2D_POINT_2F {
        x: bounds.left + self.direction.end[0] * width,
        y: bounds.top + self.direction.end[1] * height,
      },
    }
  }

  pub(crate) fn update_start_end_points(&self, bounds: &D2D_RECT_F) {
    let props = self.linear_gradient_properties(bounds);
    if let Some(brush) = &self.brush {
      unsafe {
        brush.SetStartPoint(props.startPoint);
        brush.SetEndPoint(props.endPoint);
      }
    }
  }
}

fn read_hkcu_dword(
  subkey: windows::core::PCWSTR,
  value: windows::core::PCWSTR,
) -> Option<u32> {
  let mut data: u32 = 0;
  #[allow(clippy::cast_possible_truncation)]
  let mut size = std::mem::size_of::<u32>() as u32;
  let status = unsafe {
    RegGetValueW(
      HKEY_CURRENT_USER,
      subkey,
      value,
      RRF_RT_REG_DWORD,
      None,
      Some((&raw mut data).cast()),
      Some(&raw mut size),
    )
  };
  status.is_ok().then_some(data)
}

pub(crate) fn is_light_theme() -> bool {
  read_hkcu_dword(
    w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
    w!("SystemUsesLightTheme"),
  )
  .unwrap_or(0)
    == 1
}

fn get_accent_color(is_active: bool) -> D2D1_COLOR_F {
  let raw = read_hkcu_dword(
    w!(r"SOFTWARE\Microsoft\Windows\DWM"),
    w!("AccentColor"),
  )
  .map_or_else(D2D1_COLOR_F::default, |val| {
    // 0xAABBGGRR order.
    #[allow(clippy::cast_precision_loss)]
    let (b, g, r) = (
      ((val & 0x00FF_0000) >> 16) as f32 / 255.0,
      ((val & 0x0000_FF00) >> 8) as f32 / 255.0,
      (val & 0x0000_00FF) as f32 / 255.0,
    );
    D2D1_COLOR_F { r, g, b, a: 1.0 }
  });

  if is_active {
    raw
  } else {
    let avg = (raw.r + raw.g + raw.b) / 3.0;
    D2D1_COLOR_F {
      r: avg / 1.5 + raw.r / 10.0,
      g: avg / 1.5 + raw.g / 10.0,
      b: avg / 1.5 + raw.b / 10.0,
      a: 1.0,
    }
  }
}

pub(crate) fn color_from_hex(hex: &str) -> D2D1_COLOR_F {
  let s = hex.strip_prefix('#').unwrap_or(hex);
  parse_hex(s).unwrap_or_else(|| {
    tracing::warn!("Invalid border hex color: {hex}");
    D2D1_COLOR_F::default()
  })
}

pub(crate) fn parse_hex(s: &str) -> Option<D2D1_COLOR_F> {
  if !matches!(s.len(), 3 | 4 | 6 | 8)
    || !s.bytes().all(|b| b.is_ascii_hexdigit())
  {
    return None;
  }

  let parse_digit = |slice: &str, single: bool| -> Option<f32> {
    let val = u8::from_str_radix(slice, 16).ok()?;
    let scaled = if single { (val << 4) | val } else { val };
    Some(f32::from(scaled) / 255.0)
  };

  match s.len() {
    3 | 4 => Some(D2D1_COLOR_F {
      r: parse_digit(&s[0..1], true)?,
      g: parse_digit(&s[1..2], true)?,
      b: parse_digit(&s[2..3], true)?,
      a: if s.len() == 4 {
        parse_digit(&s[3..4], true)?
      } else {
        1.0
      },
    }),
    6 | 8 => Some(D2D1_COLOR_F {
      r: parse_digit(&s[0..2], false)?,
      g: parse_digit(&s[2..4], false)?,
      b: parse_digit(&s[4..6], false)?,
      a: if s.len() == 8 {
        parse_digit(&s[6..8], false)?
      } else {
        1.0
      },
    }),
    _ => None,
  }
}
