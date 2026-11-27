//! GPU data layouts mirrored from the Slang shaders (`assets/shaders/core/`).
//!
//! Field order and sizes must match the Slang structs exactly: `GlobalUBO`
//! and `PushConstants` in `core/types.slang` / `core/frame.slang` share this
//! byte-for-byte layout (column-major matrices, see the `-matrix-layout-
//! column-major` flag in `xtask`).

use bytemuck::{Pod, Zeroable};
use physica::BodyHandle;

use crate::shadows::{POINT_SHADOW_LAYERS, SPOT_SHADOW_COUNT};

pub(crate) const MAX_FRAMES_IN_FLIGHT: usize = 2;

/// Punctual lights packed into one storage buffer per frame in flight.  A
/// scene can author any number of lights; extra ones past the cap are dropped
/// with a warning at build time.
pub(crate) const MAX_LIGHTS: usize = 64;

/// Size of the bindless combined-image-sampler heap (set 1, binding 0 of the
/// material pipelines).  Mirrors `MATERIAL_TEXTURE_HEAP` in
/// `core/bindless.slang`.  Must stay below every accessed device's
/// `maxPerStageDescriptorSamplers` — 1024 is comfortably inside the millions
/// desktop drivers report.
pub(crate) const MATERIAL_TEXTURE_HEAP: u32 = 1024;

/// One entry of the light storage buffer (64 bytes, four float4s).  Mirrors
/// `GpuLight` in `core/types.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct LightGpu {
  /// `xyz` = world position (point/spot), `w` = intensity.
  pub(crate) position_intensity: [f32; 4],
  /// `xyz` = direction the light shines toward, `w` = kind
  /// (0 directional, 1 point, 2 spot).
  pub(crate) direction_type: [f32; 4],
  /// `rgb` = colour, `a` = distance cutoff (0 = none).
  pub(crate) color_range: [f32; 4],
  /// `x` = cos(inner cone), `y` = cos(outer cone), `z` = shadow slot
  /// (>= 0 uses this light kind's atlas, < 0 no shadows), `w` = point-light
  /// shadow far plane in world units.
  pub(crate) params: [f32; 4],
}

impl LightGpu {
  pub(crate) const TYPE_DIRECTIONAL: f32 = 0.0;
  pub(crate) const TYPE_POINT: f32 = 1.0;
  pub(crate) const TYPE_SPOT: f32 = 2.0;

  pub(crate) fn disabled() -> Self {
    Self {
      position_intensity: [0.0; 4],
      direction_type: [0.0; 4],
      color_range: [0.0; 4],
      params: [-1.0, 0.0, 0.0, 0.0],
    }
  }
}

/// The per-frame uniform buffer (set 0, binding 0).  Mirrors `GlobalUBO` in
/// `core/frame.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct GlobalUniforms {
  pub(crate) view_pos: [f32; 4],
  pub(crate) view: [[f32; 4]; 4],
  pub(crate) proj: [[f32; 4]; 4],
  pub(crate) exposure: f32,
  /// 0 = direct tone map, 1 = apply FXAA before output encoding.
  pub(crate) fxaa_enabled: f32,
  /// 0 = linear output for an sRGB swapchain, 1 = PQ for HDR10.
  pub(crate) output_mode: f32,
  /// Multiplies the specular image-based lighting.  Enclosed scenes such as
  /// the Cornell box set this to zero so no sky is reflected indoors.
  pub(crate) ibl_scale: f32,
  /// Diffuse irradiance SH, already divided by π (see `memoria::Environment`).
  pub(crate) irradiance_sh: [[f32; 4]; 9],
  /// Number of valid entries in the light storage buffer (binding 5).
  pub(crate) light_count: u32,
  /// std140: the shader's `uint3 pad_` after `lightCount` has a 16-byte base
  /// alignment, so `pad_` starts at 320 and `cascadeSplits` (also 16-byte
  /// aligned) at 336 — 32 bytes after `lightCount` starts.  The CPU writes
  /// tightly, so it must skip the same 28 bytes (lightCount end → 336) or
  /// `cascadeSplits` and every shadow matrix after it are read shifted,
  /// which scrambles all shadow lookups while `view`/`proj` stay correct.
  pub(crate) _pad: [u32; 7],
  /// Positive view-space depth of each cascade's far bound.
  pub(crate) cascade_splits: [f32; 4],
  /// World → light clip space per cascade of the CSM directional.
  pub(crate) dir_shadow_mat: [[[f32; 4]; 4]; 4],
  /// World → light clip space per shadowed spot light.
  pub(crate) spot_shadow_mat: [[[f32; 4]; 4]; SPOT_SHADOW_COUNT],
  /// Per-face world → light clip space for point shadows, layer
  /// `slot * 6 + face` — the exact matrices the shadow pass rasterises with.
  pub(crate) point_shadow_vp: [[[f32; 4]; 4]; POINT_SHADOW_LAYERS],
  /// x/y/z = 1/shadow map resolution (dir/spot/point), w = shadow near.
  pub(crate) shadow_texel: [f32; 4],
  /// World size of one cascade texel per cascade (PCSS penumbra scaling).
  pub(crate) cascade_texel_world: [f32; 4],
  /// Light-view far plane per cascade (ndc z = 1; near is `CASCADE_NEAR`).
  pub(crate) cascade_far: [f32; 4],
  /// PCSS knobs for the directional light: x = light angular size
  /// (radians), y = max filter radius (world units).  z = frame counter
  /// (drives the temporal dither rotation), w spare.
  pub(crate) sun_pcss: [f32; 4],
  /// PCSS knobs per shadowed spot slot: x = emitter angular size (radians),
  /// y = max penumbra radius (world units), z = frame counter (same dither
  /// rotation as `sun_pcss.z`), w = unused.
  pub(crate) spot_pcss: [[f32; 4]; 2],
  /// PCSS knobs per shadowed point slot (same layout as `spot_pcss`).
  pub(crate) point_pcss: [[f32; 4]; 2],
  /// Last frame's world→clip matrix, for reprojecting the shadow history.
  pub(crate) prev_view_proj: [[f32; 4]; 4],
  /// xy = 1/history resolution (texel size), for snapping the reprojected
  /// UV to a single history texel (one texel = one surface at depth edges).
  pub(crate) history_texel: [f32; 4],
}

/// Per-object material parameters pushed for every draw.  Mirrors
/// `PushConstants` in `core/types.slang` (160 bytes; `machina` verifies
/// `maxPushConstantsSize` against this at device creation).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct PushConstants {
  pub(crate) model: [[f32; 4]; 4],
  pub(crate) base_color: [f32; 4],
  /// `x` = roughness, `y` = metallic, `z` = transmission, `w` = normal scale.
  pub(crate) surface: [f32; 4],
  /// `x` = alpha cutoff, `y` = mask enabled, `z` = clearcoat,
  /// `w` = clearcoat roughness.
  pub(crate) options: [f32; 4],
  /// `rgb` = glTF `emissiveFactor`, `a` = emissive strength.
  pub(crate) emissive: [f32; 4],
  /// Bindless heap indices: albedo, normal, metallic-roughness, ao.
  pub(crate) tex_indices: [f32; 4],
  /// Bindless heap index of the emissive texture.
  pub(crate) emissive_index: f32,
  pub(crate) _pad: [f32; 3],
}

/// A scene entity driven by a Rapier body.
pub(crate) struct PhysicsBody {
  pub(crate) entity: usize,
  pub(crate) handle: BodyHandle,
  /// Only dynamic bodies write their pose back into the scene graph.
  pub(crate) dynamic: bool,
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The Rust struct is uploaded byte-for-byte into the UBO that the Slang
  /// `GlobalUBO` reads with std140 rules.  std140 gives a `uint3` member a
  /// 16-byte base alignment, so the shader-side `pad_` after `lightCount`
  /// starts at 320 and `cascadeSplits` (float4, also 16-byte aligned) at 336
  /// — two alignment holes totalling 28 bytes after `lightCount` ends.  The
  /// `_pad: [u32; 7]` reproduces that gap; get it wrong and every member
  /// after `lightCount` is read shifted, silently scrambling CSM, spot and
  /// point shadow matrices while `view`/`proj` (before the gap) stay right.
  #[test]
  fn global_uniforms_layout_matches_the_shader_std140_block() {
    assert_eq!(std::mem::size_of::<GlobalUniforms>(), 1712);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, view_pos), 0);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, view), 16);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, proj), 80);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, exposure), 144);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, fxaa_enabled), 148);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, output_mode), 152);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, ibl_scale), 156);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, irradiance_sh), 160);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, light_count), 304);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, _pad), 308);
    // Shader: `pad_` at 320, `cascadeSplits` at 336.
    assert_eq!(std::mem::offset_of!(GlobalUniforms, cascade_splits), 336);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, dir_shadow_mat), 352);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, spot_shadow_mat), 608);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, point_shadow_vp), 736);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, shadow_texel), 1504);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, cascade_texel_world), 1520);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, cascade_far), 1536);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, sun_pcss), 1552);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, spot_pcss), 1568);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, point_pcss), 1600);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, prev_view_proj), 1632);
    assert_eq!(std::mem::offset_of!(GlobalUniforms, history_texel), 1696);
    assert_eq!(std::mem::size_of::<GlobalUniforms>(), 1712);
  }
}
