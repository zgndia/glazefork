//! Direct2D post-processing effects (`Glow`, `Shadow`) recorded into
//! command lists with an inverse inner mask so effects bloom strictly
//! outside the window frame. Adapted from MIT-licensed
//! `luke-you/tacky-borders`.

use std::slice;

use windows::Win32::Graphics::Direct2D::{
  CLSID_D2D12DAffineTransform, CLSID_D2D1ColorMatrix, CLSID_D2D1Composite,
  CLSID_D2D1GaussianBlur, CLSID_D2D1Morphology, CLSID_D2D1Opacity,
  Common::{
    D2D1_COMPOSITE_MODE_DESTINATION_OUT, D2D1_COMPOSITE_MODE_SOURCE_OVER,
  },
  ID2D1CommandList, ID2D1Effect,
  D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX,
  D2D1_COLORMATRIX_PROP_COLOR_MATRIX,
  D2D1_DIRECTIONALBLUR_OPTIMIZATION_SPEED,
  D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION,
  D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
  D2D1_INTERPOLATION_MODE_LINEAR, D2D1_MORPHOLOGY_MODE_DILATE,
  D2D1_MORPHOLOGY_PROP_HEIGHT, D2D1_MORPHOLOGY_PROP_MODE,
  D2D1_MORPHOLOGY_PROP_WIDTH, D2D1_OPACITY_PROP_OPACITY,
  D2D1_PROPERTY_TYPE_ENUM, D2D1_PROPERTY_TYPE_FLOAT,
  D2D1_PROPERTY_TYPE_MATRIX_3X2, D2D1_PROPERTY_TYPE_MATRIX_5X4,
  D2D1_PROPERTY_TYPE_UINT32,
};

use super::{colors::matrix_translation, drawer::V2RenderBackend};
use crate::{
  BorderEffectParamsConfig, BorderEffectType, BorderEffectsConfig,
  BorderTranslation,
};

#[derive(Clone, Debug)]
pub(crate) struct EffectParams {
  pub(crate) effect_type: BorderEffectType,
  pub(crate) std_dev: f32,
  pub(crate) spread: f32,
  pub(crate) opacity: f32,
  pub(crate) translation: BorderTranslation,
}

impl EffectParams {
  pub(crate) fn from_config(
    config: &BorderEffectParamsConfig,
    dpi: u32,
  ) -> Self {
    const BASE_DPI: f32 = 96.0;
    #[allow(clippy::cast_precision_loss)]
    let scale = dpi as f32 / BASE_DPI;

    Self {
      effect_type: config.effect_type,
      std_dev: config.std_dev * scale,
      spread: config.spread * scale,
      opacity: config.opacity,
      translation: BorderTranslation {
        x: config.translation.x * scale,
        y: config.translation.y * scale,
      },
    }
  }

  #[allow(clippy::cast_possible_truncation)]
  pub(crate) fn required_padding(&self) -> i32 {
    let max_translation =
      f32::max(self.translation.x.abs(), self.translation.y.abs());
    ((self.std_dev * 3.0) + self.spread + max_translation).ceil() as i32
  }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BorderEffects {
  pub(crate) active: Vec<EffectParams>,
  pub(crate) inactive: Vec<EffectParams>,
  active_command_list: Option<ID2D1CommandList>,
  inactive_command_list: Option<ID2D1CommandList>,
}

impl BorderEffects {
  pub(crate) fn from_config(
    config: &BorderEffectsConfig,
    dpi: u32,
  ) -> Self {
    if !config.enabled {
      return Self::default();
    }

    Self {
      active: config
        .active
        .iter()
        .map(|p| EffectParams::from_config(p, dpi))
        .collect(),
      inactive: config
        .inactive
        .iter()
        .map(|p| EffectParams::from_config(p, dpi))
        .collect(),
      active_command_list: None,
      inactive_command_list: None,
    }
  }

  pub(crate) fn is_enabled(&self) -> bool {
    !self.active.is_empty() || !self.inactive.is_empty()
  }

  pub(crate) fn should_apply(&self, is_active: bool) -> bool {
    if is_active {
      !self.active.is_empty()
    } else {
      !self.inactive.is_empty()
    }
  }

  pub(crate) fn max_padding(&self) -> i32 {
    let active = self
      .active
      .iter()
      .map(EffectParams::required_padding)
      .max()
      .unwrap_or(0);
    let inactive = self
      .inactive
      .iter()
      .map(EffectParams::required_padding)
      .max()
      .unwrap_or(0);
    i32::max(active, inactive)
  }

  pub(crate) fn init_command_lists(
    &mut self,
    backend: &V2RenderBackend,
  ) -> Result<(), String> {
    if !self.is_enabled() {
      self.active_command_list = None;
      self.inactive_command_list = None;
      return Ok(());
    }

    let border_bitmap = backend
      .border_bitmap
      .as_ref()
      .ok_or_else(|| "missing border_bitmap".to_string())?;
    let mask_bitmap = backend
      .mask_bitmap
      .as_ref()
      .ok_or_else(|| "missing mask_bitmap".to_string())?;

    self.active_command_list = Some(build_command_list(
      backend,
      border_bitmap,
      mask_bitmap,
      &self.active,
    )?);
    self.inactive_command_list = Some(build_command_list(
      backend,
      border_bitmap,
      mask_bitmap,
      &self.inactive,
    )?);
    Ok(())
  }

  pub(crate) fn command_list(
    &self,
    is_active: bool,
  ) -> Result<&ID2D1CommandList, String> {
    let list = if is_active {
      self.active_command_list.as_ref()
    } else {
      self.inactive_command_list.as_ref()
    };
    list.ok_or_else(|| "command list not initialized".to_string())
  }

  pub(crate) fn clear_command_lists(&mut self) {
    self.active_command_list = None;
    self.inactive_command_list = None;
  }
}

#[allow(clippy::too_many_lines)]
fn build_command_list(
  backend: &V2RenderBackend,
  border_bitmap: &windows::Win32::Graphics::Direct2D::ID2D1Bitmap1,
  mask_bitmap: &windows::Win32::Graphics::Direct2D::ID2D1Bitmap1,
  params_list: &[EffectParams],
) -> Result<ID2D1CommandList, String> {
  let ctx = &backend.d2d_context;

  unsafe {
    let command_list = ctx
      .CreateCommandList()
      .map_err(|e| format!("CreateCommandList failed: {e}"))?;
    ctx.SetTarget(&command_list);

    let mut effect_nodes: Vec<ID2D1Effect> = Vec::new();

    for params in params_list {
      let base_effect = match params.effect_type {
        BorderEffectType::Glow => {
          let blur = ctx
            .CreateEffect(&CLSID_D2D1GaussianBlur)
            .map_err(|e| format!("CreateEffect(GaussianBlur): {e}"))?;

          if params.spread > 0.0 {
            let morph = create_dilate(ctx, border_bitmap, params.spread)?;
            let out = morph
              .GetOutput()
              .map_err(|e| format!("morphology.GetOutput: {e}"))?;
            blur.SetInput(0, &out, false);
          } else {
            blur.SetInput(0, border_bitmap, false);
          }

          set_blur_props(&blur, params.std_dev)?;
          blur
        }
        BorderEffectType::Shadow => {
          let color_matrix = ctx
            .CreateEffect(&CLSID_D2D1ColorMatrix)
            .map_err(|e| format!("CreateEffect(ColorMatrix): {e}"))?;

          #[rustfmt::skip]
          let black_matrix: [f32; 20] = [
            0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
            0.0, 0.0, 0.0, 0.0,
          ];
          let matrix_bytes: &[u8] = slice::from_raw_parts(
            black_matrix.as_ptr().cast::<u8>(),
            std::mem::size_of::<[f32; 20]>(),
          );
          color_matrix
            .SetValue(
              D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
              D2D1_PROPERTY_TYPE_MATRIX_5X4,
              matrix_bytes,
            )
            .map_err(|e| format!("color_matrix.SetValue: {e}"))?;

          if params.spread > 0.0 {
            let morph = create_dilate(ctx, border_bitmap, params.spread)?;
            let out = morph
              .GetOutput()
              .map_err(|e| format!("morphology.GetOutput: {e}"))?;
            color_matrix.SetInput(0, &out, false);
          } else {
            color_matrix.SetInput(0, border_bitmap, false);
          }

          let blur = ctx
            .CreateEffect(&CLSID_D2D1GaussianBlur)
            .map_err(|e| format!("CreateEffect(GaussianBlur): {e}"))?;
          let out = color_matrix
            .GetOutput()
            .map_err(|e| format!("color_matrix.GetOutput: {e}"))?;
          blur.SetInput(0, &out, false);
          set_blur_props(&blur, params.std_dev)?;
          blur
        }
      };

      let opacity_fx = ctx
        .CreateEffect(&CLSID_D2D1Opacity)
        .map_err(|e| format!("CreateEffect(Opacity): {e}"))?;
      let base_out = base_effect
        .GetOutput()
        .map_err(|e| format!("base_effect.GetOutput: {e}"))?;
      opacity_fx.SetInput(0, &base_out, false);
      opacity_fx
        .SetValue(
          D2D1_OPACITY_PROP_OPACITY.0 as u32,
          D2D1_PROPERTY_TYPE_FLOAT,
          &params.opacity.to_le_bytes(),
        )
        .map_err(|e| format!("opacity.SetValue: {e}"))?;

      let transform_fx = ctx
        .CreateEffect(&CLSID_D2D12DAffineTransform)
        .map_err(|e| format!("CreateEffect(AffineTransform): {e}"))?;
      let op_out = opacity_fx
        .GetOutput()
        .map_err(|e| format!("opacity_fx.GetOutput: {e}"))?;
      transform_fx.SetInput(0, &op_out, false);
      let mat =
        matrix_translation(params.translation.x, params.translation.y);
      let mat_bytes: &[u8] = slice::from_raw_parts(
        std::ptr::from_ref(&mat).cast::<u8>(),
        std::mem::size_of_val(&mat),
      );
      transform_fx
        .SetValue(
          D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
          D2D1_PROPERTY_TYPE_MATRIX_3X2,
          mat_bytes,
        )
        .map_err(|e| format!("transform.SetValue: {e}"))?;

      effect_nodes.push(transform_fx);
    }

    let composite = ctx
      .CreateEffect(&CLSID_D2D1Composite)
      .map_err(|e| format!("CreateEffect(Composite): {e}"))?;
    #[allow(clippy::cast_possible_truncation)]
    let effect_count = effect_nodes.len() as u32;
    composite
      .SetInputCount(effect_count + 1)
      .map_err(|e| format!("composite.SetInputCount: {e}"))?;

    for (i, fx) in effect_nodes.iter().enumerate() {
      let out = fx
        .GetOutput()
        .map_err(|e| format!("effect[{i}].GetOutput: {e}"))?;
      #[allow(clippy::cast_possible_truncation)]
      let index = i as u32;
      composite.SetInput(index, &out, false);
    }
    composite.SetInput(effect_count, border_bitmap, false);

    ctx.BeginDraw();
    ctx.Clear(None);

    let comp_out = composite
      .GetOutput()
      .map_err(|e| format!("composite.GetOutput: {e}"))?;
    ctx.DrawImage(
      &comp_out,
      None,
      None,
      D2D1_INTERPOLATION_MODE_LINEAR,
      D2D1_COMPOSITE_MODE_SOURCE_OVER,
    );
    ctx.DrawImage(
      mask_bitmap,
      None,
      None,
      D2D1_INTERPOLATION_MODE_LINEAR,
      D2D1_COMPOSITE_MODE_DESTINATION_OUT,
    );

    ctx
      .EndDraw(None, None)
      .map_err(|e| format!("command_list EndDraw: {e}"))?;
    command_list
      .Close()
      .map_err(|e| format!("command_list.Close: {e}"))?;
    ctx.SetTarget(None);

    Ok(command_list)
  }
}

unsafe fn create_dilate(
  ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
  border_bitmap: &windows::Win32::Graphics::Direct2D::ID2D1Bitmap1,
  spread: f32,
) -> Result<ID2D1Effect, String> {
  let morph = ctx
    .CreateEffect(&CLSID_D2D1Morphology)
    .map_err(|e| format!("CreateEffect(Morphology): {e}"))?;
  morph.SetInput(0, border_bitmap, false);
  morph
    .SetValue(
      D2D1_MORPHOLOGY_PROP_MODE.0 as u32,
      D2D1_PROPERTY_TYPE_ENUM,
      &D2D1_MORPHOLOGY_MODE_DILATE.0.to_le_bytes(),
    )
    .map_err(|e| format!("morph mode: {e}"))?;
  #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
  let dilation = (spread.round() as u32).max(1);
  morph
    .SetValue(
      D2D1_MORPHOLOGY_PROP_WIDTH.0 as u32,
      D2D1_PROPERTY_TYPE_UINT32,
      &dilation.to_le_bytes(),
    )
    .map_err(|e| format!("morph width: {e}"))?;
  morph
    .SetValue(
      D2D1_MORPHOLOGY_PROP_HEIGHT.0 as u32,
      D2D1_PROPERTY_TYPE_UINT32,
      &dilation.to_le_bytes(),
    )
    .map_err(|e| format!("morph height: {e}"))?;
  Ok(morph)
}

unsafe fn set_blur_props(
  blur: &ID2D1Effect,
  std_dev: f32,
) -> Result<(), String> {
  blur
    .SetValue(
      D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
      D2D1_PROPERTY_TYPE_FLOAT,
      &std_dev.to_le_bytes(),
    )
    .map_err(|e| format!("blur std_dev: {e}"))?;
  blur
    .SetValue(
      D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
      D2D1_PROPERTY_TYPE_ENUM,
      &D2D1_DIRECTIONALBLUR_OPTIMIZATION_SPEED.0.to_le_bytes(),
    )
    .map_err(|e| format!("blur optimization: {e}"))?;
  Ok(())
}
