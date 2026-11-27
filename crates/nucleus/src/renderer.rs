//! Initialization, descriptor setup and the frame loop (shadow passes,
//! UI, HDR scene pass, composite), all with dynamic-rendering barriers.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use basis::{Mat4, Vec3};
use bytemuck;
use lumen::ShaderRegistry;
use machina::{
  AcquireStatus, Buffer, CommandBuffer, Context, DescriptorBinding, DescriptorPool, DescriptorSet,
  DescriptorSetLayout, Gpu, Image, ImageDesc, ImageView, ImageViewDesc, MemoryKind, PresentStatus,
  QueryPool, RenderTarget, SamplerDesc, vk,
};
use memoria::{AlphaMode, AssetManager, Environment};
use petra::winit::{event_loop::ActiveEventLoop, keyboard::KeyCode};

use scaena::{EcsEntity, GlobalTransform, Light, LightKind, NodeLink, Renderable};
use vigil::{DebugStats, Overlay};
use vista::Camera;

use crate::Engine;
use crate::physics::step_physics;
use crate::shadows::{
  CASCADE_COUNT, POINT_SHADOW_COUNT, POINT_SHADOW_DEFAULT_FAR, POINT_SHADOW_LAYERS,
  SPOT_SHADOW_COUNT, ShadowLight, ShadowSlots, cascade_shadow_matrices, cascade_splits,
  point_shadow_matrices, spot_shadow_matrix,
};
use crate::uniforms::{
  GlobalUniforms, LightGpu, MATERIAL_TEXTURE_HEAP, MAX_FRAMES_IN_FLIGHT, MAX_LIGHTS, PushConstants,
};

/// Scene loaded when `CONCORDIA_SCENE` is unset, resolved relative to the
/// assets directory.  Falls back to the built-in demo scene when absent.
pub(crate) const DEFAULT_SCENE_PATH: &str = "scenes/demo.ron";

/// Offscreen resources for temporal shadow accumulation.
///
/// The frame loop keeps `MAX_FRAMES_IN_FLIGHT = 2` submissions running, so a
/// frame may never touch what the immediately preceding frame touched (that
/// submission may still be executing).  Four rotated slots break every race:
/// frame N samples slot `N−2 mod 4`, whose writer is frame N−2 — the same
/// slot frame N fence-waits on, hence provably complete — while frame N's
/// write targets slot `N mod 4`, untouched by the in-flight frame N−1 (which
/// reads N−3 and writes N−1).
pub(crate) struct ShadowTemporal {
  gpu: Arc<Gpu>,
  pub(crate) history: [Image; SHADOW_HISTORY_SLOTS],
  /// Full-array views (one layer per shadowed light) — the sampled
  /// descriptor of the slot being read.
  pub(crate) history_views: [ImageView; SHADOW_HISTORY_SLOTS],
  /// Per-layer 2D views — the colour attachments of the slot being written.
  pub(crate) history_layer_views: [[ImageView; SHADOW_HISTORY_LAYERS];
    SHADOW_HISTORY_SLOTS],
  /// `depth_copies[i]` holds the scene depth as frame i found it (i.e. the
  /// previous frame's rasterised depth).  Frame N samples the copy made at
  /// frame N−2, matching the history written by that same frame.
  pub(crate) depth_copies: [Image; SHADOW_HISTORY_SLOTS],
  pub(crate) depth_copy_views: [ImageView; SHADOW_HISTORY_SLOTS],
}

pub(crate) const SHADOW_HISTORY_SLOTS: usize = 4;
/// History array layers: 1 = CSM, then one per spot slot, then per point
/// slot (mirrors `shadows.slang`'s `temporalVis` layer indices).
pub(crate) const SHADOW_HISTORY_LAYERS: usize = 1 + SPOT_SHADOW_COUNT + POINT_SHADOW_COUNT;

impl ShadowTemporal {
  pub(crate) fn new(gpu: &Arc<Gpu>, width: u32, height: u32) -> Result<Self> {
    let extent = vk::Extent2D {
      width: width.max(1),
      height: height.max(1),
    };
    let history_desc = ImageDesc::new(
      extent.width,
      extent.height,
      vk::Format::R16_SFLOAT,
      vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
    )
    .layers(SHADOW_HISTORY_LAYERS as u32);
    let mut history = Vec::with_capacity(SHADOW_HISTORY_SLOTS);
    let mut history_views = Vec::with_capacity(SHADOW_HISTORY_SLOTS);
    let mut history_layer_views = Vec::with_capacity(SHADOW_HISTORY_SLOTS);
    for _ in 0..SHADOW_HISTORY_SLOTS {
      let image = gpu.create_image(&history_desc)?;
      // Sampled side: the whole array (the shader picks a layer in uvw).
      let view = gpu.create_image_view(&ImageViewDesc {
        view_type: vk::ImageViewType::TYPE_2D_ARRAY,
        layer_count: SHADOW_HISTORY_LAYERS as u32,
        ..ImageViewDesc::new(&image)
      })?;
      // Attachment side: one single-layer 2D view per layer (`layer_count`
      // defaults to the image's full count, which would be invalid here).
      let layers: [ImageView; SHADOW_HISTORY_LAYERS] =
        core::array::from_fn(|layer| {
          gpu.create_image_view(&ImageViewDesc {
            base_array_layer: layer as u32,
            layer_count: 1,
            ..ImageViewDesc::new(&image)
          })
          .expect("history layer view")
        });
      history.push(image);
      history_views.push(view);
      history_layer_views.push(layers);
    }
    let depth_desc = ImageDesc::new(
      extent.width,
      extent.height,
      vk::Format::D32_SFLOAT,
      vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
    );
    let mut depth_copies = Vec::with_capacity(SHADOW_HISTORY_SLOTS);
    let mut depth_copy_views = Vec::with_capacity(SHADOW_HISTORY_SLOTS);
    for _ in 0..SHADOW_HISTORY_SLOTS {
      let image = gpu.create_image(&depth_desc)?;
      let view = gpu.create_image_view(&ImageViewDesc {
        image: image.raw(),
        view_type: vk::ImageViewType::TYPE_2D,
        format: vk::Format::D32_SFLOAT,
        aspect: vk::ImageAspectFlags::DEPTH,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
      })?;
      depth_copies.push(image);
      depth_copy_views.push(view);
    }
    let history: [Image; SHADOW_HISTORY_SLOTS] = match history.try_into() {
      Ok(images) => images,
      Err(_) => {
        return Err(anyhow::anyhow!(
          "expected {SHADOW_HISTORY_SLOTS} history images"
        ))
      }
    };
    let history_views: [ImageView; SHADOW_HISTORY_SLOTS] = match history_views.try_into() {
      Ok(views) => views,
      Err(_) => {
        return Err(anyhow::anyhow!(
          "expected {SHADOW_HISTORY_SLOTS} history views"
        ))
      }
    };
    let history_layer_views: [[ImageView; SHADOW_HISTORY_LAYERS]; SHADOW_HISTORY_SLOTS] =
      match history_layer_views.try_into() {
        Ok(views) => views,
        Err(_) => {
          return Err(anyhow::anyhow!(
            "expected {SHADOW_HISTORY_SLOTS} history layer-view sets"
          ))
        }
      };
    let depth_copies: [Image; SHADOW_HISTORY_SLOTS] = match depth_copies.try_into() {
      Ok(images) => images,
      Err(_) => {
        return Err(anyhow::anyhow!(
          "expected {SHADOW_HISTORY_SLOTS} depth copy images"
        ))
      }
    };
    let depth_copy_views: [ImageView; SHADOW_HISTORY_SLOTS] = match depth_copy_views.try_into() {
      Ok(views) => views,
      Err(_) => {
        return Err(anyhow::anyhow!(
          "expected {SHADOW_HISTORY_SLOTS} depth copy views"
        ))
      }
    };
    Ok(Self {
      gpu: gpu.clone(),
      history,
      history_views,
      history_layer_views,
      depth_copies,
      depth_copy_views,
    })
  }

  /// Recreate the images at a new size (history contents are invalidated,
  /// which the depth rejection tolerates for one frame).
  pub(crate) fn resize(&mut self, width: u32, height: u32) -> Result<()> {
    let extent = vk::Extent2D {
      width: width.max(1),
      height: height.max(1),
    };
    let history_desc = ImageDesc::new(
      extent.width,
      extent.height,
      vk::Format::R16_SFLOAT,
      vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
    )
    .layers(SHADOW_HISTORY_LAYERS as u32);
    let depth_desc = ImageDesc::new(
      extent.width,
      extent.height,
      vk::Format::D32_SFLOAT,
      vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
    );
    for slot in 0..SHADOW_HISTORY_SLOTS {
      self.history[slot] = self.gpu.create_image(&history_desc)?;
      self.history_views[slot] = self.gpu.create_image_view(&ImageViewDesc {
        view_type: vk::ImageViewType::TYPE_2D_ARRAY,
        layer_count: SHADOW_HISTORY_LAYERS as u32,
        ..ImageViewDesc::new(&self.history[slot])
      })?;
      for layer in 0..SHADOW_HISTORY_LAYERS {
        self.history_layer_views[slot][layer] =
          self.gpu.create_image_view(&ImageViewDesc {
            base_array_layer: layer as u32,
            layer_count: 1,
            ..ImageViewDesc::new(&self.history[slot])
          })?;
      }
      self.depth_copies[slot] = self.gpu.create_image(&depth_desc)?;
      self.depth_copy_views[slot] = self.gpu.create_image_view(&ImageViewDesc {
        image: self.depth_copies[slot].raw(),
        view_type: vk::ImageViewType::TYPE_2D,
        format: vk::Format::D32_SFLOAT,
        aspect: vk::ImageAspectFlags::DEPTH,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
      })?;
    }
    Ok(())
  }
}

impl Engine {
  fn irradiance_sh_uniforms(&self) -> [[f32; 4]; 9] {
    if let Some(ambient) = self.ambient {
      let mut sh = [[0.0; 4]; 9];
      let scale = 1.0 / 0.282095;
      sh[0] = [ambient.x * scale, ambient.y * scale, ambient.z * scale, 0.0];
      sh
    } else if let Some(environment) = self.environment.as_ref() {
      environment.irradiance_sh
    } else {
      [[0.0; 4]; 9]
    }
  }

  /// Pack every scene light into the per-frame storage buffer and hand out
  /// shadow slots.
  ///
  /// The scene's legacy global directional (edited by the inspector) becomes
  /// light 0; every `Light` component follows in ECS order.  Spot and
  /// directional lights aim along their node's local `-Z`.  The first
  /// shadow-casting directional owns the CSM atlas; the first two shadowed
  /// point and spot lights take their atlases' slots.  Slot assignment is
  /// respected by `draw_frame`, which renders the matching shadow passes.
  fn light_uniforms(&self) -> (u32, [LightGpu; MAX_LIGHTS], ShadowSlots) {
    struct Entry {
      gpu: LightGpu,
      kind: LightKind,
      cast_shadows: bool,
      shadow_far: f32,
      outer_degrees: f32,
      /// PCSS emitter size (degrees) and penumbra cap (world units),
      /// resolved per light by the scene loader.
      angular_size: f32,
      penumbra_max: f32,
      position: Vec3,
      direction: Vec3,
    }

    let mut entries: Vec<Entry> = Vec::with_capacity(MAX_LIGHTS);

    if self.scene.global_light_color.length_squared() > 0.0 {
      let direction = -self.scene.global_light_dir;
      entries.push(Entry {
        gpu: LightGpu {
          // `lightDir` is where the light comes from; shine the other way.
          position_intensity: [0.0, 0.0, 0.0, 1.0],
          direction_type: [
            direction.x,
            direction.y,
            direction.z,
            LightGpu::TYPE_DIRECTIONAL,
          ],
          color_range: [
            self.scene.global_light_color.x,
            self.scene.global_light_color.y,
            self.scene.global_light_color.z,
            0.0,
          ],
          params: [0.0, 0.0, -1.0, 0.0],
        },
        kind: LightKind::Directional,
        // The scene sun casts shadows whenever shadows are enabled.
        cast_shadows: true,
        shadow_far: 0.0,
        outer_degrees: 0.0,
        angular_size: 0.0,
        penumbra_max: 0.0,
        position: Vec3::ZERO,
        direction,
      });
    }

    let mut query = self.scene.ecs.query::<(&GlobalTransform, &Light)>();
    for (global, light) in query.iter() {
      if entries.len() >= MAX_LIGHTS {
        eprintln!("scene: more than {MAX_LIGHTS} lights, dropping the rest");
        break;
      }

      // glam returns (scale, rotation, translation).
      let (_, rotation, position) = global.0.to_scale_rotation_translation();
      // Spot and directional lights aim along local -Z.
      let direction = rotation * (-Vec3::Z);
      let color_range = [
        light.color.x,
        light.color.y,
        light.color.z,
        light.range.max(0.0),
      ];
      let (cos_inner, cos_outer, kind) = match light.kind {
        LightKind::Point => (0.0, 0.0, LightGpu::TYPE_POINT),
        LightKind::Spot => (
          light.inner_degrees.to_radians().cos(),
          light.outer_degrees.to_radians().cos(),
          LightGpu::TYPE_SPOT,
        ),
        LightKind::Directional => (0.0, 0.0, LightGpu::TYPE_DIRECTIONAL),
      };

      entries.push(Entry {
        gpu: LightGpu {
          position_intensity: [position.x, position.y, position.z, light.intensity],
          direction_type: [direction.x, direction.y, direction.z, kind],
          color_range,
          params: [cos_inner, cos_outer, -1.0, 0.0],
        },
        kind: light.kind,
        cast_shadows: light.cast_shadows,
        shadow_far: light.shadow_far,
        outer_degrees: light.outer_degrees,
        angular_size: light.shadow_angular_size,
        penumbra_max: light.shadow_penumbra_max,
        position,
        direction,
      });
    }

    let mut slots = ShadowSlots::default();
    let mut point_slot = 0usize;
    let mut spot_slot = 0usize;
    let mut csm_taken = false;
    for entry in &mut entries {
      let has_free_slot = match entry.kind {
        LightKind::Directional => !csm_taken,
        LightKind::Point => point_slot < POINT_SHADOW_COUNT,
        LightKind::Spot => spot_slot < SPOT_SHADOW_COUNT,
      };
      if !self.shadow_config.enabled || !entry.cast_shadows || !has_free_slot {
        continue;
      }

      let shadow_light = ShadowLight {
        position: entry.position,
        direction: entry.direction,
        far: 0.0,
        outer_degrees: entry.outer_degrees,
        angular_size: entry.angular_size,
        penumbra_max: entry.penumbra_max,
      };
      match entry.kind {
        LightKind::Directional => {
          entry.gpu.params[2] = 0.0;
          slots.directional = Some(shadow_light);
          csm_taken = true;
        }
        LightKind::Point => {
          // Scene-authored far plane, falling back to the light's range and
          // finally the engine default.
          let far = if entry.shadow_far > 0.0 {
            entry.shadow_far
          } else {
            entry.gpu.color_range[3]
          };
          let far = if far > 0.0 {
            far
          } else {
            POINT_SHADOW_DEFAULT_FAR
          };
          entry.gpu.params[2] = point_slot as f32;
          entry.gpu.params[3] = far;
          if point_slot == 0 {
            self.point_shadow_far.set(far);
          }
          slots.points[point_slot] = Some(ShadowLight {
            far,
            ..shadow_light
          });
          point_slot += 1;
        }
        LightKind::Spot => {
          // Same fallback chain as point lights: scene-authored far, then
          // the light's range, then the engine default.  The GPU copy
          // carries the resolved far so the lookup un-normalizes with the
          // same value the atlas was rasterized with.
          let far = if entry.shadow_far > 0.0 {
            entry.shadow_far
          } else {
            entry.gpu.color_range[3]
          };
          let far = if far > 0.0 {
            far
          } else {
            POINT_SHADOW_DEFAULT_FAR
          };
          entry.gpu.params[2] = spot_slot as f32;
          entry.gpu.params[3] = far;
          slots.spots[spot_slot] = Some(ShadowLight {
            far,
            ..shadow_light
          });
          spot_slot += 1;
        }
      }
    }

    let mut lights = [LightGpu::disabled(); MAX_LIGHTS];
    for (index, entry) in entries.iter().enumerate() {
      lights[index] = entry.gpu;
    }
    (entries.len() as u32, lights, slots)
  }

  /// Create the three shadow atlases from the scene's `ShadowConfig`.
  ///
  /// Created after the scene load because every parameter here is authored by
  /// the scene.  When shadows are disabled, tiny one-layer dummies keep the
  /// descriptor bindings valid without ever being sampled.
  pub(crate) fn initialize(&mut self, event_loop: &ActiveEventLoop) {
    let window = petra::create_window(event_loop, "Concordia – Scene", 800.0, 600.0);

    use petra::winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
    let context = Context::new(
      window
        .display_handle()
        .expect("window has no display handle")
        .as_raw(),
      window
        .window_handle()
        .expect("window has no window handle")
        .as_raw(),
      window.inner_size().width.max(1),
      window.inner_size().height.max(1),
    )
    .expect("failed to initialize Vulkan");

    // Show the window immediately: on Wayland a surface stays invisible until
    // its first buffer present, and the asset load below blocks the thread for
    // seconds.  One cleared frame is enough to make it appear.
    let _ = context.present_clear([0.0, 0.0, 0.0, 1.0]);

    let assets = AssetManager::new(context.gpu_arc()).expect("failed to create asset manager");

    self.camera = Camera::new();
    self
      .camera
      .look_at(Vec3::new(0.2, 1.5, 6.5), Vec3::new(0.9, 1.0, 0.0), Vec3::Y);
    let extent = context.swapchain_extent();
    self.camera.set_perspective(
      self.camera_fov,
      extent.width as f32 / extent.height.max(1) as f32,
      self.camera_near,
      self.camera_far,
    );

    self.assets = Some(assets);

    // The scene to load: `CONCORDIA_SCENE` overrides, otherwise the feature
    // demo (`scenes/demo.ron`).  When neither file exists the built-in demo
    // scene is the fallback.
    let scene_path = match std::env::var("CONCORDIA_SCENE") {
      Ok(path) if !path.is_empty() => Some(basis::asset(&path)),
      _ => {
        let default = basis::asset(DEFAULT_SCENE_PATH);
        default.exists().then_some(default)
      }
    };

    // Peek at the scene's environment flags before allocating descriptors:
    // a sealed indoor scene (`skybox = false`, `lighting = false`) has no use
    // for the HDRI, and decoding 8.4M pixels plus building the mip chain is
    // several seconds of startup that such scenes simply skip.  The built-in
    // demo scene always uses the sky, so it loads the environment.
    let mut needs_hdri = true;
    if let Some(path) = &scene_path
      && let Ok(document) = tabula::parse_file(path)
    {
      needs_hdri = document.environment.skybox || document.environment.lighting;
    }

    self
      .create_descriptors(&context, needs_hdri)
      .expect("failed to create descriptors");

    let scene_target = RenderTarget::new(
      &context.gpu_arc(),
      extent.width,
      extent.height,
      vk::Format::R16G16B16A16_SFLOAT,
      Some(vk::Format::D32_SFLOAT),
    )
    .expect("failed to create the scene target");

    // Temporal shadow accumulation: per-slot history + previous-frame depth.
    let shadow_temporal =
      ShadowTemporal::new(&context.gpu_arc(), extent.width, extent.height)
        .expect("failed to create the shadow history targets");
    let shadow_history_sampler = context
      .gpu_arc()
      .create_sampler(&SamplerDesc {
        mag_filter: vk::Filter::LINEAR,
        min_filter: vk::Filter::LINEAR,
        address_mode: vk::SamplerAddressMode::CLAMP_TO_EDGE,
        anisotropy_enable: false,
        max_anisotropy: 1.0,
        max_lod: 0.0,
      })
      .expect("failed to create the shadow history sampler");
    self.shadow_temporal = Some(shadow_temporal);
    self.shadow_history_sampler = Some(shadow_history_sampler);
    self.shadow_history_shader_layout = [false; SHADOW_HISTORY_SLOTS];
    self.shadow_depth_copy_shader_layout = [false; SHADOW_HISTORY_SLOTS];

    let composite_bindings = [0u32, 1].map(|binding| {
      DescriptorBinding::new(
        binding,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      )
    });
    let composite_layout = DescriptorSetLayout::new(context.gpu_arc(), &composite_bindings)
      .expect("failed to create the composite layout");
    let composite_sampler = context
      .gpu()
      .create_sampler(&SamplerDesc {
        mag_filter: vk::Filter::LINEAR,
        min_filter: vk::Filter::LINEAR,
        address_mode: vk::SamplerAddressMode::CLAMP_TO_EDGE,
        anisotropy_enable: false,
        max_anisotropy: 1.0,
        max_lod: vk::LOD_CLAMP_NONE,
      })
      .expect("failed to create the composite sampler");

    // One timestamp pool per frame slot: slot f's queries are read at the
    // start of the next use of slot f, after the fence wait has proven the
    // recording submission completed.
    let timestamp_pools: Vec<_> = (0..MAX_FRAMES_IN_FLIGHT)
      .map(|_| {
        Arc::new(QueryPool::new(&context.gpu_arc(), 8).expect("failed to create query pool"))
      })
      .collect();
    self.timestamp_pools = timestamp_pools;

    match scene_path {
      Some(path) => {
        self
          .setup_scene_from_file(&path)
          .unwrap_or_else(|error| panic!("failed to load scene {}: {error:#}", path.display()));
        eprintln!("scene: {} loaded", path.display());
      }
      None => self.setup_scene().expect("failed to build the scene"),
    }

    // Shadow atlases come after the scene load: their resolutions, split
    // fractions and near plane are authored by the scene, not engine
    // constants.  Scenes without shadows get tiny dummy targets so bindings
    // 6-9 always reference valid images.
    self.create_shadow_targets(&context);

    self.pipelines = Some(
      ShaderRegistry::new(
        &context,
        self.global_layout.as_ref().unwrap(),
        self.bindless_layout.as_ref().unwrap(),
        &composite_layout,
        context.swapchain_format(),
      )
      .expect("failed to create pipelines"),
    );
    self.write_shadow_descriptors();
    self.write_temporal_descriptors(0);
    // `CONCORDIA_NO_UI` skips the overlay entirely: no UI descriptor set, no
    // UI pass.  The composite pass only ever reads the scene colour.
    let no_ui = std::env::var_os("CONCORDIA_NO_UI").is_some();
    let overlay = (!no_ui)
      .then(|| Overlay::new(&context, &window))
      .transpose()
      .expect("failed to create overlay");

    let descriptor_pool = self.descriptor_pool.as_ref().unwrap();
    let composite_set = descriptor_pool
      .allocate(&composite_layout)
      .expect("failed to allocate the composite set");
    composite_set.write_image(0, scene_target.color_view(), &composite_sampler);

    let ui_set = overlay.as_ref().map(|overlay| {
      let set = descriptor_pool
        .allocate(&composite_layout)
        .expect("failed to allocate the UI set");
      set.write_image(0, overlay.ui_view(), &composite_sampler);
      set
    });

    self.scene_target = Some(scene_target);
    self.composite_layout = Some(composite_layout);
    self.composite_sampler = Some(composite_sampler);
    self.composite_set = Some(composite_set);
    self.ui_set = ui_set;
    self.overlay = overlay;

    self.context = Some(context);
    self.window = Some(window);
    self.last_frame = Instant::now();
  }

  /// Bind the temporal shadow targets into set 0's bindings 10/11.  `counter`
  /// is the absolute frame number being recorded: its set samples the slots
  /// written at counter−2 (the four-rotation keeps those fence-proven
  /// complete; see `ShadowTemporal`).  Called every frame before the frame's
  /// command buffer is recorded — the set finished its previous use two
  /// submissions ago (fence-waited).
  ///
  /// The rotation MUST use the absolute counter, not the 0/1 frame slot:
  /// with the slot index the writes would only ever touch two of the four
  /// images while the reads sampled the other two (always empty).
  pub(crate) fn write_temporal_descriptors(&self, counter: u64) {
    let temporal = self.shadow_temporal.as_ref().expect("shadow temporal");
    let sampler = self.shadow_history_sampler.as_ref().expect("history sampler");
    let read_slot = ((counter + 2) % SHADOW_HISTORY_SLOTS as u64) as usize;
    let set = &self.global_sets[(counter % MAX_FRAMES_IN_FLIGHT as u64) as usize];
    set.write_image(10, &temporal.history_views[read_slot], sampler);
    set.write_image(11, &temporal.depth_copy_views[read_slot], sampler);
  }

  fn create_descriptors(&mut self, context: &Context, needs_hdri: bool) -> Result<()> {
    let gpu = context.gpu_arc();

    let global_bindings = [
      DescriptorBinding::new(
        0,
        vk::DescriptorType::UNIFORM_BUFFER,
        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        1,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        2,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        3,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        4,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        5,
        vk::DescriptorType::STORAGE_BUFFER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      // Shadow atlases: 6 directional cascades atlas, 7 point faces atlas,
      // 9 spot atlas (8 reserved for future use).  Always bound; only ever
      // sampled by lights that were assigned a shadow slot.
      DescriptorBinding::new(
        6,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        7,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        9,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      // Temporal shadow accumulation: 10 = previous frame's visibility
      // history (per frame slot), 11 = previous frame's scene depth copy
      // (reprojection rejection).
      DescriptorBinding::new(
        10,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
      DescriptorBinding::new(
        11,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::ShaderStageFlags::FRAGMENT,
      ),
    ];
    self.global_layout = Some(DescriptorSetLayout::new(gpu.clone(), &global_bindings)?);

    // Bindless material textures: one array binding covering the whole heap.
    // The indices come from push constants, so they are dynamically uniform
    // and plain descriptor-array indexing applies — no descriptorIndexing
    // feature needed.
    let bindless_bindings = [DescriptorBinding {
      binding: 0,
      ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
      count: MATERIAL_TEXTURE_HEAP,
      stages: vk::ShaderStageFlags::FRAGMENT,
    }];
    self.bindless_layout = Some(DescriptorSetLayout::new(gpu.clone(), &bindless_bindings)?);

    let pool = Arc::new(DescriptorPool::new(
      gpu.clone(),
      &[
        (vk::DescriptorType::UNIFORM_BUFFER, 10),
        (
          vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
          200 + MATERIAL_TEXTURE_HEAP,
        ),
        (vk::DescriptorType::STORAGE_BUFFER, 4),
      ],
      50,
    )?);

    // Keep the HDRI as a native equirectangular texture; the shaders sample it
    // directly and use the CPU-computed SH9 coefficients for diffuse IBL.
    // Scenes with neither a skybox nor environment lighting bind the default
    // textures instead and skip the multi-second HDRI decode entirely.
    let mut environment = None;
    if needs_hdri {
      let hdri = basis::asset(std::env::var("CONCORDIA_HDRI").unwrap_or_else(|_| {
        "images/skybox/hdri/kloofendal_48d_partly_cloudy_puresky_4k.hdr".into()
      }));
      let started = Instant::now();
      let loaded = Environment::load(context.gpu(), &hdri)
        .with_context(|| format!("failed to load environment {}", hdri.display()))?;
      eprintln!(
        "environment: {} loaded in {:.2?}",
        hdri.display(),
        started.elapsed()
      );
      environment = Some(loaded);
    }
    self.environment = environment;

    let (light_count, light_array, _shadow_slots) = self.light_uniforms();
    let uniforms = GlobalUniforms {
      view_pos: [0.0; 4],
      view: Mat4::IDENTITY.to_cols_array_2d(),
      proj: Mat4::IDENTITY.to_cols_array_2d(),
      exposure: 1.0,
      fxaa_enabled: if self.fxaa_enabled { 1.0 } else { 0.0 },
      output_mode: if context.hdr() { 1.0 } else { 0.0 },
      ibl_scale: self.ibl_scale,
      irradiance_sh: self.irradiance_sh_uniforms(),
      light_count,
      _pad: [0; 7],
      cascade_splits: [1.0; CASCADE_COUNT],
      dir_shadow_mat: [Mat4::IDENTITY.to_cols_array_2d(); CASCADE_COUNT],
      spot_shadow_mat: [Mat4::IDENTITY.to_cols_array_2d(); SPOT_SHADOW_COUNT],
      point_shadow_vp: [Mat4::IDENTITY.to_cols_array_2d(); POINT_SHADOW_LAYERS],
      shadow_texel: [0.0; 4],
      cascade_texel_world: [0.0; 4],
      cascade_far: [0.0; 4],
      sun_pcss: [0.0; 4],
      spot_pcss: [[0.0; 4]; SPOT_SHADOW_COUNT],
      point_pcss: [[0.0; 4]; POINT_SHADOW_COUNT],
      prev_view_proj: Mat4::IDENTITY.to_cols_array_2d(),
      history_texel: [0.0; 4],
    };

    // Each frame in flight owns its own uniform buffer and descriptor set.
    // Writing a single shared UBO every frame raced the previous frame's
    // command buffer, which may still be reading it on the GPU.
    let uniform_size = std::mem::size_of::<GlobalUniforms>() as u64;
    let light_size = (MAX_LIGHTS * std::mem::size_of::<LightGpu>()) as u64;
    let layout = self.global_layout.as_ref().unwrap();
    let assets = self.assets.as_ref().unwrap();
    let mut frames: Vec<(DescriptorSet, Buffer, Buffer)> = Vec::with_capacity(MAX_FRAMES_IN_FLIGHT);
    for _frame in 0..MAX_FRAMES_IN_FLIGHT {
      let global_set = pool.allocate(layout)?;
      let mut uniform_buffer = gpu.create_buffer(
        uniform_size,
        vk::BufferUsageFlags::UNIFORM_BUFFER,
        MemoryKind::CpuToGpu,
        "global uniform buffer",
      )?;
      uniform_buffer.write(bytemuck::bytes_of(&uniforms))?;
      global_set.write_buffer(0, &uniform_buffer, 0, uniform_size);

      let mut light_buffer = gpu.create_buffer(
        light_size,
        vk::BufferUsageFlags::STORAGE_BUFFER,
        MemoryKind::CpuToGpu,
        "light storage buffer",
      )?;
      light_buffer.write(bytemuck::bytes_of(&light_array))?;
      global_set.write_storage(5, &light_buffer, light_size);

      if let Some(environment) = self.environment.as_ref() {
        let sampler = environment.sampler();
        global_set.write_image(1, &environment.hdr.view, sampler);
        global_set.write_image(2, &environment.hdr.view, sampler);
        global_set.write_image(3, &environment.hdr.view, sampler);
        global_set.write_image(4, &environment.brdf_lut.view, environment.lut_sampler());
      } else {
        let sampler = assets.sampler();
        global_set.write_image(1, &assets.default_black().view, sampler);
        global_set.write_image(2, &assets.default_black().view, sampler);
        global_set.write_image(3, &assets.default_black().view, sampler);
        global_set.write_image(4, &assets.default_white().view, sampler);
      }

      frames.push((global_set, uniform_buffer, light_buffer));
    }
    for (global_set, uniform_buffer, light_buffer) in frames {
      self.global_sets.push(global_set);
      self.global_ubos.push(uniform_buffer);
      self.light_storages.push(light_buffer);
    }

    // One heap set for every material draw.  Filled entirely with the default
    // texture so every slot is valid from the first frame; `ensure_material_set`
    // claims real slots per material at load time.
    let bindless_set = pool.allocate(self.bindless_layout.as_ref().unwrap())?;
    bindless_set.fill_images(
      0,
      MATERIAL_TEXTURE_HEAP,
      &assets.default_white().view,
      assets.sampler(),
    );
    self.bindless_set = Some(bindless_set);
    self.next_texture_slot = 0;

    self.descriptor_pool = Some(pool);
    Ok(())
  }

  pub(crate) fn recreate_swapchain(&mut self) -> Result<()> {
    let Some(window) = self.window.as_ref() else {
      return Ok(());
    };
    let size = window.inner_size();
    let context = self.context.as_mut().unwrap();
    context.recreate_swapchain(size.width, size.height)?;
    let extent = context.swapchain_extent();

    self.camera.set_perspective(
      self.camera_fov,
      extent.width as f32 / extent.height.max(1) as f32,
      self.camera_near,
      self.camera_far,
    );

    if let Some(target) = self.scene_target.as_mut() {
      target.resize(extent.width, extent.height)?;
      // `resize` recreates the image, which is UNDEFINED again.
      self.scene_color_shader_layout = false;
    }
    if let Some(temporal) = self.shadow_temporal.as_mut() {
      temporal.resize(extent.width, extent.height)?;
      // Recreated images are UNDEFINED; the first frame after a resize
      // re-seeds every slot.
      self.shadow_history_shader_layout = [false; SHADOW_HISTORY_SLOTS];
      self.shadow_depth_copy_shader_layout = [false; SHADOW_HISTORY_SLOTS];
      self.write_temporal_descriptors(self.frame_counter);
    }
    if let Some(overlay) = self.overlay.as_mut() {
      overlay.resize(extent.width, extent.height)?;
      self.ui_color_shader_layout = false;
    }
    if let (Some(set), Some(target), Some(sampler)) = (
      self.composite_set.as_ref(),
      self.scene_target.as_ref(),
      self.composite_sampler.as_ref(),
    ) {
      set.write_image(0, target.color_view(), sampler);
    }
    if let (Some(set), Some(overlay), Some(sampler)) = (
      self.ui_set.as_ref(),
      self.overlay.as_ref(),
      self.composite_sampler.as_ref(),
    ) {
      set.write_image(0, overlay.ui_view(), sampler);
    }
    Ok(())
  }

  pub(crate) fn draw_frame(&mut self) -> Result<()> {
    if self.minimized {
      return Ok(());
    }

    if self.needs_resize {
      self.needs_resize = false;
      self.recreate_swapchain()?;
      return Ok(());
    }

    let now = Instant::now();
    let raw_frame_time = (now - self.last_frame).as_secs_f32();
    self.last_frame = now;

    // The first frame carries one-time GPU pipeline compilation; feeding it
    // into the stats would report the entire warm-up as a single frame time.
    let frame_time = if self.first_frame_done {
      raw_frame_time
    } else {
      self.first_frame_done = true;
      1.0 / 60.0
    };
    if raw_frame_time > 0.04 {
      eprintln!(
        "frame hitch: {:.1} ms at t={:.2}s | prev frame: {}",
        raw_frame_time * 1000.0,
        now.duration_since(self.start_time).as_secs_f32(),
        self.last_frame_breakdown,
      );
    }
    // The overlay shows a rolling average so a one-frame hitch (driver shader
    // JIT, window resize, clock ramp) never dominates the readout.
    self.frame_time_average = 0.9 * self.frame_time_average + 0.1 * frame_time;

    let Some(context) = self.context.as_ref() else {
      return Ok(());
    };
    let Some(window) = self.window.as_ref() else {
      return Ok(());
    };

    // TEMPORARY: CPU timing of every frame section, printed on hitches.
    let mut sections: Vec<(&'static str, f32)> = Vec::new();
    let mut section_mark = Instant::now();
    macro_rules! section {
      ($name:literal) => {{
        sections.push(($name, section_mark.elapsed().as_secs_f32() * 1000.0));
        section_mark = Instant::now();
      }};
    }

    let frame = self.frame_index;
    let fence = context.in_flight_fence(frame).expect("missing frame fence");
    fence.wait()?;
    section!("fence.wait");

    // The fence wait proves this slot's previous submission completed, so its
    // timestamp queries are ready; read them for the overlay's GPU timings.
    // (Skipped on a slot's first use — unwritten queries would never resolve.)
    if let Some(shot) = self.shot.as_mut() {
      shot.maybe_save(context, frame);
    }
    if let Some(shot) = self.shadow_shot.as_mut() {
      shot.maybe_save(context, frame);
    }
    if let Some(shot) = self.dir_shot.as_mut() {
      shot.maybe_save(context, frame);
    }
    if let Some(shot) = self.history_shot.as_mut() {
      shot.maybe_save(context, frame);
    }
    if let Some(pool) = self.timestamp_pools.get(frame)
      && self.timestamp_written[frame]
      && let Ok(times) = pool.read_ms()
      && times.len() >= 8
    {
      self.gpu_pass_ms = [
        times[1] - times[0],
        times[3] - times[2],
        times[5] - times[4],
        times[7] - times[6],
      ];
    }
    section!("query.read");

    let image_index = match context.acquire_next_image(context.image_available(frame).unwrap())? {
      AcquireStatus::Image(index) => index,
      AcquireStatus::Suboptimal(index) => {
        self.needs_resize = true;
        index
      }
      AcquireStatus::OutOfDate => {
        self.needs_resize = true;
        return Ok(());
      }
    };
    section!("acquire");

    fence.reset()?;

    // Camera movement only while viewing mode is active.
    if self.input.is_captured() {
      let keyboard = (
        self.input.held(KeyCode::KeyW),
        self.input.held(KeyCode::KeyS),
        self.input.held(KeyCode::KeyA),
        self.input.held(KeyCode::KeyD),
        self.input.held(KeyCode::Space),
        self.input.held(KeyCode::ShiftLeft) || self.input.held(KeyCode::ShiftRight),
      );
      self.camera.process_keyboard(
        keyboard.0, keyboard.1, keyboard.2, keyboard.3, keyboard.4, keyboard.5, frame_time,
      );
      self.camera.process_mouse(self.input.mouse_delta());
    }

    // TEMPORARY repro driver: orbit the camera between the default view and
    // the lamp corner (CONCORDIA_AUTO_CAM=1), so shadow-path hitches can be
    // reproduced and correlated with the camera position.  2 s period: fast
    // enough that any temporal reprojection error shows as visible trails.
    if std::env::var_os("CONCORDIA_AUTO_CAM").is_some() {
      let t = (now.duration_since(self.start_time).as_secs_f32() / 2.0) * std::f32::consts::TAU;
      let p = (0.5 - 0.5 * t.cos()).max(0.0).min(1.0);
      let from = Vec3::new(0.0, 2.4, 7.0);
      let to = Vec3::new(-2.4, 2.4, -1.4);
      let pos = from + (to - from) * p;
      self
        .camera
        .look_at(pos, Vec3::new(-3.6, 3.0, -2.8), Vec3::Y);
    }
    section!("camera");

    self.scene.update(frame_time);
    step_physics(
      &mut self.physics,
      &self.physics_bodies,
      &mut self.scene,
      frame_time,
      self.frame_counter,
    );
    section!("scene.update");

    let mut capture = self.input.is_captured();
    if self.overlay.is_some() {
      let output = if context.hdr() {
        format!("HDR10 PQ ({:?})", context.swapchain_format())
      } else {
        format!("SDR sRGB ({:?})", context.swapchain_format())
      };
      let stats = DebugStats {
        // Quantized: the stats numbers must NOT re-tessellate with fresh digits
        // every tick — egui rasterises a font-atlas delta per new glyph, and each
        // delta uploads through a synchronous queue drain.
        fps: (1000.0 / self.frame_time_average.max(1e-6) / 10.0).floor() * 10.0,
        frame_time: (self.frame_time_average * 1000.0 * 2.0).floor() / 2.0,
        draw_calls: self.scene.ecs.query::<&Renderable>().iter().count() as u32,
        gpu_pass_ms: &self.gpu_pass_ms,
        vertex_count: self
          .scene
          .ecs
          .query::<(&Renderable, &NodeLink)>()
          .iter()
          .filter_map(|(_, link)| self.scene.entity(link.0))
          .filter_map(|node| node.mesh.as_ref())
          .map(|mesh| mesh.vertex_count)
          .sum(),
        camera_pos: self.camera.position(),
        camera_front: self.camera.front(),
        gpu_name: context.gpu_name(),
        output: &output,
        camera_speed: &mut self.camera.move_speed,
        camera_sensitivity: &mut self.camera.mouse_sensitivity,
        exposure: &mut self.exposure,
        capture_mouse: &mut capture,
      };
      self
        .overlay
        .as_mut()
        .unwrap()
        .run(context, window, stats, &mut self.scene)?;
    }

    if capture != self.input.is_captured() {
      self.input.set_capture(window, capture);
    }
    section!("ui.run");

    let (light_count, light_array, shadow_slots) = self.light_uniforms();
    let camera = &self.camera;
    let splits = cascade_splits(
      &self.shadow_config.cascade_fractions,
      camera.near(),
      camera.far(),
    );

    // World → light clip space, Vulkan-convention depth (z_ndc in [0, 1]),
    // matching the fragment shader's depth reconstruction.  Unused slots keep
    // identity matrices; their lights carry `params.z < 0` and never sample.
    let far_margin = camera.far() * 0.5;
    let mut dir_shadow_mat = [Mat4::IDENTITY; CASCADE_COUNT];
    let mut cascade_texel_world = [0.0f32; CASCADE_COUNT];
    let mut cascade_far = [0.0f32; CASCADE_COUNT];
    if let Some(dir_light) = shadow_slots.directional {
      let fit = cascade_shadow_matrices(
        camera.view(),
        camera.projection(),
        dir_light.direction,
        &self.shadow_config.cascade_fractions,
        far_margin,
        self.shadow_config.dir_resolution as f32,
      );
      dir_shadow_mat = fit.matrices;
      cascade_texel_world = fit.texel_world;
      cascade_far = fit.far;
    }
    let mut spot_shadow_mat = [Mat4::IDENTITY; SPOT_SHADOW_COUNT];
    for (slot, light) in shadow_slots.spots.iter().enumerate() {
      if let Some(light) = light {
        let far = if light.far > 0.0 {
          light.far
        } else {
          POINT_SHADOW_DEFAULT_FAR
        };
        spot_shadow_mat[slot] = spot_shadow_matrix(light, self.shadow_config.near, far);
      }
    }
    // Point faces: layer `slot * 6 + face`, the exact matrix that layer is
    // rasterised with (the fragment stage projects with the same matrix).
    let mut point_shadow_vp = [Mat4::IDENTITY; POINT_SHADOW_LAYERS];
    for (slot, light) in shadow_slots.points.iter().enumerate() {
      if let Some(light) = light {
        for (face, matrix) in point_shadow_matrices(light, self.shadow_config.near)
          .iter()
          .enumerate()
        {
          point_shadow_vp[slot * 6 + face] = *matrix;
        }
      }
    }

    let uniforms = GlobalUniforms {
      view_pos: camera.position().extend(1.0).to_array(),
      view: camera.view().to_cols_array_2d(),
      proj: camera.projection().to_cols_array_2d(),
      exposure: self.exposure,
      fxaa_enabled: if self.fxaa_enabled { 1.0 } else { 0.0 },
      output_mode: if context.hdr() { 1.0 } else { 0.0 },
      ibl_scale: self.ibl_scale,
      irradiance_sh: self.irradiance_sh_uniforms(),
      light_count,
      _pad: [0; 7],
      cascade_splits: splits,
      dir_shadow_mat: dir_shadow_mat.map(|m| m.to_cols_array_2d()),
      spot_shadow_mat: spot_shadow_mat.map(|m| m.to_cols_array_2d()),
      point_shadow_vp: point_shadow_vp.map(|m| m.to_cols_array_2d()),
      shadow_texel: [
        1.0 / self.shadow_config.dir_resolution.max(1) as f32,
        1.0 / self.shadow_config.spot_resolution.max(1) as f32,
        1.0 / self.shadow_config.point_resolution.max(1) as f32,
        self.shadow_config.near,
      ],
      cascade_texel_world,
      cascade_far,
      sun_pcss: [
        self.shadow_config.sun_angle_degrees.to_radians(),
        self.shadow_config.penumbra_max,
        // Frame counter: rotates the PCSS dither every frame so the temporal
        // accumulation averages the noise away.
        self.frame_counter as f32 % 1024.0,
        0.0,
      ],
      // Per-slot punctual PCSS knobs, from whichever light owns the slot
      // this frame (the scene loader resolved each light's values).
      spot_pcss: shadow_slots.spots.map(|light| {
        let counter = self.frame_counter as f32 % 1024.0;
        light
          .map(|light| {
            [
              light.angular_size.to_radians(),
              light.penumbra_max,
              counter,
              0.0,
            ]
          })
          .unwrap_or([0.0, 0.0, counter, 0.0])
      }),
      point_pcss: shadow_slots.points.map(|light| {
        let counter = self.frame_counter as f32 % 1024.0;
        light
          .map(|light| {
            [
              light.angular_size.to_radians(),
              light.penumbra_max,
              counter,
              0.0,
            ]
          })
          .unwrap_or([0.0, 0.0, counter, 0.0])
      }),
      // The history being blended was written with the camera of frame
      // N−2 (the history slot's writer, fence-proven complete), so
      // reprojection must use THAT frame's world→clip matrix — one frame
      // newer and every moving-camera pixel samples the history at a
      // displaced position, smearing shadow boundaries (ghosting).
      prev_view_proj: {
        let slot = self.frame_counter % 2;
        if self.temporal_cams_valid[slot as usize] {
          self.temporal_cams[slot as usize].to_cols_array_2d()
        } else {
          camera.view().to_cols_array_2d()
        }
      },
      // xy = 1/history resolution: the temporal reproject snaps to this
      // grid (one texel = one surface at depth edges).
      history_texel: {
        let extent = self.scene_target.as_ref().expect("scene target").extent();
        [
          1.0 / extent.width.max(1) as f32,
          1.0 / extent.height.max(1) as f32,
          0.0,
          0.0,
        ]
      },
    };
    self.global_ubos[frame].write(bytemuck::bytes_of(&uniforms))?;
    self.light_storages[frame].write(bytemuck::bytes_of(&light_array))?;
    // Bind the history slots this frame reads (written at counter−2; the
    // fence wait above proved that submission completed, so the descriptor
    // update cannot race an in-flight reader).
    self.write_temporal_descriptors(self.frame_counter);
    // With glam's column-vector convention the world→clip transform is
    // `proj * view`.  Store this frame's camera in the ring slot that
    // frame N+2's uniforms will read (same parity as the history slots;
    // two submissions from now, long after the fence wait).
    let cam_slot = (self.frame_counter % 2) as usize;
    self.temporal_cams[cam_slot] = camera.projection() * camera.view();
    self.temporal_cams_valid[cam_slot] = true;
    section!("uniforms");

    let command_buffer = context
      .command_buffer(frame)
      .expect("missing command buffer");
    command_buffer.reset()?;
    command_buffer.begin(true)?;

    let timestamp_pool = self.timestamp_pools.get(frame).cloned();
    if let Some(pool) = timestamp_pool.as_ref() {
      command_buffer.reset_query_pool(pool);
    }
    let stamp = |command_buffer: &CommandBuffer, slot: u32| {
      if let Some(pool) = timestamp_pool.as_ref() {
        command_buffer.write_timestamp(pool, slot, vk::PipelineStageFlags2::ALL_COMMANDS);
      }
    };

    // TEMPORARY shadow-atlas capture: the point atlas is still in
    // DEPTH_READ_ONLY from the previous frame (its submission is fence-waited),
    // so its depth can be copied out before the shadow pass flips layouts.
    if let Some(shot) = self.shadow_shot.as_mut()
      && shot.should_capture(self.frame_counter)
      && let Some(targets) = self.shadow_targets.as_ref()
    {
      if let Err(error) = shot.record_depth(
        command_buffer,
        context,
        targets.point.image(),
        targets.point.extent(),
        targets.point.layer_count(),
        self.shadow_config.near,
        self.point_shadow_far.get().max(1.0),
        true,
        frame,
      ) {
        eprintln!("shadow shot failed: {error:#}");
      }
    }

    // TEMPORARY CSM-atlas capture: same DEPTH_READ_ONLY window as above.
    if let Some(shot) = self.dir_shot.as_mut()
      && shot.should_capture(self.frame_counter)
      && let Some(targets) = self.shadow_targets.as_ref()
    {
      if let Err(error) = shot.record_depth(
        command_buffer,
        context,
        targets.dir.image(),
        targets.dir.extent(),
        targets.dir.layer_count(),
        self.shadow_config.near,
        self.camera_far.max(1.0),
        false,
        frame,
      ) {
        eprintln!("dir shot failed: {error:#}");
      }
    }

    // TEMPORARY shadow-history capture: the read slot sits in
    // SHADER_READ_ONLY at frame start and holds exactly what the forward
    // shader samples this frame.
    if let Some(shot) = self.history_shot.as_mut()
      && shot.should_capture(self.frame_counter)
      && let Some(temporal) = self.shadow_temporal.as_ref()
      && let Some(target) = self.scene_target.as_ref()
    {
      let read_slot = ((self.frame_counter + 2) % SHADOW_HISTORY_SLOTS as u64) as usize;
      if let Err(error) = shot.record_history(
        command_buffer,
        context,
        temporal.history[read_slot].raw(),
        target.extent(),
        frame,
      ) {
        eprintln!("history shot failed: {error:#}");
      }
    }

    // 1. Shadow passes.  The atlases were left in DEPTH_READ_ONLY by the
    //    previous frame's scene pass (or are freshly created in
    //    DEPTH_ATTACHMENT); toggle them into attachment layout, render every
    //    slot, then flip back to read-only for the scene pass's sampling.
    stamp(command_buffer, 0);
    if let Some(targets) = self.shadow_targets.as_ref() {
      if !self.shadow_in_attachment_layout {
        for targets in [&targets.dir, &targets.point, &targets.spot] {
          command_buffer.image_barrier2_layers(
            targets.image(),
            vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
            vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
            targets.layer_count(),
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_READ,
            vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS,
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
              | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            vk::ImageAspectFlags::DEPTH,
          );
        }
        self.shadow_in_attachment_layout = true;
      }

      if self.shadow_config.enabled {
        self.record_shadow_passes(command_buffer, &shadow_slots, &splits)?;
      }

      for targets in [&targets.dir, &targets.point, &targets.spot] {
        command_buffer.image_barrier2_layers(
          targets.image(),
          vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
          vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
          targets.layer_count(),
          vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
          vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE
            | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ,
          vk::PipelineStageFlags2::FRAGMENT_SHADER,
          vk::AccessFlags2::SHADER_READ,
          vk::ImageAspectFlags::DEPTH,
        );
      }
      self.shadow_in_attachment_layout = false;
    }
    stamp(command_buffer, 1);
    section!("rec.shadow");

    // 2. UI into its own sRGB target.
    stamp(command_buffer, 4);
    if self.overlay.is_some() {
      let ui_color_image = self.overlay.as_ref().unwrap().ui_view().image();
      let ui_color_shader_layout = self.ui_color_shader_layout;
      self.transition_color_to_attachment(command_buffer, ui_color_image, ui_color_shader_layout);

      self.overlay.as_mut().unwrap().record_ui(command_buffer)?;
      command_buffer.image_barrier2(
        ui_color_image,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::PipelineStageFlags2::FRAGMENT_SHADER,
        vk::AccessFlags2::SHADER_READ,
        vk::ImageAspectFlags::COLOR,
      );
      self.ui_color_shader_layout = true;
    }
    stamp(command_buffer, 5);
    section!("rec.ui");

    // 3. Scene into linear HDR + shadow-visibility history.
    stamp(command_buffer, 2);
    let target = self.scene_target.as_ref().expect("missing scene target");
    let scene_extent = target.extent();
    let scene_color_image = target.color_view().image();
    let scene_depth_image = target.depth_view().expect("scene depth").image();
    self.transition_color_to_attachment(
      command_buffer,
      scene_color_image,
      self.scene_color_shader_layout,
    );

    // Temporal shadow slots: the rotation is keyed on the absolute frame
    // counter (the 0/1 frame slot would only ever touch two of the four
    // images).  This frame writes slot `counter % 4` and samples slot
    // `counter−2 % 4` via the descriptors written above — that slot was
    // written at counter−2, which the fence wait proved complete (see
    // `ShadowTemporal`).
    let temporal = self.shadow_temporal.as_ref().expect("shadow temporal");
    let temporal_counter = self.frame_counter as usize;
    let write_slot = temporal_counter % SHADOW_HISTORY_SLOTS;
    let write_history = temporal.history[write_slot].raw();
    self.transition_color_to_attachment(
      command_buffer,
      write_history,
      self.shadow_history_shader_layout[write_slot],
    );

    // The incoming scene depth (rasterised last frame) stays in attachment
    // layout; the frame's rasterised depth is copied out after the scene
    // pass below, matching the history written by this same frame.
    command_buffer.image_barrier2(
      scene_depth_image,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
      vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
      vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
      vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
      vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
        | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
      vk::ImageAspectFlags::DEPTH,
    );
    command_buffer.begin_rendering_multi(
      &[
        target.color_view().raw(),
        temporal.history_layer_views[write_slot][0].raw(),
        temporal.history_layer_views[write_slot][1].raw(),
        temporal.history_layer_views[write_slot][2].raw(),
        temporal.history_layer_views[write_slot][3].raw(),
        temporal.history_layer_views[write_slot][4].raw(),
      ],
      &[
        [self.background.x, self.background.y, self.background.z, 1.0],
        // Fully lit: unwritten pixels (sky, unlit shaders) carry no shadow
        // term for any of the history layers (CSM, spots, points).
        [1.0, 1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
      ],
      Some(target.depth_view().expect("scene depth").raw()),
      1.0,
      scene_extent,
    );
    command_buffer.set_viewport(scene_extent);
    command_buffer.set_scissor(scene_extent);
    self.record_scene(command_buffer, &self.global_sets[frame])?;
    command_buffer.end_rendering();
    // The composite pass samples the scene colour; the next write of the
    // history slot (two frames out) samples it.
    command_buffer.image_barrier2(
      scene_color_image,
      vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
      vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
      vk::PipelineStageFlags2::FRAGMENT_SHADER,
      vk::AccessFlags2::SHADER_READ,
      vk::ImageAspectFlags::COLOR,
    );
    command_buffer.image_barrier2(
      write_history,
      vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
      vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
      vk::PipelineStageFlags2::FRAGMENT_SHADER,
      vk::AccessFlags2::SHADER_READ,
      vk::ImageAspectFlags::COLOR,
    );
    self.scene_color_shader_layout = true;
    self.shadow_history_shader_layout[write_slot] = true;

    // Snapshot this frame's rasterised depth into the temporal slot matching
    // the history just written: two frames out, the forward shader blends
    // that history and reprojects against this exact depth.
    let copy_slot = temporal_counter % SHADOW_HISTORY_SLOTS;
    let depth_copy_image = temporal.depth_copies[copy_slot].raw();
    if self.shadow_depth_copy_shader_layout[copy_slot] {
      command_buffer.image_barrier2(
        depth_copy_image,
        vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::PipelineStageFlags2::FRAGMENT_SHADER,
        vk::AccessFlags2::SHADER_READ,
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::TRANSFER_WRITE,
        vk::ImageAspectFlags::DEPTH,
      );
    } else {
      // Fresh slot (UNDEFINED since creation or the last resize): the copy
      // overwrites it entirely.
      command_buffer.image_barrier2(
        depth_copy_image,
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::empty(),
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::TRANSFER_WRITE,
        vk::ImageAspectFlags::DEPTH,
      );
    }
    command_buffer.image_barrier2(
      scene_depth_image,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
      vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::ImageAspectFlags::DEPTH,
    );
    command_buffer.copy_image(
      scene_depth_image,
      depth_copy_image,
      scene_extent,
      vk::ImageAspectFlags::DEPTH,
    );
    command_buffer.image_barrier2(
      depth_copy_image,
      vk::ImageLayout::TRANSFER_DST_OPTIMAL,
      vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_WRITE,
      vk::PipelineStageFlags2::FRAGMENT_SHADER,
      vk::AccessFlags2::SHADER_READ,
      vk::ImageAspectFlags::DEPTH,
    );
    self.shadow_depth_copy_shader_layout[copy_slot] = true;
    // The depth target returns to attachment layout for the next frame.
    command_buffer.image_barrier2(
      scene_depth_image,
      vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
      vk::PipelineStageFlags2::TRANSFER,
      vk::AccessFlags2::TRANSFER_READ,
      vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
      vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
        | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
      vk::ImageAspectFlags::DEPTH,
    );
    stamp(command_buffer, 3);
    section!("rec.scene");

    // 4. Composite scene + UI, tone map, encode for the swapchain.
    stamp(command_buffer, 6);
    let swapchain_image = context.swapchain_image(image_index)?;
    let swapchain_view = context
      .swapchain_view(image_index)
      .expect("missing swapchain view");
    // Acquired swapchain images arrive in UNDEFINED (contents irrelevant);
    // declare that layout and transition into attachment, then present.
    command_buffer.image_barrier2(
      swapchain_image,
      vk::ImageLayout::UNDEFINED,
      vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::empty(),
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
      vk::ImageAspectFlags::COLOR,
    );
    command_buffer.image_barrier2(
      context.depth_image()?,
      vk::ImageLayout::UNDEFINED,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
      vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS,
      vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
        | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
      vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
      vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
        | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
      vk::ImageAspectFlags::DEPTH,
    );
    let extent = context.swapchain_extent();
    command_buffer.begin_rendering(
      Some(swapchain_view),
      [0.0, 0.0, 0.0, 1.0],
      Some(context.depth_view().expect("swapchain depth")),
      1.0,
      extent,
    );
    command_buffer.set_viewport(extent);
    command_buffer.set_scissor(extent);

    let registry = self.pipelines.as_ref().unwrap();
    let global_set = &self.global_sets[frame];
    let composite_set = self.composite_set.as_ref().unwrap();
    let composite = registry.composite();
    command_buffer.bind_pipeline(composite);
    command_buffer.bind_descriptor_sets(composite, 0, &[global_set, composite_set]);
    command_buffer.draw(3);
    command_buffer.end_rendering();

    if let Some(ui_set) = self.ui_set.as_ref() {
      command_buffer.image_barrier2(
        swapchain_image,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::ImageAspectFlags::COLOR,
      );
      command_buffer.begin_rendering_load(swapchain_view, extent);
      command_buffer.set_viewport(extent);
      command_buffer.set_scissor(extent);
      command_buffer.bind_pipeline(registry.ui_composite());
      command_buffer.bind_descriptor_sets(registry.ui_composite(), 0, &[ui_set]);
      command_buffer.draw(3);
      command_buffer.end_rendering();
    }
    stamp(command_buffer, 7);

    // TEMPORARY capture: on the shot frame, detour through a transfer copy
    // instead of handing the image straight to the compositor.
    let mut captured = false;
    if let Some(shot) = self.shot.as_mut()
      && shot.should_capture(self.frame_counter)
    {
      eprintln!(
        "shot: recording capture frame {} slot {}",
        self.frame_counter, frame
      );
      if let Err(error) = shot.record(command_buffer, context, swapchain_image, frame) {
        eprintln!("shot capture failed: {error:#}");
      } else {
        captured = true;
      }
    }

    if !captured {
      // Hand the swapchain image back to the compositor.
      command_buffer.image_barrier2(
        swapchain_image,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::PRESENT_SRC_KHR,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::empty(),
        vk::ImageAspectFlags::COLOR,
      );
    }

    command_buffer.end()?;

    if timestamp_pool.is_some() {
      self.timestamp_written[frame] = true;
    }
    section!("rec.composite");

    context.submit(
      context.image_available(frame).unwrap(),
      command_buffer,
      context.render_finished(frame).unwrap(),
      fence,
    )?;
    section!("submit");

    match context.present(context.render_finished(frame).unwrap(), image_index)? {
      PresentStatus::Ok => {}
      PresentStatus::Suboptimal | PresentStatus::OutOfDate => {
        self.needs_resize = true;
      }
    }
    section!("present");
    let _ = section_mark; // silence unused-assign on the final section

    // Store the breakdown for the *next* frame's hitch line (a hitch is
    // measured against the previous frame's cost).
    let gpu = self.gpu_pass_ms;
    self.last_frame_breakdown = format!(
      "{} | gpu {:.1}/{:.1}/{:.1}/{:.1}",
      sections
        .iter()
        .map(|(name, ms)| format!("{name}={ms:.1}"))
        .collect::<Vec<_>>()
        .join(" "),
      gpu[0],
      gpu[1],
      gpu[2],
      gpu[3],
    );

    self.frame_index = (self.frame_index + 1) % MAX_FRAMES_IN_FLIGHT;
    self.frame_counter += 1;
    self.input.end_frame();
    Ok(())
  }

  pub(crate) fn record_scene(
    &self,
    command_buffer: &CommandBuffer,
    global_set: &DescriptorSet,
  ) -> Result<()> {
    let Some(registry) = self.pipelines.as_ref() else {
      return Ok(());
    };

    let mut skyboxes = Vec::new();
    let mut opaque = Vec::new();
    let mut transparent = Vec::new();
    let camera_pos = self.camera.position();

    // Render extraction is an ECS query over flat component storage.
    for (entity, global, renderable, link) in self
      .scene
      .ecs
      .query::<(EcsEntity, &GlobalTransform, &Renderable, &NodeLink)>()
      .iter()
    {
      if !self.scene.is_visible(link.0) {
        continue;
      }
      let Some(node) = self.scene.entity(link.0) else {
        continue;
      };
      let Some(material) = node.material.as_ref() else {
        continue;
      };
      let _ = renderable;
      let material = material.borrow();

      if material.shader_name == "skybox" {
        skyboxes.push(entity);
      } else if material.is_transparent() {
        let position = global.0.w_axis.truncate();
        transparent.push((position.distance_squared(camera_pos), entity));
      } else {
        opaque.push(entity);
      }
    }

    // Skybox first, then opaque geometry, then back-to-front transparency.
    for entity in skyboxes.into_iter().chain(opaque) {
      self.draw_entity(command_buffer, registry, global_set, entity);
    }

    transparent.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, entity) in transparent {
      self.draw_entity(command_buffer, registry, global_set, entity);
    }

    Ok(())
  }

  pub(crate) fn draw_entity(
    &self,
    command_buffer: &CommandBuffer,
    registry: &ShaderRegistry,
    global_set: &DescriptorSet,
    entity: EcsEntity,
  ) {
    let Ok(global) = self.scene.ecs.get::<&GlobalTransform>(entity) else {
      return;
    };
    let Ok(link) = self.scene.ecs.get::<&NodeLink>(entity) else {
      return;
    };
    let Some(node) = self.scene.entity(link.0) else {
      return;
    };
    let (Some(mesh), Some(material)) = (&node.mesh, &node.material) else {
      return;
    };
    let material = material.borrow();
    let pipeline = registry.get_variant(
      &material.shader_name,
      material.is_transparent(),
      material.double_sided,
    );
    let Some(pipeline) = pipeline else {
      return;
    };
    // Material textures live in the shared bindless heap; "unlit" keeps its
    // own thin pipeline but the same heap layout.
    let bindless_set = self.bindless_set.as_ref().expect("bindless heap set");

    command_buffer.bind_pipeline(pipeline);
    command_buffer.bind_descriptor_sets(pipeline, 0, &[global_set]);
    command_buffer.bind_descriptor_sets(pipeline, 1, &[bindless_set]);

    let model = if material.shader_name == "skybox" {
      Mat4::from_translation(self.camera.position())
    } else {
      global.0
    };

    let heap_indices = material.texture_heap_indices;
    let push_constants = PushConstants {
      model: model.to_cols_array_2d(),
      base_color: material.base_color,
      surface: [
        material.roughness,
        material.metallic,
        material.transmission,
        material.normal_scale,
      ],
      options: [
        material.alpha_cutoff,
        if material.alpha_mode == AlphaMode::Mask {
          1.0
        } else {
          0.0
        },
        material.clearcoat,
        material.clearcoat_roughness,
      ],
      emissive: [
        material.emissive_factor[0],
        material.emissive_factor[1],
        material.emissive_factor[2],
        material.emissive_strength,
      ],
      tex_indices: [
        heap_indices[0] as f32,
        heap_indices[1] as f32,
        heap_indices[2] as f32,
        heap_indices[3] as f32,
      ],
      emissive_index: heap_indices[4] as f32,
      _pad: [0.0; 3],
    };
    command_buffer.push_constants(
      pipeline,
      vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
      0,
      bytemuck::bytes_of(&push_constants),
    );

    command_buffer.bind_vertex_buffer(&mesh.vertex_buffer);
    if let Some(index_buffer) = &mesh.index_buffer {
      command_buffer.bind_index_buffer(index_buffer);
      command_buffer.draw_indexed(mesh.index_count);
    } else {
      command_buffer.draw(mesh.vertex_count);
    }
  }

  /// Transition an offscreen colour target's image from its tracked layout
  /// (`SHADER_READ_ONLY` after the previous frame's composite, `UNDEFINED`
  /// right after creation) into `COLOR_ATTACHMENT_OPTIMAL`.
  fn transition_color_to_attachment(
    &self,
    command_buffer: &CommandBuffer,
    image: vk::Image,
    in_shader_layout: bool,
  ) {
    command_buffer.image_barrier2(
      image,
      if in_shader_layout {
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
      } else {
        vk::ImageLayout::UNDEFINED
      },
      vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
      if in_shader_layout {
        vk::PipelineStageFlags2::FRAGMENT_SHADER
      } else {
        vk::PipelineStageFlags2::TOP_OF_PIPE
      },
      if in_shader_layout {
        vk::AccessFlags2::SHADER_READ
      } else {
        vk::AccessFlags2::empty()
      },
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
      vk::ImageAspectFlags::COLOR,
    );
  }
}
