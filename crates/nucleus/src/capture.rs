//! TEMPORARY diagnostic: swapchain screenshot capture.
//!
//! `CONCORDIA_SHOT=path.png` captures one frame (`CONCORDIA_SHOT_FRAME`,
//! default 120) by copying the presented swapchain image into a host-visible
//! buffer and saving it as PNG.  Remove once rendering is verified visually
//! without a screen.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use image::{ExtendedColorType, save_buffer};
use machina::{Buffer, CommandBuffer, Context, MemoryKind, vk};

pub(crate) struct Shot {
  path: PathBuf,
  /// Frame counter at which to capture.
  at_frame: u64,
  /// What to capture: the swapchain colour image, or a depth atlas (all
  /// layers stacked into one tall PNG).
  kind: ShotKind,
  buffer: Option<Buffer>,
  /// Set when the copy was recorded; saved once that slot's fence is waited.
  pending_slot: Option<usize>,
  /// One-shot latch: record the copy exactly once.
  recorded: bool,
  /// Extent of the captured image, set at record time (depth shots capture
  /// shadow atlases whose size differs from the swapchain).
  capture_extent: Option<vk::Extent2D>,
  saved: bool,
}

pub(crate) enum ShotKind {
  Color,
  /// Depth atlas readback (`layers` array layers, D32 floats), visualized
  /// by recovering the view distance with the projection's near/far — or,
  /// for atlases that store the linear normalized ray distance (point/spot
  /// faces), by scaling directly.
  Depth {
    layers: u32,
    near: f32,
    far: f32,
    linear: bool,
  },
  /// R16 single-channel shadow-history image, saved as grayscale.
  History,
}

impl Shot {
  /// Colour shot: `CONCORDIA_SHOT` (frame `CONCORDIA_SHOT_FRAME`).
  pub(crate) fn from_env() -> Option<Self> {
    let path = std::env::var_os("CONCORDIA_SHOT")?;
    eprintln!("shot: colour capture → {}", PathBuf::from(&path).display());
    Some(Self::new(PathBuf::from(path), ShotKind::Color))
  }

  /// Depth-atlas shot: `CONCORDIA_SHADOW_SHOT` (point atlas).
  pub(crate) fn from_env_depth() -> Option<Self> {
    Self::from_env_named("CONCORDIA_SHADOW_SHOT")
  }

  /// Depth-atlas shot: `CONCORDIA_DIR_SHOT` (CSM atlas).
  pub(crate) fn from_env_dir_depth() -> Option<Self> {
    Self::from_env_named("CONCORDIA_DIR_SHOT")
  }

  /// R16 shadow-history readback: `CONCORDIA_HISTORY_SHOT`.
  pub(crate) fn from_env_history() -> Option<Self> {
    let path = std::env::var_os("CONCORDIA_HISTORY_SHOT")?;
    eprintln!("shot: history capture → {}", PathBuf::from(&path).display());
    Some(Self::new(PathBuf::from(path), ShotKind::History))
  }

  fn from_env_named(name: &str) -> Option<Self> {
    let path = std::env::var_os(name)?;
    eprintln!("shot: depth capture → {}", PathBuf::from(&path).display());
    Some(Self::new(
      PathBuf::from(path),
      ShotKind::Depth {
        layers: 0,
        near: 0.0,
        far: 1.0,
        linear: false,
      },
    ))
  }

  fn new(path: PathBuf, kind: ShotKind) -> Self {
    let at_frame = std::env::var("CONCORDIA_SHOT_FRAME")
      .ok()
      .and_then(|v| v.parse().ok())
      .unwrap_or(120);
    eprintln!("shot: capture at frame {at_frame}");
    Self {
      path,
      at_frame,
      kind,
      buffer: None,
      pending_slot: None,
      recorded: false,
      capture_extent: None,
      saved: false,
    }
  }

  /// True when this frame should record the copy into its command buffer.
  pub(crate) fn should_capture(&self, frame_counter: u64) -> bool {
    !self.recorded && frame_counter >= self.at_frame
  }

  /// Swapchain COLOR_ATTACHMENT → copy → PRESENT, in place of the plain
  /// present barrier.
  pub(crate) fn record(
    &mut self,
    command_buffer: &CommandBuffer,
    context: &Context,
    image: vk::Image,
    frame_slot: usize,
  ) -> Result<()> {
    let extent = context.swapchain_extent();
    self.ensure_buffer(Self::color_size(extent), context)?;
    self.capture_extent = Some(extent);
    let buffer = self.buffer.as_ref().expect("shot buffer");

    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::ImageAspectFlags::COLOR,
    );
    command_buffer.copy_image_to_buffer(image, buffer, extent, 1, vk::ImageAspectFlags::COLOR);
    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::ImageLayout::PRESENT_SRC_KHR,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::empty(),
      vk::ImageAspectFlags::COLOR,
    );

    self.pending_slot = Some(frame_slot);
    self.recorded = true;
    Ok(())
  }

  /// Capture a depth atlas: the image must be in DEPTH_READ_ONLY_OPTIMAL
  /// (frame start, before the shadow pass flips it into attachment layout);
  /// the copy is sandwiched between transfer barriers and the layout is
  /// restored.  All `layers` layers are copied into the one buffer.
  pub(crate) fn record_depth(
    &mut self,
    command_buffer: &CommandBuffer,
    context: &Context,
    image: vk::Image,
    extent: vk::Extent2D,
    layers: u32,
    near: f32,
    far: f32,
    linear: bool,
    frame_slot: usize,
  ) -> Result<()> {
    self.ensure_buffer(Self::depth_size(extent, layers), context)?;
    self.capture_extent = Some(extent);
    let buffer = self.buffer.as_ref().expect("shot buffer");

    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::PipelineStageFlags2::FRAGMENT_SHADER,
      vk::AccessFlags2::SHADER_READ,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::ImageAspectFlags::DEPTH,
    );
    command_buffer.copy_image_to_buffer(image, buffer, extent, layers, vk::ImageAspectFlags::DEPTH);
    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::PipelineStageFlags2::FRAGMENT_SHADER,
      vk::AccessFlags2::SHADER_READ,
      vk::ImageAspectFlags::DEPTH,
    );

    self.pending_slot = Some(frame_slot);
    self.recorded = true;
    self.kind = ShotKind::Depth {
      layers,
      near,
      far,
      linear,
    };
    Ok(())
  }

  /// Capture the R16 shadow-history image, which sits in
  /// SHADER_READ_ONLY_OPTIMAL at frame start (it is the slot the forward
  /// shader samples this frame); the copy is sandwiched between transfer
  /// barriers and the layout restored.
  pub(crate) fn record_history(
    &mut self,
    command_buffer: &CommandBuffer,
    context: &Context,
    image: vk::Image,
    extent: vk::Extent2D,
    frame_slot: usize,
  ) -> Result<()> {
    self.ensure_buffer(Self::color_size(extent), context)?;
    self.capture_extent = Some(extent);
    let buffer = self.buffer.as_ref().expect("shot buffer");

    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::PipelineStageFlags2::FRAGMENT_SHADER,
      vk::AccessFlags2::SHADER_READ,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::ImageAspectFlags::COLOR,
    );
    command_buffer.copy_image_to_buffer(image, buffer, extent, 1, vk::ImageAspectFlags::COLOR);
    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::PipelineStageFlags2::FRAGMENT_SHADER,
      vk::AccessFlags2::SHADER_READ,
      vk::ImageAspectFlags::COLOR,
    );

    self.pending_slot = Some(frame_slot);
    self.recorded = true;
    Ok(())
  }

  fn color_size(extent: vk::Extent2D) -> u64 {
    u64::from(extent.width) * u64::from(extent.height) * 4
  }

  fn depth_size(extent: vk::Extent2D, layers: u32) -> u64 {
    Self::color_size(extent) * u64::from(layers)
  }

  fn ensure_buffer(&mut self, size: u64, context: &Context) -> Result<()> {
    if self.buffer.is_none() {
      self.buffer = Some(
        context
          .gpu_arc()
          .create_buffer(
            size,
            vk::BufferUsageFlags::TRANSFER_DST,
            MemoryKind::GpuToCpu,
            "shot readback",
          )
          .context("failed to create the shot readback buffer")?,
      );
    }
    Ok(())
  }

  /// Called after a frame slot's fence wait; saves once the copy's
  /// submission is provably complete (the same slot resubmitted).
  pub(crate) fn maybe_save(&mut self, context: &Context, frame_slot: usize) {
    if self.pending_slot != Some(frame_slot) || self.saved {
      return;
    }
    let Some(buffer) = self.buffer.as_ref() else {
      return;
    };
    self.saved = true;
    self.pending_slot = None;
    let Some(extent) = self.capture_extent else {
      return;
    };
    let Some(raw) = buffer.mapped() else {
      eprintln!("shot: readback buffer is not mapped");
      return;
    };
    let save = match self.kind {
      ShotKind::Color => {
        let format = context.swapchain_format();
        let rgba = decode_color(raw, extent, format);
        (rgba, extent.width, extent.height, ExtendedColorType::Rgba8)
      }
      ShotKind::Depth {
        layers,
        near,
        far,
        linear,
      } => {
        let (gray, width, height) = decode_depth(raw, extent, layers, near, far, linear);
        (gray, width, height, ExtendedColorType::L8)
      }
      ShotKind::History => {
        // R16_SFLOAT stores IEEE half floats, not unorm16 — decode the bits.
        let words: &[u16] =
          bytemuck::cast_slice(&raw[..extent.width as usize * extent.height as usize * 2]);
        let gray: Vec<u8> = words
          .iter()
          .map(|&value| {
            let bits = value as u32;
            let sign = (bits >> 15) as f32;
            let exponent = ((bits >> 10) & 0x1F) as i32;
            let mantissa = (bits & 0x3FF) as f32;
            let v = if exponent == 0 {
              mantissa * 2.0f32.powi(-24)
            } else if exponent == 31 {
              f32::NAN
            } else if exponent < 15 {
              (1.0 + mantissa / 1024.0) * 2.0f32.powi(exponent - 15)
            } else {
              f32::NAN
            };
            let v = if sign > 0.0 { -v } else { v };
            ((v.clamp(0.0, 1.0)) * 255.0).round() as u8
          })
          .collect();
        (gray, extent.width, extent.height, ExtendedColorType::L8)
      }
    };
    let (pixels, width, height, color) = save;
    if let Err(error) = save_buffer(&self.path, &pixels, width, height, color) {
      eprintln!("shot: failed to save {}: {error}", self.path.display());
    } else {
      eprintln!("shot saved: {}", self.path.display());
    }
  }
}

/// Convert a colour readback to RGBA8 for the PNG encoder.
fn decode_color(raw: &[u8], extent: vk::Extent2D, format: vk::Format) -> Vec<u8> {
  let pixel_count = (extent.width as usize) * (extent.height as usize);
  match format {
    vk::Format::B8G8R8A8_SRGB | vk::Format::B8G8R8A8_UNORM => {
      let mut rgba = raw[..pixel_count * 4].to_vec();
      for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
      }
      rgba
    }
    vk::Format::R8G8B8A8_SRGB | vk::Format::R8G8B8A8_UNORM => raw[..pixel_count * 4].to_vec(),
    vk::Format::A2R10G10B10_UNORM_PACK32 => {
      // HDR10 PQ-packed swapchain: decode PQ per channel, re-encode sRGB.
      let words: &[u32] = bytemuck::cast_slice(&raw[..pixel_count * 4]);
      let mut rgba = Vec::with_capacity(pixel_count * 4);
      for &word in words {
        // A2R10G10B10: bits [29:20] R, [19:10] G, [9:0] B.
        for shift in [20, 10, 0] {
          let channel = ((word >> shift) & 0x3ff) as f32 / 1023.0;
          let nits = pq_decode_nits(channel);
          let linear = (nits / machina::HDR_PEAK_NITS).min(1.0);
          rgba.push((srgb_encode(linear) * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        rgba.push(255);
      }
      rgba
    }
    _ => {
      // Unknown swapchain format: emit opaque grey so a bad capture is loud.
      vec![128u8; pixel_count * 4]
    }
  }
}

/// Convert a depth-atlas readback to one tall grayscale PNG: layer i sits at
/// rows `[i * h, (i + 1) * h)`.  The stored NDC depth is linearized back to
/// view distance (`d = n*f / (f − (f−n)·z_ndc)` for the Vulkan-convention
/// perspective) so mid-range geometry is visible; closer is brighter, the
/// 1.0 clear value maps to black.
/// `linear`: the atlas stores the normalized ray distance `dist / far`
/// (point/spot faces, written through `SV_Depth`) — recover the distance by
/// scaling directly.  Otherwise the atlas stores ndc z, which is inverted
/// through the projection's near/far.
fn decode_depth(
  raw: &[u8],
  extent: vk::Extent2D,
  layers: u32,
  near: f32,
  far: f32,
  linear: bool,
) -> (Vec<u8>, u32, u32) {
  let pixels = (extent.width as usize) * (extent.height as usize);
  let floats: &[f32] = bytemuck::cast_slice(&raw[..pixels * 4 * layers as usize]);
  let mut gray = vec![0u8; pixels * layers as usize];
  for (out, &z_ndc) in gray.iter_mut().zip(floats) {
    let z = z_ndc.clamp(0.0, 1.0);
    let distance = if linear {
      z * far
    } else {
      near * far / (far - (far - near) * z)
    };
    *out = ((distance / far).clamp(0.0, 1.0) * 255.0).round() as u8;
  }
  (gray, extent.width, extent.height * layers)
}

/// ITU-R BT.2100 PQ EOTF (approximate; inspection quality).  Returns linear
/// nits, then normalized against the engine's advertised peak.
fn pq_decode_nits(encoded: f32) -> f32 {
  if encoded <= 0.0 {
    return 0.0;
  }
  let m1 = 2610.0 / 16384.0;
  let m2 = 2523.0 / 4096.0 * 128.0;
  let c1 = 3424.0 / 4096.0;
  let c2 = 2413.0 / 4096.0 * 32.0;
  let c3 = 2392.0 / 4096.0 * 32.0;
  let x = encoded.powf(1.0 / m2);
  let numer = (c1 + c2 * x).max(0.0);
  let denom = 1.0 + c3 * x;
  10000.0 * (numer / denom).powf(1.0 / m1)
}

/// Linear light → sRGB transfer curve.
fn srgb_encode(linear: f32) -> f32 {
  if linear <= 0.0031308 {
    12.92 * linear
  } else {
    1.055 * linear.powf(1.0 / 2.4) - 0.055
  }
}
