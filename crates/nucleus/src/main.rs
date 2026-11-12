//! `nucleus` — the engine and its application loop.
//!
//! Owns the window, the Vulkan context, the asset manager, the scene, the
//! camera and the overlay, then drives the same two-frame-in-flight render loop
//! as the original C++ `Nucleus::Engine`.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use basis::{Mat4, Vec3};
use bytemuck::{Pod, Zeroable};
use forma::MeshData;
use lumen::ShaderRegistry;
use machina::{
  AcquireStatus, Buffer, CommandBuffer, Context, DescriptorBinding, DescriptorPool, DescriptorSet,
  DescriptorSetLayout, MemoryKind, PresentStatus, RenderTarget, Sampler, SamplerDesc, vk,
};
use memoria::{
  AlphaMode, AssetManager, Environment, GltfAnimationPath, GltfAnimationValues, Material, MeshAsset,
};
use petra::winit::{
  application::ApplicationHandler,
  event::{DeviceEvent, DeviceId, ElementState, KeyEvent, WindowEvent},
  event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
  keyboard::{KeyCode, PhysicalKey},
  window::{Window, WindowId},
};
use physica::{BodyDesc, BodyHandle, BodyKind, Physics, Shape};
use scaena::{
  AnimationChannel, AnimationClip, AnimationPath, AnimationValues, EcsEntity, GlobalTransform,
  Light, LightKind, NodeLink, Renderable, Scene,
};
use vigil::{DebugStats, Overlay};
use vista::Camera;

const MAX_FRAMES_IN_FLIGHT: usize = 2;

/// Punctual lights packed into one storage buffer per frame in flight.  A
/// scene can author any number of lights; extra ones past the cap are dropped
/// with a warning at build time.
const MAX_LIGHTS: usize = 64;

/// One entry of the light storage buffer (64 bytes, four float4s).  Mirrors
/// `GpuLight` in `assets/shaders/slang/common.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightGpu {
  /// `xyz` = world position (point/spot), `w` = intensity.
  position_intensity: [f32; 4],
  /// `xyz` = direction the light shines toward, `w` = kind
  /// (0 directional, 1 point, 2 spot).
  direction_type: [f32; 4],
  /// `rgb` = colour, `a` = distance cutoff (0 = none).
  color_range: [f32; 4],
  /// `x` = cos(inner cone), `y` = cos(outer cone), `z` = shadow map index
  /// (-1 = no shadows yet), `w` = unused.
  params: [f32; 4],
}

impl LightGpu {
  const TYPE_DIRECTIONAL: f32 = 0.0;
  const TYPE_POINT: f32 = 1.0;
  const TYPE_SPOT: f32 = 2.0;

  fn disabled() -> Self {
    Self {
      position_intensity: [0.0; 4],
      direction_type: [0.0; 4],
      color_range: [0.0; 4],
      params: [-1.0, 0.0, 0.0, 0.0],
    }
  }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlobalUniforms {
  light_dir: [f32; 4],
  view_pos: [f32; 4],
  light_color: [f32; 4],
  view: [[f32; 4]; 4],
  proj: [[f32; 4]; 4],
  exposure: f32,
  gamma: f32,
  /// 0 = linear output for an sRGB swapchain, 1 = PQ for HDR10.
  output_mode: f32,
  /// Multiplies the specular image-based lighting.  Enclosed scenes such as
  /// the Cornell box set this to zero so no sky is reflected indoors.
  ibl_scale: f32,
  /// Diffuse irradiance SH, already divided by π (see `memoria::Environment`).
  irradiance_sh: [[f32; 4]; 9],
  /// Number of valid entries in the light storage buffer (binding 5).
  light_count: u32,
  _pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PushConstants {
  model: [[f32; 4]; 4],
  base_color: [f32; 4],
  /// `x` = roughness, `y` = metallic, `z` = transmission, `w` = normal scale.
  surface: [f32; 4],
  /// `x` = alpha cutoff, `y` = mask enabled, `z` = clearcoat,
  /// `w` = clearcoat roughness.
  options: [f32; 4],
  /// `rgb` = glTF `emissiveFactor`, `a` = emissive strength.
  emissive: [f32; 4],
}

/// A scene entity driven by a Rapier body.
struct PhysicsBody {
  entity: usize,
  handle: BodyHandle,
  /// Only dynamic bodies write their pose back into the scene graph.
  dynamic: bool,
}

struct Engine {
  // Drop order matters: every GPU resource is released before the context,
  // and the context is released before the window it draws into.
  overlay: Option<Overlay>,
  pipelines: Option<ShaderRegistry>,
  assets: Option<AssetManager>,
  environment: Option<Environment>,
  scene: Scene,
  /// Offscreen linear HDR target; the composite pass tone maps it.
  scene_target: Option<RenderTarget>,
  global_sets: Vec<DescriptorSet>,
  /// One uniform buffer per frame in flight: frame N's command buffer reads
  /// slot N while frame N+1 is still being recorded, so the CPU never
  /// overwrites data the GPU is consuming (the old single-UBO hazard).
  global_ubos: Vec<Buffer>,
  /// One light storage buffer per frame in flight, bound at set 0 binding 5.
  light_storages: Vec<Buffer>,
  descriptor_pool: Option<Arc<DescriptorPool>>,
  global_layout: Option<DescriptorSetLayout>,
  material_layout: Option<DescriptorSetLayout>,
  composite_layout: Option<DescriptorSetLayout>,
  composite_set: Option<DescriptorSet>,
  composite_sampler: Option<Sampler>,

  camera: Camera,
  input: petra::Input,
  last_frame: Instant,
  frame_index: usize,
  needs_resize: bool,
  minimized: bool,
  /// Tone-mapping exposure applied to the HDR render before ACES.
  exposure: f32,
  /// Scales the specular IBL contribution (0 disables indoor reflections).
  ibl_scale: f32,
  /// When set, replaces the HDRI's diffuse SH with a constant ambient colour.
  ambient: Option<Vec3>,
  /// Colour used to clear the scene target.
  background: Vec3,
  /// Shadow configuration, authored by the scene's `environment` block.
  shadow_config: ShadowConfig,
  /// Present only for scenes containing `RigidBody3D`/`StaticBody3D` nodes.
  physics: Option<Physics>,
  physics_bodies: Vec<PhysicsBody>,

  camera_fov: f32,
  camera_near: f32,
  camera_far: f32,

  context: Option<Context>,
  window: Option<Window>,
}

/// Shadow-map settings, entirely scene-driven (`.ron` environment block).
/// The engine keeps only hard capability limits (atlas layer counts), never
/// resolutions or split fractions.
#[derive(Clone, Debug)]
struct ShadowConfig {
  /// Master switch from the scene; `false` binds valid-but-unsampled targets.
  enabled: bool,
  /// Directional cascade atlas resolution (one layer per cascade).
  dir_resolution: u32,
  /// Spot shadow map resolution (one layer per shadowed spot light).
  spot_resolution: u32,
  /// Point shadow map resolution (six layers per shadowed point light).
  point_resolution: u32,
  /// Near plane for spot/point shadow projections.
  near: f32,
  /// Cascade far bounds as fractions of the camera's view depth range.
  cascade_fractions: Vec<f32>,
}

impl Engine {
  fn new() -> Self {
    Self {
      overlay: None,
      pipelines: None,
      assets: None,
      environment: None,
      scene: Scene::new(),
      scene_target: None,
      global_sets: Vec::new(),
      global_ubos: Vec::new(),
      light_storages: Vec::new(),
      descriptor_pool: None,
      global_layout: None,
      material_layout: None,
      composite_layout: None,
      composite_set: None,
      composite_sampler: None,
      camera: Camera::new(),
      input: petra::Input::default(),
      last_frame: Instant::now(),
      frame_index: 0,
      needs_resize: false,
      minimized: false,
      exposure: 1.0,
      ibl_scale: 1.0,
      ambient: None,
      background: Vec3::ZERO,
      shadow_config: ShadowConfig {
        enabled: false,
        dir_resolution: 2048,
        spot_resolution: 1024,
        point_resolution: 1024,
        near: 0.05,
        cascade_fractions: vec![0.05, 0.2, 0.55, 1.0],
      },
      physics: None,
      physics_bodies: Vec::new(),
      camera_fov: 45.0,
      camera_near: 0.1,
      camera_far: 100.0,
      context: None,
      window: None,
    }
  }

  /// The SH9 coefficients the diffuse IBL evaluates.  A scene can request a
  /// flat ambient fill instead, which is how an enclosed room is lit without
  /// any global illumination: only the constant `L0` term is non-zero.
  ///
  /// Scenes that neither show the sky nor read environment lighting have no
  /// `Environment` at all, in which case the coefficients are zero.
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

  /// Pack every scene light into the per-frame storage buffer.
  ///
  /// The scene's legacy global directional (edited by the inspector) becomes
  /// light 0; every `Light` component follows in ECS order.  Spot and
  /// directional lights aim along their node's local `-Z`.
  fn light_uniforms(&self) -> (u32, [LightGpu; MAX_LIGHTS]) {
    let mut lights = [LightGpu::disabled(); MAX_LIGHTS];
    let mut count = 0usize;

    if self.scene.global_light_color.length_squared() > 0.0 {
      let direction = -self.scene.global_light_dir;
      lights[count] = LightGpu {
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
      };
      count += 1;
    }

    let mut query = self.scene.ecs.query::<(&GlobalTransform, &Light)>();
    for (global, light) in query.iter() {
      if count >= MAX_LIGHTS {
        eprintln!("scene: more than {MAX_LIGHTS} lights, dropping the rest");
        break;
      }

      let (position, rotation, _) = global.0.to_scale_rotation_translation();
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

      lights[count] = LightGpu {
        position_intensity: [position.x, position.y, position.z, light.intensity],
        direction_type: [direction.x, direction.y, direction.z, kind],
        color_range,
        params: [cos_inner, cos_outer, -1.0, 0.0],
      };
      count += 1;
    }

    (count as u32, lights)
  }

  fn initialize(&mut self, event_loop: &ActiveEventLoop) {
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

    // Peek at the scene's environment flags before allocating descriptors:
    // a sealed indoor scene (`skybox = false`, `lighting = false`) has no use
    // for the HDRI, and decoding 8.4M pixels plus building the mip chain is
    // several seconds of startup that such scenes simply skip.  The default
    // demo scene always uses the sky, so it loads the environment.
    let mut needs_hdri = true;
    let scene_path = match std::env::var("CONCORDIA_SCENE") {
      Ok(path) if !path.is_empty() => Some(basis::asset(&path)),
      _ => None,
    };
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

    self.pipelines = Some(
      ShaderRegistry::new(
        &context,
        scene_target.render_pass(),
        self.global_layout.as_ref().unwrap(),
        self.material_layout.as_ref().unwrap(),
        &composite_layout,
      )
      .expect("failed to create pipelines"),
    );

    match std::env::var("CONCORDIA_SCENE") {
      Ok(path) if !path.is_empty() => {
        let path = basis::asset(&path);
        self
          .setup_scene_from_file(&path)
          .unwrap_or_else(|error| panic!("failed to load scene {}: {error:#}", path.display()));
        eprintln!("scene: {} loaded", path.display());
      }
      _ => self.setup_scene().expect("failed to build the scene"),
    }

    let overlay = Overlay::new(&context, &window).expect("failed to create overlay");

    let composite_set = self
      .descriptor_pool
      .as_ref()
      .unwrap()
      .allocate(&composite_layout)
      .expect("failed to allocate the composite set");
    composite_set.write_image(0, scene_target.color_view(), &composite_sampler);
    composite_set.write_image(1, overlay.ui_view(), &composite_sampler);

    self.scene_target = Some(scene_target);
    self.composite_layout = Some(composite_layout);
    self.composite_sampler = Some(composite_sampler);
    self.composite_set = Some(composite_set);
    self.overlay = Some(overlay);

    self.context = Some(context);
    self.window = Some(window);
    self.last_frame = Instant::now();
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
    ];
    self.global_layout = Some(DescriptorSetLayout::new(gpu.clone(), &global_bindings)?);

    let material_bindings = (0..5)
      .map(|binding| {
        DescriptorBinding::new(
          binding,
          vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
          vk::ShaderStageFlags::FRAGMENT,
        )
      })
      .collect::<Vec<_>>();
    self.material_layout = Some(DescriptorSetLayout::new(gpu.clone(), &material_bindings)?);

    let pool = Arc::new(DescriptorPool::new(
      gpu.clone(),
      &[
        (vk::DescriptorType::UNIFORM_BUFFER, 10),
        (vk::DescriptorType::COMBINED_IMAGE_SAMPLER, 200),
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

    let (light_count, light_array) = self.light_uniforms();
    let uniforms = GlobalUniforms {
      light_dir: [0.0; 4],
      view_pos: [0.0; 4],
      light_color: [0.0; 4],
      view: Mat4::IDENTITY.to_cols_array_2d(),
      proj: Mat4::IDENTITY.to_cols_array_2d(),
      exposure: 1.0,
      gamma: 2.2,
      output_mode: if context.hdr() { 1.0 } else { 0.0 },
      ibl_scale: self.ibl_scale,
      irradiance_sh: self.irradiance_sh_uniforms(),
      light_count,
      _pad: [0; 3],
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

    self.descriptor_pool = Some(pool);
    Ok(())
  }

  fn setup_scene(&mut self) -> Result<()> {
    let cube = {
      let assets = self.assets.as_mut().unwrap();
      assets.load_mesh("procedural-cube", &MeshData::cube())?
    };
    let cube_texture = {
      let assets = self.assets.as_mut().unwrap();
      assets.load_texture(basis::asset("images/CubeTexture.png"), true)?
    };

    let mut lit = Material::new("pbr");
    lit.albedo = Some(cube_texture.clone());
    lit.base_color = [1.0, 1.0, 1.0, 1.0];
    lit.roughness = 0.2;
    let lit = Rc::new(RefCell::new(lit));

    let mut tinted = Material::new("pbr");
    tinted.albedo = Some(cube_texture.clone());
    tinted.base_color = [1.0, 0.5, 0.5, 1.0];
    tinted.roughness = 0.35;
    let tinted = Rc::new(RefCell::new(tinted));

    // A real metal: F0 comes from the base colour, not from a dark albedo
    // texture.  Reusing the decorative marble texture here made the metal
    // reflect the sky through a near-black tint, so it looked like the
    // material was changing as it spun.  Gold F0 is ~ (1.0, 0.766, 0.336).
    let mut gold = Material::new("pbr");
    gold.base_color = [1.0, 0.766, 0.336, 1.0];
    gold.metallic = 1.0;
    gold.roughness = 0.35;
    let gold = Rc::new(RefCell::new(gold));

    // Skybox.
    let skybox_texture = self
      .environment
      .as_ref()
      .expect("environment must be loaded before the scene")
      .hdr
      .clone();
    let mut skybox_material = Material::new("skybox");
    skybox_material.albedo = Some(skybox_texture);
    let skybox_material = Rc::new(RefCell::new(skybox_material));

    let skybox = self.scene.add_entity("Skybox", None);
    {
      let entity = self.scene.entity_mut(skybox).unwrap();
      entity.mesh = Some(cube.clone());
      entity.material = Some(skybox_material);
      entity.transform.scale = Vec3::splat(10.0);
    }

    // Damaged Helmet.
    self.add_gltf(&basis::asset("models/gltf/DamagedHelmet.glb"), None)?;

    // Animated commercial refrigerator, placed next to the helmet.  Every glTF
    // node is parented under one root so the model can be moved as a unit.
    let fridge_root = self.scene.add_entity("CommercialRefrigerator", None);
    {
      let entity = self.scene.entity_mut(fridge_root).unwrap();
      entity.transform.position = Vec3::new(2.0, 0.0, -0.15);
      entity.transform.scale = Vec3::splat(0.9);
    }
    self.add_gltf(
      &basis::asset("models/gltf/CommercialRefrigerator.glb"),
      Some(fridge_root),
    )?;

    // Spinning centre cube with two children.
    let center = self.scene.add_entity("CenterCube", None);
    {
      let entity = self.scene.entity_mut(center).unwrap();
      entity.mesh = Some(cube.clone());
      entity.material = Some(gold);
      entity.transform.position = Vec3::new(0.0, 2.0, 0.0);
      entity.transform.angular_velocity = Vec3::new(0.0, 45.0f32.to_radians(), 0.0);
    }

    let left = self.scene.add_entity("CubeLeft", Some(center));
    {
      let entity = self.scene.entity_mut(left).unwrap();
      entity.mesh = Some(cube.clone());
      entity.material = Some(lit);
      entity.transform.position = Vec3::new(-2.0, 0.0, 0.0);
      entity.transform.scale = Vec3::splat(0.5);
    }

    let right = self.scene.add_entity("CubeRight", Some(center));
    {
      let entity = self.scene.entity_mut(right).unwrap();
      entity.mesh = Some(cube);
      entity.material = Some(tinted);
      entity.transform.position = Vec3::new(2.0, 0.0, 0.0);
      entity.transform.scale = Vec3::splat(0.5);
    }

    let materials: Vec<_> = self
      .scene
      .entities()
      .iter()
      .filter_map(|entity| entity.material.clone())
      .collect();
    for material in materials {
      self.ensure_material_set(&material)?;
    }

    Ok(())
  }

  /// Import a glTF and parent its root nodes under `parent`.
  fn add_gltf(&mut self, path: &Path, parent: Option<usize>) -> Result<Vec<usize>> {
    let gltf = {
      let assets = self.assets.as_mut().unwrap();
      assets.load_gltf(path)?
    };
    let memoria::GltfScene {
      nodes,
      node_map,
      animations,
    } = gltf;

    let mut mapping = Vec::with_capacity(nodes.len());
    for node in nodes {
      let entity_parent = node.parent.map(|parent| mapping[parent]).or(parent);
      let index = self.scene.add_entity(node.name, entity_parent);
      {
        let entity = self.scene.entity_mut(index).unwrap();
        entity.transform.position = node.position;
        entity.transform.rotation = node.rotation;
        entity.transform.scale = node.scale;
        entity.mesh = node.mesh;
        entity.material = node.material;
      }
      mapping.push(index);
    }

    for animation in animations {
      let mut channels = Vec::new();
      for channel in animation.channels {
        let Some(&flat_index) = node_map.get(&channel.node) else {
          continue;
        };
        let Some(&entity) = mapping.get(flat_index) else {
          continue;
        };

        let path = match channel.path {
          GltfAnimationPath::Translation => AnimationPath::Translation,
          GltfAnimationPath::Rotation => AnimationPath::Rotation,
          GltfAnimationPath::Scale => AnimationPath::Scale,
        };
        let values = match channel.values {
          GltfAnimationValues::Translations(values) => AnimationValues::Translations(values),
          GltfAnimationValues::Rotations(values) => AnimationValues::Rotations(values),
          GltfAnimationValues::Scales(values) => AnimationValues::Scales(values),
        };

        channels.push(AnimationChannel {
          node: entity,
          path,
          times: channel.times,
          values,
          step: channel.step,
        });
      }

      if !channels.is_empty() {
        let clip = self.scene.add_animation(AnimationClip {
          name: animation.name,
          duration: animation.duration,
          channels,
        });
        if self.scene.animation.clip.is_none() {
          self.scene.play_animation(clip);
        }
      }
    }

    Ok(mapping)
  }

  /// Build the scene from a `tabula` text scene (`CONCORDIA_SCENE`).
  fn setup_scene_from_file(&mut self, path: &Path) -> Result<()> {
    let document = tabula::parse_file(path)?;
    if document.nodes.is_empty() {
      anyhow::bail!("scene {} contains no nodes", path.display());
    }

    let (materials, cube) = {
      let assets = self.assets.as_mut().unwrap();

      // Materials are top-level resources; texture paths are inline.
      let mut materials: HashMap<String, Rc<RefCell<Material>>> = HashMap::new();
      for def in &document.materials {
        let mut material = Material::new(def.shader.as_deref().unwrap_or("pbr"));
        material.name = def.id.clone();
        material.albedo = load_texture(assets, def.albedo_map.as_deref(), true)?;
        material.normal = load_texture(assets, def.normal_map.as_deref(), false)?;
        material.metallic_roughness =
          load_texture(assets, def.metallic_roughness_map.as_deref(), false)?;
        material.ao = load_texture(assets, def.ao_map.as_deref(), false)?;
        material.emissive = load_texture(assets, def.emissive_map.as_deref(), true)?;

        if let Some(color) = def.albedo {
          material.base_color = color;
        }
        if let Some(value) = def.roughness {
          material.roughness = value;
        }
        if let Some(value) = def.metallic {
          material.metallic = value;
        }
        if let Some(color) = def.emissive {
          material.emissive_factor = color;
        }
        if let Some(value) = def.emissive_power {
          material.emissive_strength = value;
        }
        if let Some(value) = def.normal_scale {
          material.normal_scale = value;
        }
        if let Some(value) = def.transmission {
          material.transmission = value;
        }
        if let Some(value) = def.clearcoat {
          material.clearcoat = value;
        }
        if let Some(value) = def.clearcoat_roughness {
          material.clearcoat_roughness = value;
        }
        if let Some(value) = def.double_sided {
          material.double_sided = value;
        }
        if let Some(value) = def.alpha_cutoff {
          material.alpha_cutoff = value;
        }
        material.alpha_mode = match def.alpha {
          Some(tabula::AlphaModeDef::Mask) => AlphaMode::Mask,
          Some(tabula::AlphaModeDef::Blend) => AlphaMode::Blend,
          _ => AlphaMode::Opaque,
        };
        materials.insert(def.id.clone(), Rc::new(RefCell::new(material)));
      }

      let cube = assets.load_mesh("procedural-cube", &MeshData::cube())?;
      (materials, cube)
    };

    // Scene-level rendering settings.
    if let Some(exposure) = document.scene.exposure {
      self.exposure = exposure;
    }
    self.background = document
      .scene
      .background
      .map(Vec3::from_array)
      .unwrap_or(Vec3::ZERO);

    // Text scenes have no ambient or directional fill by default.  A scene
    // opts into the HDRI by setting `lighting = true`; otherwise the only
    // illumination is the explicit light components.
    let environment = &document.environment;
    let lighting = environment.lighting;
    self.ambient = if lighting {
      environment.ambient.map(Vec3::from_array)
    } else {
      Some(Vec3::ZERO)
    };
    self.ibl_scale = if lighting {
      environment.ibl.unwrap_or(1.0)
    } else {
      0.0
    };
    self.scene.global_light_color = Vec3::ZERO;

    // Shadow configuration is authored by the scene, not hard-coded here.
    self.shadow_config = ShadowConfig {
      enabled: environment.shadows.unwrap_or(false),
      dir_resolution: environment.shadow_resolution.unwrap_or(2048),
      spot_resolution: environment.shadow_spot_resolution.unwrap_or(1024),
      point_resolution: environment.shadow_point_resolution.unwrap_or(1024),
      near: environment.shadow_near.unwrap_or(0.05),
      cascade_fractions: environment
        .cascade_fractions
        .clone()
        .unwrap_or_else(|| vec![0.05, 0.2, 0.55, 1.0]),
    };

    // Camera.
    let camera = &document.camera;
    if let Some(position) = camera.position {
      let target = camera.target.map(Vec3::from_array).unwrap_or(Vec3::ZERO);
      let up = camera.up.map(Vec3::from_array).unwrap_or(Vec3::Y);
      self.camera.look_at(Vec3::from_array(position), target, up);
    } else {
      self
        .camera
        .look_at(Vec3::new(0.0, 2.5, 2.5), Vec3::new(0.0, 2.0, 0.0), Vec3::Y);
    }
    self.camera_fov = camera.fov.unwrap_or(45.0);
    self.camera_near = camera.near.unwrap_or(0.1);
    self.camera_far = camera.far.unwrap_or(100.0);
    self.camera.set_perspective(
      self.camera_fov,
      self.camera.aspect(),
      self.camera_near,
      self.camera_far,
    );

    // The skybox is display-only; `lighting` decides whether the HDRI also
    // contributes diffuse and specular light.
    if environment.skybox {
      let skybox_texture = self
        .environment
        .as_ref()
        .expect("environment must be loaded before the scene")
        .hdr
        .clone();
      let mut material = Material::new("skybox");
      material.albedo = Some(skybox_texture);
      let material = Rc::new(RefCell::new(material));
      let skybox = self.scene.add_entity("Skybox", None);
      let entity = self.scene.entity_mut(skybox).unwrap();
      entity.mesh = Some(cube.clone());
      entity.material = Some(material);
      entity.transform.scale = Vec3::splat(10.0);
    }

    // Authoring nodes.  Each one spawns an ECS entity inside `Scene`; the
    // component structs become render/light/physics data for the runtime.
    let gravity = environment
      .gravity
      .map(Vec3::from_array)
      .unwrap_or(Vec3::new(0.0, -9.81, 0.0));
    let mut physics_nodes: Vec<(usize, tabula::ColliderDef)> = Vec::new();
    for node in &document.nodes {
      self.add_scene_node(
        node,
        None,
        &cube,
        &materials,
        &document.meshes,
        &mut physics_nodes,
      )?;
    }

    if !physics_nodes.is_empty() {
      self.build_physics(&physics_nodes, gravity)?;
    }

    let materials: Vec<_> = self
      .scene
      .entities()
      .iter()
      .filter_map(|entity| entity.material.clone())
      .collect();
    for material in materials {
      self.ensure_material_set(&material)?;
    }

    // Populate ECS globals before the first frame.
    self.scene.update(0.0);
    Ok(())
  }

  /// Recursively turn an authoring node into scene-graph data.
  fn add_scene_node(
    &mut self,
    node: &tabula::NodeDef,
    parent: Option<usize>,
    cube: &Rc<MeshAsset>,
    materials: &HashMap<String, Rc<RefCell<Material>>>,
    meshes: &[tabula::MeshDef],
    physics_nodes: &mut Vec<(usize, tabula::ColliderDef)>,
  ) -> Result<()> {
    let index = self.scene.add_entity(node.name.clone(), parent);

    {
      let entity = self.scene.entity_mut(index).unwrap();
      if let Some(position) = node.transform.position {
        entity.transform.position = Vec3::from_array(position);
      }
      if let Some(rotation) = node.transform.rotation {
        entity.transform.rotation = Vec3::new(
          rotation[0].to_radians(),
          rotation[1].to_radians(),
          rotation[2].to_radians(),
        );
      }
      if let Some(scale) = node.transform.scale {
        entity.transform.scale = Vec3::from_array(scale);
      }
      if let Some(angular) = node.transform.angular_velocity {
        entity.transform.angular_velocity = Vec3::new(
          angular[0].to_radians(),
          angular[1].to_radians(),
          angular[2].to_radians(),
        );
      }
      entity.visible = node.visible;
    }

    if let Some(mesh) = &node.mesh {
      let primitive = mesh.primitive.as_deref().unwrap_or("cube");
      if let Some(mesh_asset) = resolve_mesh(primitive, cube, meshes) {
        let material = mesh
          .material
          .as_deref()
          .and_then(|id| materials.get(id).cloned());
        let entity = self.scene.entity_mut(index).unwrap();
        entity.mesh = Some(mesh_asset);
        entity.material = material;
      }
    }

    if let Some(light) = &node.light {
      let color = light.color.map(Vec3::from_array).unwrap_or(Vec3::ONE);
      let intensity = light.intensity.unwrap_or(1.0);
      let range = light.range.unwrap_or(0.0);
      let node_light = match light.kind.unwrap_or(tabula::LightKindDef::Point) {
        tabula::LightKindDef::Point => Light::point(color, intensity),
        tabula::LightKindDef::Spot => Light::spot(
          color,
          intensity,
          light.inner.unwrap_or(15.0),
          light.outer.unwrap_or(30.0),
          range,
        ),
        tabula::LightKindDef::Directional => Light::directional(color, intensity),
      };
      let mut node_light = node_light;
      node_light.cast_shadows = light.cast_shadows;
      node_light.shadow_far = light.shadow_far.unwrap_or(0.0);
      self.scene.entity_mut(index).unwrap().light = Some(node_light);
    }

    if let Some(model) = &node.model {
      self.add_gltf(&basis::asset(&model.path), Some(index))?;
    }

    if let Some(collider) = &node.collider {
      physics_nodes.push((index, collider.clone()));
    }

    for child in &node.children {
      self.add_scene_node(child, Some(index), cube, materials, meshes, physics_nodes)?;
    }

    Ok(())
  }

  /// Turn the physics nodes collected by the text loader into Rapier bodies.
  ///
  /// Collider sizes come from the node's world scale (for the unit cube mesh),
  /// or from an explicit `size`/`radius`/`height` property.  Scene nodes are
  /// expected to sit under identity-transform parents; the synchronisation
  /// path still converts world space back to local space.
  fn build_physics(&mut self, nodes: &[(usize, tabula::ColliderDef)], gravity: Vec3) -> Result<()> {
    // Force global transforms to be current before sampling them.
    self.scene.update(0.0);

    let mut physics = Physics::new(gravity);
    let mut bodies = Vec::with_capacity(nodes.len());

    for (entity_index, collider) in nodes {
      let Some(entity) = self.scene.entity(*entity_index) else {
        continue;
      };
      let kind = match collider.body.unwrap_or(tabula::BodyKindDef::Dynamic) {
        tabula::BodyKindDef::Static => BodyKind::Static,
        tabula::BodyKindDef::Kinematic => BodyKind::Kinematic,
        tabula::BodyKindDef::Dynamic => BodyKind::Dynamic,
      };
      let (scale, rotation, position) = entity.global_transform.to_scale_rotation_translation();
      let scale = scale.abs();

      let shape = match collider.shape.unwrap_or(tabula::ShapeKindDef::Box) {
        tabula::ShapeKindDef::Ball | tabula::ShapeKindDef::Sphere => Shape::Ball {
          radius: collider
            .radius
            .unwrap_or_else(|| scale.max_element() * 0.5),
        },
        tabula::ShapeKindDef::Capsule => {
          let radius = collider
            .radius
            .unwrap_or_else(|| scale.x.min(scale.z) * 0.5);
          let height = collider.height.unwrap_or(scale.y);
          Shape::Capsule {
            radius,
            half_height: (height * 0.5 - radius).max(0.01),
          }
        }
        tabula::ShapeKindDef::Cylinder => {
          let radius = collider
            .radius
            .unwrap_or_else(|| scale.x.min(scale.z) * 0.5);
          Shape::Cylinder {
            half_height: collider.height.unwrap_or(scale.y) * 0.5,
            radius,
          }
        }
        tabula::ShapeKindDef::Box => Shape::Box {
          half_extents: collider
            .size
            .map(|size| Vec3::from_array(size).abs() * 0.5)
            .unwrap_or(scale * 0.5),
        },
      };

      let desc = BodyDesc {
        kind,
        shape,
        position,
        rotation,
        friction: collider.friction.unwrap_or(0.7),
        restitution: collider.restitution.unwrap_or(0.1),
        gravity_scale: collider.gravity_scale.unwrap_or(1.0),
        linear_damping: collider.linear_damping.unwrap_or(0.0),
        angular_damping: collider.angular_damping.unwrap_or(0.05),
        ccd: collider.ccd.unwrap_or(false),
      };

      bodies.push(PhysicsBody {
        entity: *entity_index,
        handle: physics.add_body(&desc),
        dynamic: kind == BodyKind::Dynamic,
      });
    }

    eprintln!(
      "physics: {} bodies ({} colliders), gravity {:?}",
      physics.body_count(),
      physics.collider_count(),
      gravity
    );
    self.physics = Some(physics);
    self.physics_bodies = bodies;
    Ok(())
  }

  fn ensure_material_set(&mut self, material: &Rc<RefCell<Material>>) -> Result<()> {
    if material.borrow().descriptor_set.is_some() {
      return Ok(());
    }

    let assets = self.assets.as_ref().unwrap();
    let layout = self.material_layout.as_ref().unwrap();
    let pool = self.descriptor_pool.as_ref().unwrap();
    let set = pool.allocate(layout)?;

    let textures = {
      let material = material.borrow();
      [
        material
          .albedo
          .clone()
          .unwrap_or_else(|| assets.default_white()),
        material
          .normal
          .clone()
          .unwrap_or_else(|| assets.default_normal()),
        material
          .metallic_roughness
          .clone()
          .unwrap_or_else(|| assets.default_white()),
        material
          .ao
          .clone()
          .unwrap_or_else(|| assets.default_white()),
        material
          .emissive
          .clone()
          .unwrap_or_else(|| assets.default_white()),
      ]
    };

    for (binding, texture) in textures.iter().enumerate() {
      set.write_image(binding as u32, &texture.view, assets.sampler());
    }

    material.borrow_mut().descriptor_set = Some(set);
    Ok(())
  }

  fn recreate_swapchain(&mut self) -> Result<()> {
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
    }
    if let Some(overlay) = self.overlay.as_mut() {
      overlay.resize(extent.width, extent.height)?;
    }
    if let (Some(set), Some(target), Some(overlay), Some(sampler)) = (
      self.composite_set.as_ref(),
      self.scene_target.as_ref(),
      self.overlay.as_ref(),
      self.composite_sampler.as_ref(),
    ) {
      set.write_image(0, target.color_view(), sampler);
      set.write_image(1, overlay.ui_view(), sampler);
    }
    Ok(())
  }

  fn draw_frame(&mut self) -> Result<()> {
    if self.minimized {
      return Ok(());
    }

    if self.needs_resize {
      self.needs_resize = false;
      self.recreate_swapchain()?;
      return Ok(());
    }

    let now = Instant::now();
    let frame_time = (now - self.last_frame).as_secs_f32();
    self.last_frame = now;

    let Some(context) = self.context.as_ref() else {
      return Ok(());
    };
    let Some(window) = self.window.as_ref() else {
      return Ok(());
    };

    let frame = self.frame_index;
    let fence = context.in_flight_fence(frame).expect("missing frame fence");
    fence.wait()?;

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

    self.scene.update(frame_time);
    step_physics(
      &mut self.physics,
      &self.physics_bodies,
      &mut self.scene,
      frame_time,
    );

    let mut capture = self.input.is_captured();
    let output = if context.hdr() {
      format!("HDR10 PQ ({:?})", context.swapchain_format())
    } else {
      format!("SDR sRGB ({:?})", context.swapchain_format())
    };
    let stats = DebugStats {
      fps: 1000.0 / frame_time.max(1e-6),
      frame_time: frame_time * 1000.0,
      draw_calls: self.scene.ecs.query::<&Renderable>().iter().count() as u32,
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

    if capture != self.input.is_captured() {
      self.input.set_capture(window, capture);
    }

    let (light_count, light_array) = self.light_uniforms();
    let uniforms = GlobalUniforms {
      light_dir: [0.0; 4],
      view_pos: self.camera.position().extend(1.0).to_array(),
      light_color: [0.0; 4],
      view: self.camera.view().to_cols_array_2d(),
      proj: self.camera.projection().to_cols_array_2d(),
      exposure: self.exposure,
      gamma: 2.2,
      output_mode: if context.hdr() { 1.0 } else { 0.0 },
      ibl_scale: self.ibl_scale,
      irradiance_sh: self.irradiance_sh_uniforms(),
      light_count,
      _pad: [0; 3],
    };
    self
      .global_ubos[frame]
      .write(bytemuck::bytes_of(&uniforms))?;
    self
      .light_storages[frame]
      .write(bytemuck::bytes_of(&light_array))?;

    let command_buffer = context
      .command_buffer(frame)
      .expect("missing command buffer");
    command_buffer.reset()?;
    command_buffer.begin(true)?;

    // 1. UI into its own sRGB target.
    self.overlay.as_mut().unwrap().record_ui(command_buffer)?;

    // 2. Scene into linear HDR.
    let target = self.scene_target.as_ref().expect("missing scene target");
    let scene_extent = target.extent();
    command_buffer.begin_render_pass(
      target.render_pass(),
      target.framebuffer(),
      scene_extent,
      [self.background.x, self.background.y, self.background.z, 1.0],
      1.0,
    );
    command_buffer.set_viewport(scene_extent);
    command_buffer.set_scissor(scene_extent);
    self.record_scene(command_buffer, &self.global_sets[frame])?;
    command_buffer.end_render_pass();

    // 3. Composite scene + UI, tone map, encode for the swapchain.
    let framebuffer = context
      .framebuffer(image_index)
      .expect("missing framebuffer");
    let extent = context.swapchain_extent();
    command_buffer.begin_render_pass(
      context.render_pass(),
      framebuffer,
      extent,
      [0.0, 0.0, 0.0, 1.0],
      1.0,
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

    command_buffer.end_render_pass();
    command_buffer.end()?;

    context.submit(
      context.image_available(frame).unwrap(),
      command_buffer,
      context.render_finished(frame).unwrap(),
      fence,
    )?;

    match context.present(context.render_finished(frame).unwrap(), image_index)? {
      PresentStatus::Ok => {}
      PresentStatus::Suboptimal | PresentStatus::OutOfDate => {
        self.needs_resize = true;
      }
    }

    self.frame_index = (self.frame_index + 1) % MAX_FRAMES_IN_FLIGHT;
    self.input.end_frame();
    Ok(())
  }

  fn record_scene(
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

  fn draw_entity(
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
    let Some(pipeline) = registry.get_variant(
      &material.shader_name,
      material.is_transparent(),
      material.double_sided,
    ) else {
      return;
    };

    command_buffer.bind_pipeline(pipeline);
    command_buffer.bind_descriptor_sets(pipeline, 0, &[global_set]);
    if let Some(set) = material.descriptor_set.as_ref() {
      command_buffer.bind_descriptor_sets(pipeline, 1, &[set]);
    }

    let model = if material.shader_name == "skybox" {
      Mat4::from_translation(self.camera.position())
    } else {
      global.0
    };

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

  fn on_window_event(&mut self, event: &WindowEvent, event_loop: &ActiveEventLoop) {
    let consumed = match (self.overlay.as_mut(), self.window.as_ref()) {
      (Some(overlay), Some(window)) => overlay.on_window_event(window, event),
      _ => false,
    };

    match event {
      WindowEvent::CloseRequested => event_loop.exit(),
      WindowEvent::Resized(size) => {
        self.minimized = size.width == 0 || size.height == 0;
        self.needs_resize = true;
      }
      WindowEvent::KeyboardInput {
        event:
          KeyEvent {
            physical_key: PhysicalKey::Code(KeyCode::Escape),
            state: ElementState::Pressed,
            repeat: false,
            ..
          },
        ..
      } if self.input.is_captured() => {
        if let Some(window) = self.window.as_ref() {
          self.input.set_capture(window, false);
        }
        return;
      }
      WindowEvent::RedrawRequested => {
        if let Err(error) = self.draw_frame() {
          eprintln!("render error: {error:#}");
          event_loop.exit();
        }
      }
      _ => {}
    }

    if !consumed {
      self.input.on_window_event(event);
    }
  }
}

impl ApplicationHandler for Engine {
  fn resumed(&mut self, event_loop: &ActiveEventLoop) {
    if self.window.is_none() {
      self.initialize(event_loop);
    }
  }

  fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
    self.on_window_event(&event, event_loop);
  }

  fn device_event(&mut self, _event_loop: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
    self.input.on_device_event(&event);
  }

  fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
    if let Some(window) = self.window.as_ref() {
      window.request_redraw();
    }
  }
}

/// Advance physics and copy dynamic body poses back into the scene graph.
///
/// The simulation runs at a fixed rate; a frame may execute zero or several
/// steps.  Local transforms are recovered from the parent's current world
/// matrix so bodies may live under an empty `Node3D` root.  The engine keeps
/// physics and the scene as separate fields so this can run while the render
/// loop still holds a `&Context` borrow.
fn step_physics(
  physics: &mut Option<Physics>,
  bodies: &[PhysicsBody],
  scene: &mut Scene,
  frame_time: f32,
) {
  let Some(physics) = physics.as_mut() else {
    return;
  };
  if physics.step(frame_time) == 0 {
    return;
  }

  for body in bodies {
    if !body.dynamic {
      continue;
    }
    let Some(state) = physics.body_state(body.handle) else {
      continue;
    };

    let parent_global = scene
      .entity(body.entity)
      .and_then(|entity| entity.parent)
      .and_then(|parent| scene.entity(parent))
      .map(|parent| parent.global_transform)
      .unwrap_or(Mat4::IDENTITY);
    let world = Mat4::from_rotation_translation(state.rotation, state.position);
    let local = parent_global.inverse() * world;
    let (_, rotation, translation) = local.to_scale_rotation_translation();

    if let Some(entity) = scene.entity_mut(body.entity) {
      entity.transform.position = translation;
      entity.transform.set_rotation_quat(rotation);
      // Physics owns these bodies; any authored angular velocity would fight
      // the solver every frame.
      entity.transform.angular_velocity = Vec3::ZERO;
    }
  }

  // Refresh children of moved bodies before rendering.
  scene.update(0.0);
}

/// Load an optional texture path relative to `assets/`.
fn load_texture(
  assets: &mut AssetManager,
  path: Option<&str>,
  srgb: bool,
) -> Result<Option<Rc<memoria::TextureAsset>>> {
  let Some(path) = path else {
    return Ok(None);
  };
  Ok(Some(assets.load_texture(basis::asset(path), srgb)?))
}

/// Resolve a mesh component's `primitive` to a loaded mesh.
fn resolve_mesh(
  primitive: &str,
  cube: &Rc<MeshAsset>,
  meshes: &[tabula::MeshDef],
) -> Option<Rc<MeshAsset>> {
  if primitive == "cube" {
    return Some(cube.clone());
  }
  let Some(def) = meshes.iter().find(|def| def.id == primitive) else {
    eprintln!("scene: unknown mesh `{primitive}`");
    return None;
  };
  match def.primitive.as_deref().unwrap_or("cube") {
    "cube" => Some(cube.clone()),
    other => {
      eprintln!("scene: unknown mesh primitive `{other}` for `{primitive}`");
      None
    }
  }
}

fn main() -> Result<()> {
  let event_loop = EventLoop::new().context("failed to create the event loop")?;
  event_loop.set_control_flow(ControlFlow::Poll);

  let mut engine = Engine::new();
  event_loop
    .run_app(&mut engine)
    .context("event loop terminated with an error")?;

  // Release every GPU resource while the window is still alive.
  engine.overlay = None;
  engine.pipelines = None;
  engine.composite_set = None;
  engine.composite_layout = None;
  engine.scene_target = None;
  engine.physics = None;
  engine.physics_bodies.clear();
  engine.scene.clear();
  engine.assets = None;
  engine.global_sets.clear();
  engine.global_ubos.clear();
  engine.light_storages.clear();
  engine.composite_sampler = None;
  engine.descriptor_pool = None;
  engine.global_layout = None;
  engine.material_layout = None;
  engine.context = None;
  engine.window = None;
  Ok(())
}
