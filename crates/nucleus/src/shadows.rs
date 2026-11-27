//! Shadow mapping: scene-driven configuration, atlas targets, light-slot
//! bookkeeping and the matrix builders for the three shadow kinds.

use anyhow::Result;
use basis::{Mat4, Vec3, Vec4};
use bytemuck::{Pod, Zeroable};
use machina::{CommandBuffer, Context, ImageView, Pipeline, SamplerDesc, ShadowTarget, vk};
use memoria::MeshAsset;
use scaena::{GlobalTransform, NodeLink, Renderable};
use std::rc::Rc;

use crate::Engine;

// Vulkan-convention projection helpers (z_ndc in [0, 1], Y-up) — the same
// convention the shadow shaders reconstruct depth with (`depthRef = ndc.z`).
// Without VK_EXT_depth_clip_control the viewport maps NDC z straight to
// window depth, so GL-style [-1, 1] projections would store half the depth
// range and every lookup would compare an inflated reference against it.
use basis::glam::camera::rh::proj as gl_proj;
use basis::glam::camera::rh::view as gl_view;

/// Shadow-map settings, entirely scene-driven (`.ron` environment block).
/// The engine keeps only hard capability limits (atlas layer counts), never
/// resolutions or split fractions.
pub(crate) struct ShadowConfig {
  /// Master switch from the scene; `false` binds valid-but-unsampled targets.
  pub(crate) enabled: bool,
  /// Directional cascade atlas resolution (one layer per cascade).
  pub(crate) dir_resolution: u32,
  /// Spot shadow map resolution (one layer per shadowed spot light).
  pub(crate) spot_resolution: u32,
  /// Point shadow map resolution (six layers per shadowed point light).
  pub(crate) point_resolution: u32,
  /// Near plane for spot/point shadow projections.
  pub(crate) near: f32,
  /// Cascade far bounds as fractions of the camera's view depth range.
  pub(crate) cascade_fractions: Vec<f32>,
  /// Angular size of the directional light in degrees (PCSS penumbra knob;
  /// 0.53 is the physical sun, larger stylizes toward soft area light).
  pub(crate) sun_angle_degrees: f32,
  /// Largest PCSS filter radius in world units; also the blocker-search
  /// radius (occluders beyond it cannot reach the receiver).
  pub(crate) penumbra_max: f32,
}

/// One light selected for shadow rendering, with the data the matrix
/// builders need.
#[derive(Clone, Copy)]
pub(crate) struct ShadowLight {
  /// World position (point/spot; unused for directional).
  pub(crate) position: Vec3,
  /// The direction the light shines toward.
  pub(crate) direction: Vec3,
  /// Point shadow far plane in world units (auto-derived from range).
  pub(crate) far: f32,
  /// Spot outer cone half-angle in degrees (spots only).
  pub(crate) outer_degrees: f32,
  /// PCSS emitter angular size in degrees (point/spot lights; the sun uses
  /// `ShadowConfig.sun_angle_degrees`).
  pub(crate) angular_size: f32,
  /// Upper bound of the PCSS penumbra radius in world units.
  pub(crate) penumbra_max: f32,
}

/// Which lights currently own shadow slots this frame.
#[derive(Default)]
pub(crate) struct ShadowSlots {
  pub(crate) directional: Option<ShadowLight>,
  pub(crate) points: [Option<ShadowLight>; POINT_SHADOW_COUNT],
  pub(crate) spots: [Option<ShadowLight>; SPOT_SHADOW_COUNT],
}

/// The three shadow atlases and the array views the scene pass samples them
/// through.  Point faces live in `point`'s layers (`slot * 6 + face`).
pub(crate) struct ShadowTargets {
  pub(crate) dir: ShadowTarget,
  pub(crate) point: ShadowTarget,
  pub(crate) spot: ShadowTarget,
  pub(crate) dir_view: ImageView,
  pub(crate) point_view: ImageView,
  pub(crate) spot_view: ImageView,
}

/// Push constants of the shadow pipeline (mirrors `ShadowPush` in
/// `passes/shadow.slang`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct ShadowPush {
  /// Light-space view-projection, multiplied by the object's model matrix.
  pub(crate) light_vp: [[f32; 4]; 4],
  /// `x` = far plane (> 0 selects normalized-ray-distance depth for
  /// point/spot faces), `y`/`z` = the projection's x/y view-space scale.
  pub(crate) flags: [f32; 4],
}

// Capability limits only — every other shadow parameter is scene-driven.
pub(crate) const CASCADE_COUNT: usize = 4;
pub(crate) const POINT_SHADOW_COUNT: usize = 2;
pub(crate) const POINT_SHADOW_LAYERS: usize = POINT_SHADOW_COUNT * 6;
pub(crate) const SPOT_SHADOW_COUNT: usize = 2;
/// Render distance of a point-light shadow projection when neither the
/// light's `shadow_far` nor its `range` gives one.
pub(crate) const POINT_SHADOW_DEFAULT_FAR: f32 = 20.0;

/// Cube-face forwards for point-light shadows, mirroring `FACE_FORWARDS` in
/// `common.slang`.  Face i of a shadowed point light renders layers
/// `slot * 6 + i` of the point atlas through a right-handed look-at view
/// built from these axes; the fragment shader projects with the same
/// matrices, so no basis convention needs to agree beyond the face order.
pub(crate) const FACE_FORWARDS: [Vec3; 6] = [
  Vec3::new(1.0, 0.0, 0.0),
  Vec3::new(-1.0, 0.0, 0.0),
  Vec3::new(0.0, 1.0, 0.0),
  Vec3::new(0.0, -1.0, 0.0),
  Vec3::new(0.0, 0.0, 1.0),
  Vec3::new(0.0, 0.0, -1.0),
];
// Face right axes are derived by `look_at` from `cross(forward, up)`; the
// sampling side projects with the same matrices, so only the face order
// matters.
pub(crate) const FACE_UPS: [Vec3; 6] = [
  Vec3::new(0.0, -1.0, 0.0),
  Vec3::new(0.0, -1.0, 0.0),
  Vec3::new(0.0, 0.0, 1.0),
  Vec3::new(0.0, 0.0, -1.0),
  Vec3::new(0.0, -1.0, 0.0),
  Vec3::new(0.0, -1.0, 0.0),
];

impl Engine {
  pub(crate) fn create_shadow_targets(&mut self, context: &Context) {
    let gpu = context.gpu_arc();
    let config = &self.shadow_config;

    let dir_layers = if config.enabled {
      CASCADE_COUNT as u32
    } else {
      1
    };
    let point_layers = if config.enabled {
      (POINT_SHADOW_COUNT * 6) as u32
    } else {
      1
    };
    let spot_layers = if config.enabled {
      SPOT_SHADOW_COUNT as u32
    } else {
      1
    };
    let dir_res = if config.enabled {
      config.dir_resolution
    } else {
      4
    };
    let spot_res = if config.enabled {
      config.spot_resolution
    } else {
      4
    };
    let point_res = if config.enabled {
      config.point_resolution
    } else {
      4
    };

    let format = vk::Format::D32_SFLOAT;
    let dir = ShadowTarget::new(&gpu, dir_res, dir_res, dir_layers, format, false)
      .expect("failed to create the directional shadow atlas");
    let point = ShadowTarget::new(&gpu, point_res, point_res, point_layers, format, false)
      .expect("failed to create the point shadow atlas");
    let spot = ShadowTarget::new(&gpu, spot_res, spot_res, spot_layers, format, false)
      .expect("failed to create the spot shadow atlas");

    let dir_view = dir
      .sampled_view()
      .expect("failed to create the directional shadow view");
    let point_view = point
      .sampled_view()
      .expect("failed to create the point shadow view");
    let spot_view = spot
      .sampled_view()
      .expect("failed to create the spot shadow view");

    eprintln!(
      "shadows: {} (dir {}x{}x{}, point {}x{}x{}, spot {}x{}x{})",
      if config.enabled { "on" } else { "off" },
      dir_res,
      dir_res,
      dir_layers,
      point_res,
      point_res,
      point_layers,
      spot_res,
      spot_res,
      spot_layers,
    );

    self.shadow_targets = Some(ShadowTargets {
      dir,
      point,
      spot,
      dir_view,
      point_view,
      spot_view,
    });
    self.shadow_sampler = Some(
      gpu
        .create_sampler(&SamplerDesc {
          // Linear depth filtering: the shaders' manual PCF then blends
          // neighbouring texels (D32 supports linear sampling on every
          // Vulkan desktop/mobile platform this engine targets), which is
          // what turns the 3x3 tap kernel into a soft penumbra instead of
          // a blocky nearest-quantised edge.
          mag_filter: vk::Filter::LINEAR,
          min_filter: vk::Filter::LINEAR,
          address_mode: vk::SamplerAddressMode::CLAMP_TO_EDGE,
          anisotropy_enable: false,
          max_anisotropy: 1.0,
          max_lod: 0.0,
        })
        .expect("failed to create the shadow sampler"),
    );
    // Targets start in DEPTH_ATTACHMENT layout (one-time creation transition).
    self.shadow_in_attachment_layout = true;
  }

  /// Bind the shadow atlases (and always-present dummies) into set 0.
  pub(crate) fn write_shadow_descriptors(&self) {
    let targets = self.shadow_targets.as_ref().expect("shadow targets");
    let sampler = self.shadow_sampler.as_ref().expect("shadow sampler");
    for set in &self.global_sets {
      set.write_image(6, &targets.dir_view, sampler);
      set.write_image(7, &targets.point_view, sampler);
      set.write_image(9, &targets.spot_view, sampler);
    }
  }

  pub(crate) fn shadow_renderables(&self) -> Vec<(Rc<MeshAsset>, Mat4)> {
    let mut renderables = Vec::new();
    for (global, _renderable, link) in self
      .scene
      .ecs
      .query::<(&GlobalTransform, &Renderable, &NodeLink)>()
      .iter()
    {
      if !self.scene.is_visible(link.0) {
        continue;
      }
      let Some(node) = self.scene.entity(link.0) else {
        continue;
      };
      let Some(mesh) = node.mesh.as_ref() else {
        continue;
      };

      if !node.cast_shadows {
        continue;
      }
      let Some(material) = node.material.as_ref() else {
        continue;
      };
      let material = material.borrow();
      if material.shader_name == "skybox" || material.is_transparent() {
        continue;
      }
      renderables.push((mesh.clone(), global.0));
    }
    renderables
  }

  /// Render every assigned shadow slot: the directional CSM (one layer per
  /// cascade), six face layers per point slot and one layer per spot slot.
  pub(crate) fn record_shadow_passes(
    &self,
    command_buffer: &CommandBuffer,
    slots: &ShadowSlots,
    splits: &[f32; CASCADE_COUNT],
  ) -> Result<()> {
    let Some(targets) = self.shadow_targets.as_ref() else {
      return Ok(());
    };
    let pipeline = self.pipelines.as_ref().expect("pipelines").shadow();
    let renderables = self.shadow_renderables();
    let near = self.shadow_config.near;

    // Directional: one cascade per atlas layer, matrices match the splits the
    // fragment shader selects by.
    if let Some(dir_light) = slots.directional {
      let far_margin = self.camera.far() * 0.5;
      let fit = cascade_shadow_matrices(
        self.camera.view(),
        self.camera.projection(),
        dir_light.direction,
        &self.shadow_config.cascade_fractions,
        far_margin,
        self.shadow_config.dir_resolution as f32,
      );
      // Guard against a scene configuring more cascades than the atlas has
      // layers; extra matrices stay identity and sample nothing.
      let layers = CASCADE_COUNT.min(splits.len());
      // flags.x == 0: the shadow shader keeps the rasterizer's ndc depth
      // (orthographic cascades are linear in view depth).
      let flags = [0.0; 4];
      for cascade in 0..layers {
        self.record_shadow_layer(
          command_buffer,
          pipeline,
          &targets.dir,
          cascade as u32,
          fit.matrices[cascade],
          flags,
          &renderables,
        )?;
      }
    }

    // Point: six 90-degree faces per slot, layers `slot * 6 + face`.  The
    // faces store the normalized ray distance (`dist / far`, written by the
    // shadow shader), so the sampling side can bias in world units instead
    // of perspective ndc depth — whose quadratic distance compression made
    // fixed window-depth biases detach shadow boundaries from their
    // casters.
    for (slot, light) in slots.points.iter().enumerate() {
      let Some(light) = light else { continue };
      // Same far `point_shadow_matrices` rasterizes with.
      let far = light.far.max(near + 0.1);
      // flags = [far, projection x/y scale, unused]: the cube faces use a
      // 90-degree perspective (scale 1.0), letting the vertex stage recover
      // the exact view-space position from the clip position.
      let flags = [far, 1.0, 1.0, 0.0];
      for (face, matrix) in point_shadow_matrices(light, near).iter().enumerate() {
        self.record_shadow_layer(
          command_buffer,
          pipeline,
          &targets.point,
          (slot * 6 + face) as u32,
          *matrix,
          flags,
          &renderables,
        )?;
      }
    }

    // Spot: one layer per slot, same normalized-ray-distance scheme as the
    // point faces; the flags carry the far and the spot frustum's x/y
    // projection scale.
    for (slot, light) in slots.spots.iter().enumerate() {
      let Some(light) = light else { continue };
      let far = if light.far > 0.0 {
        light.far
      } else {
        POINT_SHADOW_DEFAULT_FAR
      };
      let matrix = spot_shadow_matrix(light, near, far);
      // The vertex stage recovers the view-space position from the clip
      // position by dividing out the PROJECTION's x/y scale.  Taking the
      // scale from `matrix` (projection * view) would instead divide by the
      // view rotation and corrupt the ray distance written to `SV_Depth`.
      let (scale_x, scale_y) = spot_projection_scale(light);
      let flags = [far, scale_x, scale_y, 0.0];
      self.record_shadow_layer(
        command_buffer,
        pipeline,
        &targets.spot,
        slot as u32,
        matrix,
        flags,
        &renderables,
      )?;
    }

    Ok(())
  }

  /// One shadow render pass: clear the layer to 1.0, then draw every opaque
  /// renderable under `lightVP * model`.  `flags` mirrors the shader's
  /// `ShadowPush.flags`: `x` = far plane (> 0 selects the linear
  /// normalized-ray-distance depth mode), `y`/`z` = the projection's x/y
  /// view-space scale.
  pub(crate) fn record_shadow_layer(
    &self,
    command_buffer: &CommandBuffer,
    pipeline: &Pipeline,
    target: &ShadowTarget,
    layer: u32,
    light_vp: Mat4,
    flags: [f32; 4],
    renderables: &[(Rc<MeshAsset>, Mat4)],
  ) -> Result<()> {
    let Some(layer_view) = target.layer_view(layer) else {
      return Ok(());
    };
    let extent = target.extent();
    command_buffer.begin_rendering(None, [0.0; 4], Some(layer_view), 1.0, extent);
    command_buffer.set_viewport(extent);
    command_buffer.set_scissor(extent);
    command_buffer.bind_pipeline(pipeline);

    for (mesh, model) in renderables {
      let push = ShadowPush {
        light_vp: (light_vp * *model).to_cols_array_2d(),
        flags,
      };
      command_buffer.push_constants(
        pipeline,
        vk::ShaderStageFlags::VERTEX,
        0,
        bytemuck::bytes_of(&push),
      );
      command_buffer.bind_vertex_buffer(&mesh.vertex_buffer);
      if let Some(index_buffer) = &mesh.index_buffer {
        command_buffer.bind_index_buffer(index_buffer);
        command_buffer.draw_indexed(mesh.index_count);
      } else {
        command_buffer.draw(mesh.vertex_count);
      }
    }

    command_buffer.end_rendering();
    Ok(())
  }
}

pub(crate) fn cascade_splits(fractions: &[f32], near: f32, far: f32) -> [f32; CASCADE_COUNT] {
  let mut splits = [far; CASCADE_COUNT];
  for (split, cascade) in splits.iter_mut().zip(fractions) {
    *split = near + cascade.clamp(0.0, 1.0) * (far - near);
  }
  splits
}

/// Remap a GL-convention projection (z_ndc in [-1, 1]) to Vulkan's [0, 1]
/// window depth: `z_vk = 0.5 * z_gl + 0.5`.  Vulkan's viewport maps NDC z
/// straight to window depth (no GL fixed-function half-remap), so the shadow
/// shaders compare `depthRef = ndc.z` against exactly this mapping.
fn to_vulkan_depth(projection: Mat4) -> Mat4 {
  let remap = |c: Vec4| Vec4::new(c.x, c.y, 0.5 * (c.z + c.w), c.w);
  Mat4::from_cols(
    remap(projection.x_axis),
    remap(projection.y_axis),
    remap(projection.z_axis),
    remap(projection.w_axis),
  )
}

/// One directional light's cascade fit: the lookup matrices plus the
/// per-cascade data the fragment shader needs to scale PCSS kernels from
/// stored depths back into world units.
pub(crate) struct CascadeFit {
  /// World → light clip space per cascade.
  pub(crate) matrices: [Mat4; CASCADE_COUNT],
  /// World size of one cascade texel (after snapping).
  pub(crate) texel_world: [f32; CASCADE_COUNT],
  /// Light-view far plane per cascade (ndc z = 1; the near is the shared
  /// `CASCADE_NEAR` constant).
  pub(crate) far: [f32; CASCADE_COUNT],
}

/// Light-view near plane shared by every cascade (see
/// `cascade_shadow_matrices`); the shader mirrors this value.
pub(crate) const CASCADE_NEAR: f32 = 0.1;

/// Build the CSM matrices for the shadow-casting directional light.
///
/// Each cascade's frustum band is unprojected from the main camera
/// (`proj * view` inverse, GL convention — with glam's column-vector
/// convention the projection is applied after the view), fitted with a
/// `look_at_rh` +
/// ortho projection along the light direction (remapped to Vulkan's
/// z_ndc in [0, 1]), and written to the atlas layer with the same index the
/// fragment shader selects by view depth.  `resolution` is the cascade
/// atlas width in texels; the fitted box is snapped to that texel grid so
/// shadow edges stay put while the camera moves.
pub(crate) fn cascade_shadow_matrices(
  view: Mat4,
  proj: Mat4,
  direction: Vec3,
  fractions: &[f32],
  far_margin: f32,
  resolution: f32,
) -> CascadeFit {
  let inv_view_proj = (proj * view).inverse();
  let corner_ndc = [
    [-1.0, -1.0, -1.0],
    [1.0, -1.0, -1.0],
    [-1.0, 1.0, -1.0],
    [1.0, 1.0, -1.0],
    [-1.0, -1.0, 1.0],
    [1.0, -1.0, 1.0],
    [-1.0, 1.0, 1.0],
    [1.0, 1.0, 1.0],
  ];
  let corners: [Vec3; 8] = corner_ndc.map(|corner| {
    let clip = inv_view_proj * Vec4::new(corner[0], corner[1], corner[2], 1.0);
    clip.truncate() / clip.w
  });

  let up = if direction.dot(Vec3::Y).abs() > 0.99 {
    Vec3::Z
  } else {
    Vec3::Y
  };

  let mut matrices = [Mat4::IDENTITY; CASCADE_COUNT];
  let mut texel_world = [0.0f32; CASCADE_COUNT];
  let mut cascades_far = [0.0f32; CASCADE_COUNT];
  for (cascade, matrix) in matrices.iter_mut().enumerate() {
    let fraction = fractions.get(cascade).copied().unwrap_or(1.0);
    // The shader selects cascade i for view depths in
    // `(split[i-1], split[i]]`, so cascade i's box must span exactly that
    // band: near corners at the previous split, far corners at this one.
    let previous = if cascade == 0 {
      0.0
    } else {
      fractions
        .get(cascade - 1)
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0)
    };
    let mut band = [Vec3::ZERO; 8];
    for index in 0..4 {
      band[index] = corners[index].lerp(corners[index + 4], previous);
      band[index + 4] = corners[index].lerp(corners[index + 4], fraction);
    }

    let center = band.iter().fold(Vec3::ZERO, |sum, point| sum + *point) / 8.0;
    // The light eye sits up-sun of the band center.  A fixed distance cannot
    // work: when the camera looks away from the sun, the band's far corners
    // reach up to the band radius toward the light, and any band part behind
    // the eye is clipped at the near plane — the fragment shader then treats
    // those fragments as lit (`ndc.z < 0`), so shadows vanish in a region
    // that sweeps across the scene as the camera rotates.  Push the eye back
    // past the band radius plus the depth margin, which also keeps casters
    // between the light and the band inside the map.
    let radius = band
      .iter()
      .map(|point| (*point - center).length())
      .fold(0.0f32, f32::max);
    let back = radius + far_margin.max(1.0);
    let light_view = gl_view::look_at_mat4(center - direction * back, center, up);

    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    for point in band {
      let view_pos = light_view * point.extend(1.0);
      min = min.min(view_pos.truncate());
      max = max.max(view_pos.truncate());
    }

    // Snap the ortho box to a texel grid anchored at the world origin.  The
    // light view's rotation is fixed by the light direction and up vector, so
    // this keeps the shadow texel grid glued to the world as the camera
    // moves; without it the box slides continuously and shadow edges shimmer
    // under the PCF kernel.  The world origin's view-space xy (`anchor`) is
    // the translation the grid is quantized against.
    let texel_x = (max.x - min.x) / resolution.max(1.0);
    let texel_y = (max.y - min.y) / resolution.max(1.0);
    if texel_x > 0.0 && texel_y > 0.0 {
      let anchor = light_view.transform_point3(Vec3::ZERO);
      min.x = anchor.x + ((min.x - anchor.x) / texel_x).floor() * texel_x;
      max.x = anchor.x + ((max.x - anchor.x) / texel_x).ceil() * texel_x;
      min.y = anchor.y + ((min.y - anchor.y) / texel_y).floor() * texel_y;
      max.y = anchor.y + ((max.y - anchor.y) / texel_y).ceil() * texel_y;
    }

    // Light view space is right-handed: visible points have negative z.
    let far = (-min.z + far_margin).max(CASCADE_NEAR + 1.0);
    let light_proj = to_vulkan_depth(gl_proj::opengl::orthographic(
      min.x - 1.0,
      max.x + 1.0,
      min.y - 1.0,
      max.y + 1.0,
      CASCADE_NEAR,
      far,
    ));
    *matrix = light_proj * light_view;
    // The snapped box spans exactly `n` texels along x/y, so one texel is
    // the box width over the resolution — the world scale the PCSS shader
    // converts penumbra radii with.
    texel_world[cascade] = (max.x - min.x) / resolution.max(1.0);
    cascades_far[cascade] = far;
  }
  CascadeFit {
    matrices,
    texel_world,
    far: cascades_far,
  }
}

/// The spot projection's x/y view-space scales: `1 / tan(halfFov)` for a
/// square (aspect 1) frustum.  The shadow vertex stage divides clip x/y by
/// these to rebuild the view-space ray for the linear-distance depth.
pub(crate) fn spot_projection_scale(light: &ShadowLight) -> (f32, f32) {
  let half = light.outer_degrees.to_radians();
  let scale = 1.0 / half.tan().max(1e-6);
  (scale, scale)
}

/// World → light clip space for one shadowed spot light: perspective at
/// twice the outer cone angle, Vulkan-style depth (z_ndc in [0, 1]).
pub(crate) fn spot_shadow_matrix(light: &ShadowLight, near: f32, far: f32) -> Mat4 {
  let fov = light.outer_degrees.to_radians() * 2.0;
  let view = gl_view::look_at_mat4(
    light.position,
    light.position + light.direction,
    spot_up(light.direction),
  );
  to_vulkan_depth(gl_proj::opengl::perspective(fov, 1.0, near, far)) * view
}

/// The six face view-projections of a point-light shadow slot.  Face i uses
/// the shared `FACE_*` basis, so the fragment shader's manual uv mapping
/// matches the rasterised face exactly.
pub(crate) fn point_shadow_matrices(light: &ShadowLight, near: f32) -> [Mat4; 6] {
  let far = light.far.max(near + 0.1);
  let proj = to_vulkan_depth(gl_proj::opengl::perspective(
    std::f32::consts::FRAC_PI_2,
    1.0,
    near,
    far,
  ));
  let mut matrices = [Mat4::IDENTITY; 6];
  for (face, matrix) in matrices.iter_mut().enumerate() {
    let view = gl_view::look_at_mat4(
      light.position,
      light.position + FACE_FORWARDS[face],
      FACE_UPS[face],
    );
    *matrix = proj * view;
  }
  matrices
}

/// An up vector that is never parallel to `direction`.
pub(crate) fn spot_up(direction: Vec3) -> Vec3 {
  if direction.dot(Vec3::Y).abs() > 0.99 {
    Vec3::Z
  } else {
    Vec3::Y
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use basis::{EulerRot, Quat};

  /// The shadow vertex stage divides clip x/y by the spot push-constant
  /// scales to recover the view-space ray for `SV_Depth`.  Those scales must
  /// be the projection's, not the view-projection's (the sampling side
  /// projects with the full matrix).
  #[test]
  fn spot_scales_match_the_projection() {
    let light = ShadowLight {
      position: Vec3::ZERO,
      direction: Vec3::NEG_Z,
      far: 20.0,
      outer_degrees: 30.0,
      angular_size: 0.0,
      penumbra_max: 0.0,
    };
    let matrix = spot_shadow_matrix(&light, 0.05, 20.0);
    let (scale_x, scale_y) = spot_projection_scale(&light);
    assert!((matrix.x_axis.x - scale_x).abs() < 1e-5);
    assert!((matrix.y_axis.y - scale_y).abs() < 1e-5);
    let expected = 1.0 / 30.0f32.to_radians().tan();
    assert!((scale_x - expected).abs() < 1e-5);
  }

  /// Every point of a cascade's frustum band must project strictly inside
  /// the cascade's own [0, 1] depth window and xy frustum.  A band part
  /// behind the light eye is clipped at the near plane and the fragment
  /// shader treats `ndc.z < 0` as lit, so shadows vanish in a region that
  /// sweeps across the scene as the camera rotates — this once happened
  /// with a fixed 50-unit eye offset while the camera looked away from the
  /// sun: the widest cascade's far corners reach ~86 units toward the light
  /// at a 55-degree fov and far 100, nearly double that offset.
  #[test]
  fn cascade_bands_project_inside_their_light_frustum() {
    // Demo-scene sun: rotation (-45, -30, 0), YXZ.
    let direction =
      Quat::from_euler(EulerRot::YXZ, (-30f32).to_radians(), (-45f32).to_radians(), 0.0)
        * (-Vec3::Z);
    let eye = Vec3::new(-4.0, 8.0, -2.5);
    let fractions = [0.05, 0.2, 0.55, 1.0];

    // Sweep a grid of camera orientations (the violating orientation is a
    // region, not a single pose: the camera looking away from the sun puts
    // band corners far up-sun of the frustum center).
    for yaw_deg in (0..360).step_by(30) {
      for pitch_deg in (-75..=75).step_by(15) {
        let forward = Quat::from_euler(
          EulerRot::YXZ,
          (yaw_deg as f32).to_radians(),
          (pitch_deg as f32).to_radians(),
          0.0,
        ) * (-Vec3::Z);
        let view = gl_view::look_at_mat4(eye, eye + forward, Vec3::Y);
        let proj = gl_proj::opengl::perspective(55f32.to_radians(), 0.889, 0.1, 100.0);
        assert_bands_fit(
          view,
          proj,
          direction,
          &fractions,
          100.0 * 0.5,
          2048.0,
          &format!("yaw {yaw_deg}, pitch {pitch_deg}"),
        );
      }
    }
  }

  /// Build the cascade matrices for one camera pose and check that every
  /// band corner projects inside the cascade's light frustum.
  fn assert_bands_fit(
    view: Mat4,
    proj: Mat4,
    direction: Vec3,
    fractions: &[f32; 4],
    far_margin: f32,
    resolution: f32,
    pose: &str,
  ) {
    let matrices = cascade_shadow_matrices(view, proj, direction, fractions, far_margin, resolution)
      .matrices;

    // Replicate the band construction to probe its corners.
    let inv_view_proj = (proj * view).inverse();
    let corner_ndc = [
      [-1.0, -1.0, -1.0],
      [1.0, -1.0, -1.0],
      [-1.0, 1.0, -1.0],
      [1.0, 1.0, -1.0],
      [-1.0, -1.0, 1.0],
      [1.0, -1.0, 1.0],
      [-1.0, 1.0, 1.0],
      [1.0, 1.0, 1.0],
    ];
    let corners: [Vec3; 8] = corner_ndc.map(|corner| {
      let clip = inv_view_proj * Vec4::new(corner[0], corner[1], corner[2], 1.0);
      clip.truncate() / clip.w
    });

    for (cascade, matrix) in matrices.iter().enumerate() {
      let previous = if cascade == 0 { 0.0 } else { fractions[cascade - 1] };
      let fraction = fractions[cascade];
      for index in 0..4 {
        for t in [previous, fraction] {
          let point = corners[index].lerp(corners[index + 4], t);
          let clip = *matrix * point.extend(1.0);
          let ndc = clip.truncate() / clip.w;
          assert!(
            ndc.z > 0.0 && ndc.z < 1.0,
            "{pose}: cascade {cascade} corner {index} at t={t} projects to ndc.z {}",
            ndc.z
          );
          assert!(
            ndc.x.abs() <= 1.0 + 1e-3 && ndc.y.abs() <= 1.0 + 1e-3,
            "{pose}: cascade {cascade} corner {index} at t={t} projects to ndc.xy ({}, {})",
            ndc.x,
            ndc.y
          );
        }
      }
    }
  }
}
