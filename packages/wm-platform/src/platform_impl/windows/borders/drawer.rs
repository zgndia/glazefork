//! Direct2D + DirectComposition V2 render backend and border drawer.
//! Adapted from MIT-licensed `luke-you/tacky-borders`.

use std::{mem::ManuallyDrop, time::Instant};

use windows::{
  core::ComInterface,
  Win32::{
    Foundation::{HWND, LUID, POINT},
    Graphics::{
      Direct2D::{
        Common::{
          D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
          D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_PIXEL_FORMAT, D2D_RECT_F,
          D2D_SIZE_U,
        },
        ID2D1Bitmap1, ID2D1Brush, ID2D1DeviceContext, ID2D1Factory1,
        ID2D1Multithread, ID2D1RenderTarget,
        D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS,
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
        D2D1_BITMAP_PROPERTIES1, D2D1_BRUSH_PROPERTIES,
        D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_LINEAR,
        D2D1_ROUNDED_RECT,
      },
      DirectComposition::{
        DCompositionCreateDevice3, IDCompositionDesktopDevice,
        IDCompositionDevice3, IDCompositionSurface, IDCompositionTarget,
        IDCompositionVisual2,
      },
      Dxgi::{
        Common::{
          DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
        },
        IDXGISurface,
      },
    },
  },
};

use super::{
  animations::BorderAnimations,
  colors::{color_brush_from_config, matrix_identity, ColorBrush},
  effects::BorderEffects,
  DirectXDevices,
};
use crate::{BorderAnimType, BordersConfig};

const TARGET_BITMAP_PROPS: D2D1_BITMAP_PROPERTIES1 =
  D2D1_BITMAP_PROPERTIES1 {
    bitmapOptions: D2D1_BITMAP_OPTIONS(
      D2D1_BITMAP_OPTIONS_TARGET.0 | D2D1_BITMAP_OPTIONS_CANNOT_DRAW.0,
    ),
    pixelFormat: D2D1_PIXEL_FORMAT {
      format: DXGI_FORMAT_B8G8R8A8_UNORM,
      alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
    },
    dpiX: 96.0,
    dpiY: 96.0,
    colorContext: ManuallyDrop::new(None),
  };

const EXTRA_BITMAP_PROPS: D2D1_BITMAP_PROPERTIES1 =
  D2D1_BITMAP_PROPERTIES1 {
    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
    pixelFormat: D2D1_PIXEL_FORMAT {
      format: DXGI_FORMAT_B8G8R8A8_UNORM,
      alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
    },
    dpiX: 96.0,
    dpiY: 96.0,
    colorContext: ManuallyDrop::new(None),
  };

#[derive(Debug)]
pub(crate) struct V2RenderBackend {
  pub(crate) d2d_context: ID2D1DeviceContext,
  pub(crate) d_comp_device: IDCompositionDevice3,
  pub(crate) d_comp_target: IDCompositionTarget,
  pub(crate) d_comp_visual: IDCompositionVisual2,
  // Must drop before `d_comp_target` to avoid lingering DComp resources.
  pub(crate) d_comp_surface: ManuallyDrop<IDCompositionSurface>,
  pub(crate) surface_size: D2D_SIZE_U,
  pub(crate) border_bitmap: Option<ID2D1Bitmap1>,
  pub(crate) mask_bitmap: Option<ID2D1Bitmap1>,
  pub(crate) adapter_luid: LUID,
  render_factory: ID2D1Factory1,
}

impl V2RenderBackend {
  pub(crate) fn new(
    factory: &ID2D1Factory1,
    devices: &DirectXDevices,
    width: u32,
    height: u32,
    border_window: HWND,
    create_extra_bitmaps: bool,
  ) -> Result<Self, String> {
    let width = width.max(1);
    let height = height.max(1);

    unsafe {
      let d2d_context = devices
        .d2d_device
        .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
        .map_err(|e| format!("CreateDeviceContext: {e}"))?;
      d2d_context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

      let multithread: ID2D1Multithread = factory
        .cast()
        .map_err(|e| format!("cast ID2D1Multithread: {e}"))?;
      multithread.Enter();

      let init_res = (|| -> Result<_, String> {
        let adapter = devices
          .dxgi_device
          .GetAdapter()
          .map_err(|e| format!("GetAdapter: {e}"))?;
        let mut adapter_desc =
          windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC::default();
        adapter
          .GetDesc(&raw mut adapter_desc)
          .map_err(|e| format!("GetDesc: {e}"))?;
        let adapter_luid = adapter_desc.AdapterLuid;

        let desktop_device: IDCompositionDesktopDevice =
          DCompositionCreateDevice3(&devices.dxgi_device)
            .map_err(|e| format!("DCompositionCreateDevice3: {e}"))?;
        let d_comp_target = desktop_device
          .CreateTargetForHwnd(border_window, true)
          .map_err(|e| format!("CreateTargetForHwnd: {e}"))?;
        let d_comp_device: IDCompositionDevice3 = desktop_device
          .cast()
          .map_err(|e| format!("cast IDCompositionDevice3: {e}"))?;
        let d_comp_visual = d_comp_device
          .CreateVisual()
          .map_err(|e| format!("CreateVisual: {e}"))?;
        let d_comp_surface = d_comp_device
          .CreateSurface(
            width,
            height,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_ALPHA_MODE_PREMULTIPLIED,
          )
          .map_err(|e| format!("CreateSurface: {e}"))?;

        d_comp_visual
          .SetContent(&d_comp_surface)
          .map_err(|e| format!("SetContent: {e}"))?;
        d_comp_target
          .SetRoot(&d_comp_visual)
          .map_err(|e| format!("SetRoot: {e}"))?;
        d_comp_device.Commit().map_err(|e| format!("Commit: {e}"))?;

        Ok((
          d_comp_device,
          d_comp_target,
          d_comp_visual,
          d_comp_surface,
          adapter_luid,
        ))
      })();

      multithread.Leave();
      let (
        d_comp_device,
        d_comp_target,
        d_comp_visual,
        d_comp_surface,
        adapter_luid,
      ) = init_res?;

      let (border_bitmap, mask_bitmap) = if create_extra_bitmaps {
        let (b, m) = create_extra_bitmaps_fn(&d2d_context, width, height)?;
        (Some(b), Some(m))
      } else {
        (None, None)
      };

      Ok(Self {
        d2d_context,
        d_comp_device,
        d_comp_target,
        d_comp_visual,
        d_comp_surface: ManuallyDrop::new(d_comp_surface),
        surface_size: D2D_SIZE_U { width, height },
        border_bitmap,
        mask_bitmap,
        adapter_luid,
        render_factory: factory.clone(),
      })
    }
  }

  pub(crate) fn resize(
    &mut self,
    width: u32,
    height: u32,
    create_extra_bitmaps: bool,
  ) -> Result<(), String> {
    let width = width.max(1);
    let height = height.max(1);

    self.release_references();
    self.border_bitmap = None;
    self.mask_bitmap = None;

    unsafe {
      let multithread: ID2D1Multithread = self
        .render_factory
        .cast()
        .map_err(|e| format!("cast ID2D1Multithread: {e}"))?;
      multithread.Enter();

      let res = (|| -> Result<(), String> {
        *self.d_comp_surface = self
          .d_comp_device
          .CreateSurface(
            width,
            height,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_ALPHA_MODE_PREMULTIPLIED,
          )
          .map_err(|e| format!("CreateSurface(resize): {e}"))?;
        self
          .d_comp_visual
          .SetContent(&*self.d_comp_surface)
          .map_err(|e| format!("SetContent(resize): {e}"))?;
        self
          .d_comp_target
          .SetRoot(&self.d_comp_visual)
          .map_err(|e| format!("SetRoot(resize): {e}"))?;
        self
          .d_comp_device
          .Commit()
          .map_err(|e| format!("Commit(resize): {e}"))?;
        Ok(())
      })();

      multithread.Leave();
      res?;
    }

    self.surface_size = D2D_SIZE_U { width, height };
    if create_extra_bitmaps {
      let (b, m) = unsafe {
        create_extra_bitmaps_fn(&self.d2d_context, width, height)?
      };
      self.border_bitmap = Some(b);
      self.mask_bitmap = Some(m);
    }

    Ok(())
  }

  fn release_references(&mut self) {
    unsafe {
      self.d2d_context.SetTarget(None);
      if let Ok(multithread) =
        self.render_factory.cast::<ID2D1Multithread>()
      {
        multithread.Enter();
        let _ = self.d_comp_visual.SetContent(None);
        let _ = self.d_comp_target.SetRoot(None);
        let _ = self.d_comp_device.Commit();
        multithread.Leave();
      }
    }
  }
}

impl Drop for V2RenderBackend {
  fn drop(&mut self) {
    self.release_references();
    unsafe {
      ManuallyDrop::drop(&mut self.d_comp_surface);
    }
  }
}

unsafe fn create_extra_bitmaps_fn(
  ctx: &ID2D1DeviceContext,
  width: u32,
  height: u32,
) -> Result<(ID2D1Bitmap1, ID2D1Bitmap1), String> {
  let border_bitmap = ctx
    .CreateBitmap2(
      D2D_SIZE_U { width, height },
      None,
      0,
      &EXTRA_BITMAP_PROPS,
    )
    .map_err(|e| format!("CreateBitmap2(border): {e}"))?;
  let mask_bitmap = ctx
    .CreateBitmap2(
      D2D_SIZE_U { width, height },
      None,
      0,
      &EXTRA_BITMAP_PROPS,
    )
    .map_err(|e| format!("CreateBitmap2(mask): {e}"))?;
  Ok((border_bitmap, mask_bitmap))
}

#[derive(Debug, Default)]
pub(crate) struct BorderDrawer {
  pub(crate) stroke_width: i32,
  pub(crate) corner_radius: f32,
  pub(crate) backend: Option<V2RenderBackend>,
  pub(crate) active_color: ColorBrush,
  pub(crate) inactive_color: ColorBrush,
  pub(crate) animations: BorderAnimations,
  pub(crate) effects: BorderEffects,
  pub(crate) last_render_time: Option<Instant>,
  pub(crate) last_anim_time: Option<Instant>,
}

impl BorderDrawer {
  pub(crate) fn configure_appearance(
    &mut self,
    config: &BordersConfig,
    dpi: u32,
    stroke_width: i32,
    corner_radius: f32,
  ) {
    self.stroke_width = stroke_width;
    self.corner_radius = corner_radius;
    self.active_color =
      color_brush_from_config(&config.active_color, true);
    self.inactive_color =
      color_brush_from_config(&config.inactive_color, false);
    self.animations = BorderAnimations::from_config(&config.animations);
    self.effects = BorderEffects::from_config(&config.effects, dpi);
  }

  pub(crate) fn init(
    &mut self,
    factory: &ID2D1Factory1,
    devices: &DirectXDevices,
    width: u32,
    height: u32,
    border_window: HWND,
    bounds: D2D_RECT_F,
  ) -> Result<(), String> {
    self.backend = None;
    let backend = V2RenderBackend::new(
      factory,
      devices,
      width,
      height,
      border_window,
      self.effects.is_enabled(),
    )?;

    let renderer: ID2D1RenderTarget = backend
      .d2d_context
      .cast()
      .map_err(|e| format!("cast ID2D1RenderTarget: {e}"))?;
    let brush_props = D2D1_BRUSH_PROPERTIES {
      opacity: 0.0,
      transform: matrix_identity(),
    };
    self
      .active_color
      .init_brush(&renderer, &bounds, &brush_props)?;
    self
      .inactive_color
      .init_brush(&renderer, &bounds, &brush_props)?;

    self.effects.init_command_lists(&backend)?;
    self.backend = Some(backend);
    Ok(())
  }

  pub(crate) fn uninit(&mut self) {
    self.backend = None;
    let _ = self.active_color.take_brush();
    let _ = self.inactive_color.take_brush();
    self.effects.clear_command_lists();
  }

  pub(crate) fn resize_renderer(
    &mut self,
    width: u32,
    height: u32,
  ) -> Result<(), String> {
    let backend = self
      .backend
      .as_mut()
      .ok_or_else(|| "render backend not initialized".to_string())?;
    backend.resize(width, height, self.effects.is_enabled())?;
    self.effects.init_command_lists(backend)?;
    Ok(())
  }

  pub(crate) fn render(
    &mut self,
    factory: &ID2D1Factory1,
    bounds: D2D_RECT_F,
    is_active: bool,
  ) -> Result<(), String> {
    self.last_render_time = Some(Instant::now());

    #[allow(clippy::cast_precision_loss)]
    let half_stroke = self.stroke_width as f32 / 2.0;
    let stroke_rect = D2D1_ROUNDED_RECT {
      rect: D2D_RECT_F {
        left: bounds.left + half_stroke,
        top: bounds.top + half_stroke,
        right: bounds.right - half_stroke,
        bottom: bounds.bottom - half_stroke,
      },
      radiusX: self.corner_radius,
      radiusY: self.corner_radius,
    };

    if self.effects.should_apply(is_active) {
      self.render_with_effects(factory, stroke_rect, bounds, is_active)
    } else {
      self.render_plain(factory, stroke_rect, bounds, is_active)
    }
  }

  fn render_plain(
    &self,
    factory: &ID2D1Factory1,
    stroke_rect: D2D1_ROUNDED_RECT,
    bounds: D2D_RECT_F,
    is_active: bool,
  ) -> Result<(), String> {
    let backend = self
      .backend
      .as_ref()
      .ok_or_else(|| "render backend not initialized".to_string())?;
    let ctx = &backend.d2d_context;

    let (bottom, top) = if is_active {
      (&self.inactive_color, &self.active_color)
    } else {
      (&self.active_color, &self.inactive_color)
    };

    unsafe {
      let multithread: ID2D1Multithread = factory
        .cast()
        .map_err(|e| format!("cast ID2D1Multithread: {e}"))?;
      multithread.Enter();

      let draw_res = (|| -> Result<(), String> {
        let mut point = POINT::default();
        let dxgi_surface: IDXGISurface = backend
          .d_comp_surface
          .BeginDraw(None, &raw mut point)
          .map_err(|e| format!("BeginDraw(dcomp): {e}"))?;
        let target_bitmap = ctx
          .CreateBitmapFromDxgiSurface(
            &dxgi_surface,
            Some(&TARGET_BITMAP_PROPS),
          )
          .map_err(|e| format!("CreateBitmapFromDxgiSurface: {e}"))?;
        ctx.SetTarget(&target_bitmap);

        ctx.BeginDraw();
        ctx.Clear(None);

        #[allow(clippy::cast_precision_loss)]
        let stroke_width_f32 = self.stroke_width as f32;
        draw_stroke_layer(
          ctx,
          bottom,
          &stroke_rect,
          &bounds,
          stroke_width_f32,
        )?;
        draw_stroke_layer(
          ctx,
          top,
          &stroke_rect,
          &bounds,
          stroke_width_f32,
        )?;

        ctx
          .EndDraw(None, None)
          .map_err(|e| format!("EndDraw(plain): {e}"))?;
        ctx.SetTarget(None);
        backend
          .d_comp_surface
          .EndDraw()
          .map_err(|e| format!("EndDraw(dcomp): {e}"))?;
        backend
          .d_comp_device
          .Commit()
          .map_err(|e| format!("Commit(dcomp): {e}"))?;
        Ok(())
      })();

      multithread.Leave();
      draw_res
    }
  }

  #[allow(clippy::too_many_lines)]
  fn render_with_effects(
    &self,
    factory: &ID2D1Factory1,
    stroke_rect: D2D1_ROUNDED_RECT,
    bounds: D2D_RECT_F,
    is_active: bool,
  ) -> Result<(), String> {
    let backend = self
      .backend
      .as_ref()
      .ok_or_else(|| "render backend not initialized".to_string())?;
    let ctx = &backend.d2d_context;
    let half_stroke = stroke_rect.rect.left - bounds.left;

    let (bottom, top) = if is_active {
      (&self.inactive_color, &self.active_color)
    } else {
      (&self.active_color, &self.inactive_color)
    };

    unsafe {
      let outer_rect = D2D1_ROUNDED_RECT {
        rect: bounds,
        radiusX: stroke_rect.radiusX + half_stroke,
        radiusY: stroke_rect.radiusY + half_stroke,
      };
      let border_bitmap = backend
        .border_bitmap
        .as_ref()
        .ok_or_else(|| "missing border_bitmap".to_string())?;
      ctx.SetTarget(border_bitmap);
      ctx.BeginDraw();
      ctx.Clear(None);
      draw_fill_layer(ctx, bottom, &outer_rect, &bounds)?;
      draw_fill_layer(ctx, top, &outer_rect, &bounds)?;
      ctx
        .EndDraw(None, None)
        .map_err(|e| format!("EndDraw(border_bitmap): {e}"))?;

      let mask_bitmap = backend
        .mask_bitmap
        .as_ref()
        .ok_or_else(|| "missing mask_bitmap".to_string())?;
      let inner_rect = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
          left: stroke_rect.rect.left + half_stroke,
          top: stroke_rect.rect.top + half_stroke,
          right: stroke_rect.rect.right - half_stroke,
          bottom: stroke_rect.rect.bottom - half_stroke,
        },
        radiusX: (stroke_rect.radiusX - half_stroke).max(0.0),
        radiusY: (stroke_rect.radiusY - half_stroke).max(0.0),
      };
      let opaque = ctx
        .CreateSolidColorBrush(
          &D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
          },
          None,
        )
        .map_err(|e| format!("CreateSolidColorBrush(mask): {e}"))?;
      let opaque_brush: ID2D1Brush = opaque
        .cast()
        .map_err(|e| format!("cast ID2D1Brush(mask): {e}"))?;
      ctx.SetTarget(mask_bitmap);
      ctx.BeginDraw();
      ctx.Clear(None);
      fill_rounded_or_rect(ctx, &inner_rect, &opaque_brush);
      ctx
        .EndDraw(None, None)
        .map_err(|e| format!("EndDraw(mask_bitmap): {e}"))?;

      let multithread: ID2D1Multithread = factory
        .cast()
        .map_err(|e| format!("cast ID2D1Multithread: {e}"))?;
      multithread.Enter();

      let draw_res = (|| -> Result<(), String> {
        let mut point = POINT::default();
        let dxgi_surface: IDXGISurface = backend
          .d_comp_surface
          .BeginDraw(None, &raw mut point)
          .map_err(|e| format!("BeginDraw(dcomp fx): {e}"))?;
        let target_bitmap = ctx
          .CreateBitmapFromDxgiSurface(
            &dxgi_surface,
            Some(&TARGET_BITMAP_PROPS),
          )
          .map_err(|e| format!("CreateBitmapFromDxgiSurface(fx): {e}"))?;
        ctx.SetTarget(&target_bitmap);

        let command_list = self.effects.command_list(is_active)?;
        ctx.BeginDraw();
        ctx.Clear(None);
        ctx.DrawImage(
          command_list,
          None,
          None,
          D2D1_INTERPOLATION_MODE_LINEAR,
          D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
        ctx
          .EndDraw(None, None)
          .map_err(|e| format!("EndDraw(fx): {e}"))?;

        ctx.SetTarget(None);
        backend
          .d_comp_surface
          .EndDraw()
          .map_err(|e| format!("EndDraw(dcomp fx): {e}"))?;
        backend
          .d_comp_device
          .Commit()
          .map_err(|e| format!("Commit(dcomp fx): {e}"))?;
        Ok(())
      })();

      multithread.Leave();
      draw_res
    }
  }

  pub(crate) fn animate(
    &mut self,
    factory: &ID2D1Factory1,
    bounds: D2D_RECT_F,
    is_active: bool,
  ) -> Result<(), String> {
    let anim_elapsed = self
      .last_anim_time
      .get_or_insert_with(Instant::now)
      .elapsed();
    let render_elapsed = self
      .last_render_time
      .get_or_insert_with(Instant::now)
      .elapsed();

    let mut update = false;
    let params_list = self.animations.current(is_active).to_vec();
    for params in &params_list {
      match params.anim_type {
        BorderAnimType::Spiral | BorderAnimType::ReverseSpiral => {
          self.animations.animate_spiral(
            &bounds,
            &self.active_color,
            &self.inactive_color,
            &anim_elapsed,
            params,
          );
          update = true;
        }
        BorderAnimType::Fade => {
          let target_active = if is_active { 1.0 } else { 0.0 };
          let curr_active = self.active_color.get_opacity().unwrap_or(0.0);
          let curr_inactive =
            self.inactive_color.get_opacity().unwrap_or(0.0);
          if (curr_active - target_active).abs() > f32::EPSILON
            || (curr_inactive - (1.0 - target_active)).abs() > f32::EPSILON
          {
            self.animations.animate_fade(
              is_active,
              &self.active_color,
              &self.inactive_color,
              &anim_elapsed,
              params,
            )?;
            update = true;
          }
        }
      }
    }

    self.last_anim_time = Some(Instant::now());

    #[allow(clippy::cast_precision_loss)]
    let interval = 1.0 / self.animations.fps.max(1) as f32;
    let diff = render_elapsed.as_secs_f32() - interval;
    if update && (diff.abs() <= 0.001 || diff >= 0.0) {
      self.render(factory, bounds, is_active)?;
    }
    Ok(())
  }
}

unsafe fn draw_stroke_layer(
  ctx: &ID2D1DeviceContext,
  color: &ColorBrush,
  stroke_rect: &D2D1_ROUNDED_RECT,
  bounds: &D2D_RECT_F,
  stroke_width: f32,
) -> Result<(), String> {
  if color.get_opacity()? <= 0.0 {
    return Ok(());
  }
  if let ColorBrush::Gradient(grad) = color {
    grad.update_start_end_points(bounds);
  }
  if let Some(brush) = color.get_brush() {
    if stroke_rect.radiusX == 0.0 {
      ctx.DrawRectangle(
        &raw const stroke_rect.rect,
        &brush,
        stroke_width,
        None,
      );
    } else {
      ctx.DrawRoundedRectangle(stroke_rect, &brush, stroke_width, None);
    }
  }
  Ok(())
}

unsafe fn draw_fill_layer(
  ctx: &ID2D1DeviceContext,
  color: &ColorBrush,
  outer_rect: &D2D1_ROUNDED_RECT,
  bounds: &D2D_RECT_F,
) -> Result<(), String> {
  if color.get_opacity()? <= 0.0 {
    return Ok(());
  }
  if let ColorBrush::Gradient(grad) = color {
    grad.update_start_end_points(bounds);
  }
  if let Some(brush) = color.get_brush() {
    fill_rounded_or_rect(ctx, outer_rect, &brush);
  }
  Ok(())
}

unsafe fn fill_rounded_or_rect(
  ctx: &ID2D1DeviceContext,
  rect: &D2D1_ROUNDED_RECT,
  brush: &ID2D1Brush,
) {
  if rect.radiusX == 0.0 {
    ctx.FillRectangle(&raw const rect.rect, brush);
  } else {
    ctx.FillRoundedRectangle(rect, brush);
  }
}
