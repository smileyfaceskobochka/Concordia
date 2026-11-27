//! `nucleus` — the engine and its application loop.
//!
//! Owns the window, the Vulkan context, the asset manager, the scene, the
//! camera and the overlay, then drives the same two-frame-in-flight render loop
//! as the original C++ `Nucleus::Engine`.

#![forbid(unsafe_code)]

mod capture;
mod physics;
mod renderer;
mod scene;
mod shadows;
mod uniforms;

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use basis::{Mat4, Vec3};
use lumen::ShaderRegistry;
use machina::{
  Buffer, Context, DescriptorPool, DescriptorSet, DescriptorSetLayout, RenderTarget, Sampler,
};
use memoria::{AssetManager, Environment};
use petra::winit::{
  application::ApplicationHandler,
  event::{DeviceEvent, DeviceId, ElementState, KeyEvent, WindowEvent},
  event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
  keyboard::{KeyCode, PhysicalKey},
  window::{Window, WindowId},
};
use physica::Physics;
use scaena::Scene;
use shadows::{ShadowConfig, ShadowTargets};
use uniforms::PhysicsBody;
use vigil::Overlay;
use vista::Camera;

use renderer::ShadowTemporal;
use renderer::SHADOW_HISTORY_SLOTS;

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
  /// Shadow-visibility history (three rotated images) plus the previous
  /// frames' scene-depth copies, for temporal PCSS accumulation.
  shadow_temporal: Option<ShadowTemporal>,
  /// True when history slot i sits in `SHADER_READ_ONLY` (sampled as a
  /// previous frame's visibility) instead of `COLOR_ATTACHMENT`.
  shadow_history_shader_layout: [bool; SHADOW_HISTORY_SLOTS],
  /// True when depth-copy slot i sits in `DEPTH_READ_ONLY` (sampled for
  /// history rejection) instead of `TRANSFER_DST`.
  shadow_depth_copy_shader_layout: [bool; SHADOW_HISTORY_SLOTS],
  /// Sampler for the history and previous-depth shadow textures.
  shadow_history_sampler: Option<Sampler>,
  /// Last frame's world→clip matrix, uploaded for history reprojection.
  /// Camera matrices of the two frames whose shadow history is being
  /// blended: frame N's uniforms need the camera of frame N−2 (the frame
  /// that wrote the history slot), which here sits at ring slot `N % 2` —
  /// the same parity as the history rotation, written two submissions ago
  /// (fence-proven complete) and overwritten by frame N after rendering.
  temporal_cams: [Mat4; 2],
  /// False until each ring slot has stored a real camera matrix.
  temporal_cams_valid: [bool; 2],
  /// Shadow atlases plus their sampled array views.  `None` only before
  /// initialization; afterwards always present (dummies when shadows are off).
  shadow_targets: Option<ShadowTargets>,
  shadow_sampler: Option<Sampler>,
  /// True when the atlases sit in `DEPTH_ATTACHMENT` layout; the frame loop
  /// toggles them to/from `DEPTH_READ_ONLY` with explicit barriers.
  shadow_in_attachment_layout: bool,
  /// True when an offscreen colour target's image sits in
  /// `SHADER_READ_ONLY` (sampled by the composite pass) instead of
  /// `COLOR_ATTACHMENT`.  Reset whenever the target is recreated.
  scene_color_shader_layout: bool,
  ui_color_shader_layout: bool,
  global_sets: Vec<DescriptorSet>,
  /// One uniform buffer per frame in flight: frame N's command buffer reads
  /// slot N while frame N+1 is still being recorded, so the CPU never
  /// overwrites data the GPU is consuming (the old single-UBO hazard).
  global_ubos: Vec<Buffer>,
  /// One light storage buffer per frame in flight, bound at set 0 binding 5.
  light_storages: Vec<Buffer>,
  descriptor_pool: Option<Arc<DescriptorPool>>,
  global_layout: Option<DescriptorSetLayout>,
  /// The bindless combined-image-sampler heap layout (set 1 of material
  /// pipelines).
  bindless_layout: Option<DescriptorSetLayout>,
  /// The single heap descriptor set, written at load time and bound for
  /// every material draw.
  bindless_set: Option<DescriptorSet>,
  /// Next unclaimed heap slot (five per material).
  next_texture_slot: u32,
  composite_layout: Option<DescriptorSetLayout>,
  composite_set: Option<DescriptorSet>,
  composite_sampler: Option<Sampler>,
  /// Descriptor for the UI layer (overlay target); absent when the overlay is
  /// disabled, in which case the UI pass is skipped.
  ui_set: Option<DescriptorSet>,

  /// Per-frame-slot timestamp pools (one per frame in flight, 8 slots: 2 per
  /// pass for shadow, scene, UI, composite).  Slot f's pool is read at the
  /// start of the next use of slot f, when the fence-waited submission that
  /// wrote it has completed.
  timestamp_pools: Vec<Arc<machina::QueryPool>>,
  /// True once slot f's pool has recorded a full frame; unwritten queries
  /// would block a read forever.
  timestamp_written: [bool; 2],
  /// Latest per-pass GPU milliseconds, indexed by pass: shadow, scene, ui,
  /// composite.  Updated once per frame slot; shown in the overlay.
  gpu_pass_ms: [f32; 4],
  /// Human-readable CPU timing breakdown of the previous frame, printed on
  /// hitches.  TEMPORARY diagnostic.
  last_frame_breakdown: String,

  camera: Camera,
  input: petra::Input,
  last_frame: Instant,
  start_time: Instant,
  frame_index: usize,
  /// Total frames actually drawn (hitch log and shot capture reference).
  frame_counter: u64,
  /// TEMPORARY diagnostic: swapchain screenshot capture (`CONCORDIA_SHOT`).
  shot: Option<capture::Shot>,
  /// TEMPORARY diagnostic: shadow-atlas depth capture (`CONCORDIA_SHADOW_SHOT`).
  shadow_shot: Option<capture::Shot>,
  /// TEMPORARY diagnostic: CSM-atlas depth capture (`CONCORDIA_DIR_SHOT`).
  dir_shot: Option<capture::Shot>,
  /// TEMPORARY diagnostic: shadow-history readback (`CONCORDIA_HISTORY_SHOT`).
  history_shot: Option<capture::Shot>,
  /// Far plane of the first shadowed point light (diagnostic atlas decode).
  point_shadow_far: std::cell::Cell<f32>,
  /// Excludes the one-time warm-up frame from the displayed frame time.
  first_frame_done: bool,
  /// Rolling average of recent frame times, shown in the overlay.
  frame_time_average: f32,
  needs_resize: bool,
  minimized: bool,
  /// Tone-mapping exposure applied to the HDR render before ACES.
  exposure: f32,
  /// Optional post-process antialiasing; disabled by default for sharpness and speed.
  fxaa_enabled: bool,
  /// Scales the specular IBL contribution (0 disables indoor reflections).
  ibl_scale: f32,
  /// Scene-default PCSS emitter size (degrees) for punctual lights whose
  /// def omits `shadow_angular_size`.
  light_angle_default: f32,
  /// Scene-default PCSS penumbra cap (world units) for punctual lights
  /// whose def omits `shadow_penumbra_max`.
  light_penumbra_default: f32,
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

impl Engine {
  fn new() -> Self {
    Self {
      overlay: None,
      ui_set: None,
      pipelines: None,
      assets: None,
      environment: None,
      scene: Scene::new(),
      scene_target: None,
      shadow_temporal: None,
      shadow_history_shader_layout: [false; SHADOW_HISTORY_SLOTS],
      shadow_depth_copy_shader_layout: [false; SHADOW_HISTORY_SLOTS],
      shadow_history_sampler: None,
      temporal_cams: [Mat4::IDENTITY, Mat4::IDENTITY],
      temporal_cams_valid: [false, false],
      global_sets: Vec::new(),
      global_ubos: Vec::new(),
      light_storages: Vec::new(),
      descriptor_pool: None,
      global_layout: None,
      bindless_layout: None,
      bindless_set: None,
      next_texture_slot: 0,
      composite_layout: None,
      composite_set: None,
      composite_sampler: None,
      camera: Camera::new(),
      input: petra::Input::default(),
      last_frame: Instant::now(),
      start_time: Instant::now(),
      timestamp_pools: Vec::new(),
      timestamp_written: [false; 2],
      last_frame_breakdown: String::new(),
      gpu_pass_ms: [0.0; 4],
      frame_index: 0,
      frame_counter: 0,
      shot: capture::Shot::from_env(),
      shadow_shot: capture::Shot::from_env_depth(),
      dir_shot: capture::Shot::from_env_dir_depth(),
      history_shot: capture::Shot::from_env_history(),
      point_shadow_far: std::cell::Cell::new(0.0),
      first_frame_done: false,
      frame_time_average: 1.0 / 60.0,
      needs_resize: false,
      minimized: false,
      exposure: 1.0,
      fxaa_enabled: std::env::var("CONCORDIA_FXAA").is_ok_and(|value| value == "1"),
      ibl_scale: 1.0,
      light_angle_default: 5.0,
      light_penumbra_default: 1.0,
      ambient: None,
      background: Vec3::ZERO,
      shadow_config: ShadowConfig {
        enabled: false,
        dir_resolution: 2048,
        spot_resolution: 1024,
        point_resolution: 1024,
        near: 0.05,
        cascade_fractions: vec![0.05, 0.2, 0.55, 1.0],
        sun_angle_degrees: 0.53,
        penumbra_max: 1.0,
      },
      shadow_targets: None,
      shadow_sampler: None,
      shadow_in_attachment_layout: true,
      scene_color_shader_layout: false,
      ui_color_shader_layout: false,
      physics: None,
      physics_bodies: Vec::new(),
      camera_fov: 45.0,
      camera_near: 0.1,
      camera_far: 100.0,
      context: None,
      window: None,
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
  engine.timestamp_pools.clear();
  engine.descriptor_pool = None;
  engine.global_layout = None;
  engine.bindless_layout = None;
  engine.bindless_set = None;
  engine.context = None;
  engine.window = None;
  Ok(())
}
