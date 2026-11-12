# nucleus

`crates/nucleus/src/main.rs` (1542 lines) — the engine and its application loop. It owns the window, the Vulkan context, the asset manager, the environment, the scene, the camera, physics and the overlay, then drives the two-frames-in-flight render loop.

## Purpose

- Bind every crate together into one executable (`cargo run -p nucleus`).
- Build scenes: the built-in demo, glTF models, or RON scene files (`tabula`).
- Own the global uniform buffer, descriptor sets and the three-pass frame.

## Layout

Single file, top-to-bottom:

| Region | Lines (approx.) | Contents |
| --- | --- | --- |
| Globals + uniforms | 43–88 | `GlobalUniforms`, `PushConstants`. |
| `Engine` struct + init | 90–417 | Ownership, `initialize`, `create_descriptors`. |
| Scene building | 419–993 | Demo scene, glTF import, text scene loading, physics setup, material sets. |
| Frame | 995–1363 | Swapchain recreation, `draw_frame`, `record_scene`, `draw_entity`. |
| Events | 1365–1427 | `ApplicationHandler` impl. |
| Physics + helpers + `main` | 1429–1542 | `step_physics`, `load_texture`, `resolve_mesh`, teardown. |

## Uniforms

```rust
#[repr(C)] #[derive(Clone, Copy, Pod, Zeroable)]
struct GlobalUniforms {
  light_dir: [f32; 4],          // directional light (legacy; zeroed for text scenes)
  view_pos: [f32; 4],
  light_color: [f32; 4],
  view: [[f32; 4]; 4],
  proj: [[f32; 4]; 4],
  exposure: f32,
  gamma: f32,
  output_mode: f32,             // 0 = linear for sRGB swapchain, 1 = PQ for HDR10
  ibl_scale: f32,               // multiplies specular IBL; 0 for enclosed scenes
  irradiance_sh: [[f32; 4]; 9], // SH9, divided by π (ambient override replaces all but L0)
  point_light_position: [f32; 4], // xyz = world position, w = intensity
  point_light_color: [f32; 4],
}

#[repr(C)] #[derive(Clone, Copy, Pod, Zeroable)]
struct PushConstants {
  model: [[f32; 4]; 4],           // camera translation for the skybox
  base_color: [f32; 4],
  surface: [f32; 4],              // x roughness, y metallic, z transmission, w normal scale
  options: [f32; 4],              // x alpha cutoff, y mask enabled, z clearcoat, w coat roughness
  emissive: [f32; 4],             // rgb emissiveFactor, a emissive strength
}
```

## Descriptor layouts

- **Set 0 (global)**: binding 0 = `UNIFORM_BUFFER` (VS+FS), bindings 1–4 = `COMBINED_IMAGE_SAMPLER` (FS): 1–3 are the equirect HDRI (skybox / specular / clearcoat sampling, separate bindings over the same texture), 4 is the split-sum BRDF LUT with its clamp-to-edge sampler. The UBO is rewritten every frame into a persistent `CpuToGpu` buffer.
- **Set 1 (material)**: bindings 0–4 = `COMBINED_IMAGE_SAMPLER` — albedo, normal, metallic-roughness, AO, emissive; missing slots fall back to `default_white`/`default_normal`. Created once per material in `ensure_material_set` and stored on `Material::descriptor_set`.
- **Composite set**: binding 0 = scene HDR colour view, binding 1 = egui sRGB view, both with a linear clamp-to-edge sampler.

## Initialization (`initialize`)

1. `petra::create_window` (800×600, "Concordia – Scene"), `machina::Context::new` from raw window handles.
2. `AssetManager`, camera setup, `create_descriptors` (layouts, pool, HDRI load, global UBO + set writes).
3. Scene target: `RenderTarget` with `R16G16B16A16_SFLOAT` + `D32_SFLOAT` (linear HDR scene).
4. Composite layout + sampler.
5. Scene: `CONCORDIA_SCENE` RON scene via `setup_scene_from_file`, else the built-in demo (`setup_scene`: skybox cube, DamagedHelmet, CommercialRefrigerator under a root, spinning gold centre cube with two children).
6. Shadow atlases from the scene's `ShadowConfig` (dummy targets when disabled), then `ShaderRegistry::new` (format-based pipelines).
7. `Overlay`, composite set writes, shadow descriptor writes, context/window stored.

**Drop order matters**: `Engine` fields and `main`'s explicit teardown release GPU resources before the context, and the context before the window.

## Text scene loading (`setup_scene_from_file` + `add_scene_node`)

- Parses with `tabula`, builds materials into `memoria::Material` (texture paths resolve under `assets/`), loads the procedural cube, applies scene/camera/environment settings (`exposure`, `background`, `lighting`/`ibl`/`skybox`, gravity).
- Recursively maps `tabula::SceneNode` components: `transform` (degrees → radians), `mesh` (primitive + material), `light` (`kind = point`), `model` (glTF under the node), `collider` (queued for `build_physics`).
- `build_physics` creates the `physica::Physics` world and one body per collider node; shapes derive from world scale or explicit `size`/`radius`/`height`; only the presence of body nodes enables the solver.
- All materials get descriptor sets; `scene.update(0.0)` populates ECS state before the first frame.

## The three-pass frame (`draw_frame`, main.rs:1029-1225)

1. Fence wait + reset, `acquire_next_image` (suboptimal/out-of-date → deferred `needs_resize`).
2. Input → camera update (only while captured), `scene.update(frame_time)`, `step_physics`.
3. egui `run` (UI built and texture deltas uploaded), global UBO rewrite.
4. One command buffer (`reset`, `begin(ONE_TIME_SUBMIT)`):
   - **Pass 1 — UI**: `overlay.record_ui` into its sRGB target.
   - **Pass 2 — Scene**: begin the HDR target's render pass (clear colour = scene `background`), `record_scene`, end pass.
   - **Pass 3 — Composite**: begin the swapchain render pass, bind the composite pipeline with `[global_set, composite_set]`, `draw(3)` (fullscreen triangle), end pass.
5. `context.submit(...)` → `context.present(...)` → `needs_resize` on suboptimal → `frame_index = (frame_index + 1) % 2`, `input.end_frame()`.

### Render extraction (`record_scene`)

A single ECS query `(EcsEntity, &GlobalTransform, &Renderable, &NodeLink)` builds three buckets: skyboxes, opaque, and transparent (sorted back-to-front by squared distance to the camera, using the mesh/material held on the authoring node through `NodeLink`). Draw order: skybox → opaque → transparent. Hidden nodes (checked via `scene.is_visible`) are skipped.

### `draw_entity`

Resolves the pipeline via `registry.get_variant(shader_name, is_transparent, double_sided)`, binds set 0 (global) and set 1 (material), uploads the 128-byte push constants (model = camera translation for skybox materials so the sky follows the viewer), binds the mesh vertex/index buffers and draws indexed or non-indexed.

## Physics stepping (`step_physics`, main.rs:1436-1478)

`physics.step(frame_time)`; if any step ran, every **dynamic** body's pose is written back into the scene: world matrix → `parent_global.inverse() * world` → local position/rotation (with `angular_velocity` zeroed, since physics owns these bodies), then `scene.update(0.0)` refreshes children before rendering. Physics and scene are borrowed as separate fields, so this runs while the frame loop still holds the `&Context` borrow.

## Event handling

- `ApplicationHandler::resumed` creates everything once; `window_event` forwards events to egui first (unconsumed ones reach `petra::Input`), handles close/resize/ESC/`RedrawRequested` (which calls `draw_frame`); `device_event` feeds mouse deltas; `about_to_wait` requests continuous redraws (`ControlFlow::Poll`).

## Environment variables

| Variable | Use |
| --- | --- |
| `CONCORDIA_SCENE` | Text scene path relative to `assets/`; empty/unset runs the demo. |
| `CONCORDIA_HDRI` | Overrides the HDRI (default `images/skybox/hdri/kloofendal_48d_partly_cloudy_puresky_4k.hdr`). |
| `CONCORDIA_HDR` | Handled by `machina` (HDR10 swapchain). |
| `CONCORDIA_NO_UI` | Hides the egui overlay (handled by `vigil`). |

## Constraints

- `#![forbid(unsafe_code)]` despite being the integration point — all Vulkan unsafe stays in `machina`.
- `Rc`/`RefCell` scene resources keep the engine single-threaded, consistent with `scaena`/`memoria`/`vigil`.
