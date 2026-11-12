# vigil

`crates/vigil/src/lib.rs` (1360 lines) — the egui debug overlay and scene inspector. It replaces the old SDL3 + ImGui overlay with `egui-winit` for input and `egui-ash-renderer` for rendering. Layout follows the original: performance stats top-left, inspector and hierarchy top-right.

## Purpose

- Own the egui context, the winit bridge and the Vulkan renderer.
- Render the UI into its **own offscreen sRGB target** so it never has to be tone mapped.
- Provide the two windows: *Concordia Engine Stats* and *Scene Inspector*.

## Key types

```rust
/// Per-frame values shown by the stats window.
pub struct DebugStats<'a> {
  pub fps: f32,
  pub frame_time: f32,
  pub draw_calls: u32,
  pub vertex_count: u32,
  pub camera_pos: Vec3,
  pub camera_front: Vec3,
  pub gpu_name: &'a str,
  /// Human-readable description of the active swapchain output path,
  /// e.g. "HDR10 PQ (A2B10G10R10_UNORM_PACK32)" or "SDR sRGB (...)".
  pub output: &'a str,
  pub camera_speed: &'a mut f32,
  pub camera_sensitivity: &'a mut f32,
  pub exposure: &'a mut f32,
  pub capture_mouse: &'a mut bool,
}

/// Owns the egui context, the winit bridge and the Vulkan renderer.
pub struct Overlay {
  /* egui::Context, egui_winit::State, Renderer<DefaultAllocator>,
     target: RenderTarget, primitives, pixels_per_point,
     pending_free: Vec<egui::TextureId>,
     selected_entity, property_search, hierarchy_search,
     transform_defaults: HashMap<usize, Transform>,
     material_defaults: HashMap<usize, MaterialDefaults> */
}
```

## Lifecycle in a frame (called by `nucleus::draw_frame`)

1. `on_window_event(window, event) -> bool` — forwards winit events to egui; returns whether egui consumed them (consumed events do not reach `petra::Input`).
2. `run(context, window, stats, scene)`:
   - Frees textures queued **last** frame (`pending_free`) — by then the frame fence has been waited on. `epaint` panics if unapplied texture deltas are dropped, so the upload/free split is handled explicitly: `set_texture` happens immediately via `renderer.set_texture(queue, command_pool, id, delta)`, frees are deferred until the fence.
   - `take_egui_input` → `egui.run_ui` (both windows; suppressed entirely when `CONCORDIA_NO_UI` is set) → `handle_platform_output` → `tessellate`.
3. `resize(width, height)` — resizes the offscreen sRGB target.
4. `record_ui(command_buffer)` — begins the target's colour-only render pass, sets viewport/scissor, and draws via `renderer.cmd_draw`; the composite pass later samples `ui_view()` (binding 1 of the composite set).

## Stats window (`stats_window`, `crates/vigil/src/lib.rs:221-276`)

FPS / frame time / draw calls / vertex count, camera position and front, GPU name and active output path, a logarithmic exposure slider (0.05–4.0), camera speed and sensitivity sliders, and the *Enter Viewing Mode* button (clicking the viewport or the button enters mouse capture; ESC exits).

## Inspector (`inspector_window`, `crates/vigil/src/lib.rs:278-463`)

- **Property search** filters both sections and rows (`section_visible` / `visible` helpers).
- **World Outliner** — recursive tree with visibility toggles (👁/—) and search-filtered collapsing nodes; selection drives the detail panel.
- **Details** for the selected node:
  - *Animation* — clip dropdown, play/pause, previous/next keyframe (`keyframe_times` collects sorted, de-duplicated times for the actor), time slider, speed and loop controls, key counter.
  - *Transform* — position/rotation/scale/angular-velocity drag values with per-property reset arrows (defaults captured on first selection in `transform_defaults`).
  - *Mesh* — vertex/index counts.
  - *Point Light* — colour picker and intensity drag (0–500).
  - *Material* — shader dropdown (`pbr`/`unlit`/`skybox`), base colour, opacity (which flips `alpha_mode` between Opaque and Blend), roughness, metallic, alpha mode/cutoff, double-sided, transmission, normal scale, clearcoat + roughness, emissive colour + strength, and a texture table listing resolution or `default` per slot. Material defaults are cached per `Rc` pointer in `material_defaults`.
- A footer shows the world position from `entity.global_transform` (written back by `Scene::update`).

## Fonts

`install_fonts` loads `assets/fonts/JetBrainsMonoNF/JetBrainsMonoNerdFont-Regular.ttf` into both proportional and monospace families if present; failure is silent (fallback fonts are used).

## Interactions

- `machina` — `Context`, `RenderTarget` (sRGB, no depth), `CommandBuffer` for recording, `ImageView` exposure for the composite set.
- `egui-ash-renderer` — `Renderer::with_default_allocator` created with `RenderMode::RenderPass(target.render_pass())`, `in_flight_frames: 2`, no depth test/write, `srgb_framebuffer: true` (the shader writes linear colour, the hardware encodes).
- `scaena` — reads/mutates the scene graph directly.
- `petra` — shares the `winit` re-export for event types.

## Constraints

- `#![forbid(unsafe_code)]`; all Vulkan unsafe is inside `egui-ash-renderer` and `machina`.
- Single-threaded by design (`egui::Context` clones, `Rc` scene access).
