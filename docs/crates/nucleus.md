# nucleus

`crates/nucleus/src/` — 3,602 lines across seven modules. `nucleus` is the integration crate: it owns the window, the Vulkan context, the asset manager, the environment, the scene, the camera, physics, the overlay, and drives a two-frames-in-flight loop that renders shadow atlases → UI → linear-HDR scene → composite, then presents.

## Purpose

- Bind every crate into one executable (`cargo run -p nucleus`).
- Load scenes from `assets/scenes/*.ron` through `tabula`, or build the built-in demo.
- Own the global uniform buffer, the light storage buffer, the per-frame descriptor sets and the four recorded stage groups (shadow atlases, UI, HDR scene, composite).
- Drive the ECS (`scaena`), the asset manager (`memoria`), the camera (`vista`), the overlay (`vigil`) and Rapier (`physica`).

## Module layout

| File | Lines | Owns |
| --- | --- | --- |
| `main.rs` | 305 | `Engine` state struct and drop order, `Engine::new`, window-event dispatch, `ApplicationHandler`, `main` with the explicit teardown. |
| `renderer.rs` | 1,394 | Window/context/descriptor setup, swapchain recreation, `draw_frame`, `record_scene`, `draw_entity`, light packing, irradiance packing. |
| `scene.rs` | 645 | Built-in demo, `tabula` scene loading, node recursion, glTF import, bindless material slot assignment, procedural primitives. |
| `shadows.rs` | 594 | `ShadowConfig`, atlas creation, shadow-slot structs, CSM/point/spot matrix builders, per-layer shadow pass recording, test that the spot push-constant scales match the projection. |
| `capture.rs` | 354 | **Temporary diagnostic** screenshot and shadow-atlas readback (`CONCORDIA_SHOT*`); see [Capture diagnostics](#capture-diagnostics). |
| `uniforms.rs` | 161 | GPU structs (`GlobalUniforms`, `LightGpu`, `PushConstants`), `PhysicsBody`, capacity constants, std140 layout test. |
| `physics.rs` | 149 | Collider → Rapier body construction and the per-step write-back into the scene graph. |

Key entry points:

| Item | Location | Lines |
| --- | --- | --- |
| `Engine` struct / `Engine::new` | `main.rs` | 40–142 / 145–208 |
| `on_window_event`, `ApplicationHandler` | `main.rs` | 210–250, 252–272 |
| `main`, teardown | `main.rs` | 274–305 |
| `irradiance_sh_uniforms`, `light_uniforms` | `renderer.rs` | 38–49, 60–232 |
| `initialize`, `create_descriptors` | `renderer.rs` | 234–400, 402–587 |
| `recreate_swapchain`, `draw_frame` | `renderer.rs` | 589–629, 631–1211 |
| `record_scene`, `draw_entity` | `renderer.rs` | 1213–1267, 1269–1363 |
| `setup_scene`, `add_gltf` | `scene.rs` | 23–134, 136–207 |
| `setup_scene_from_file`, `add_scene_node` | `scene.rs` | 209–391, 393–492 |
| `ensure_material_set` | `scene.rs` | 492–549 |
| `create_shadow_targets`, `record_shadow_passes` | `shadows.rs` | 120–216, 262–366 |
| `cascade_shadow_matrices`, `point_shadow_matrices` | `shadows.rs` | 441–519, 542–561 |
| `build_physics`, `step_physics` | `physics.rs` | 14–98, 100–149 |

## Scene loading

Scene selection in `initialize` (`renderer.rs:265-271`), all paths resolved by `basis::asset` relative to the assets directory:

1. `CONCORDIA_SCENE`, when set and non-empty.
2. `scenes/demo.ron` (`DEFAULT_SCENE_PATH`), when the file exists.
3. The built-in demo (`setup_scene`) otherwise.

`assets/scenes/` currently holds `demo.ron` (the feature demo and default), `cornell_box.ron`, `cornell_physics.ron`, `cornell_underlight.ron`, plus two single-purpose repro scenes kept for shadow/IBL debugging: `sphere_probe.ron` and `shadow_probe_axes.ron` (both marked as probes in their headers).

Before descriptors are created, `initialize` parses the scene just to read `environment.skybox || environment.lighting`; a scene with neither skips the HDRI decode entirely and binds black/white defaults instead (`needs_hdri`, `renderer.rs:278-283`, `473-490`).

### Document schema (`tabula::SceneDocument`)

| Block | Contents |
| --- | --- |
| `name` | Display name. |
| `scene` | `exposure`, `background` (HDR clear colour). |
| `camera` | `position`, `target`, `up`, `fov`, `near`, `far`. |
| `environment` | Sky/lighting/shadow configuration (table below). |
| `materials` | `MaterialDef` resources referenced by id. |
| `meshes` | `MeshDef` resources mapping an id to a procedural primitive. |
| `nodes` | Recursive `NodeDef` tree with typed components. |

Unknown fields are rejected (`deny_unknown_fields`), and `Option` fields accept plain values through `IMPLICIT_SOME`.

### Node components

`add_scene_node` (`scene.rs:393-484`) creates one `scaena` entity per node and fills in:

| Component | Mapping |
| --- | --- |
| `transform` | `position`, `scale` taken verbatim; `rotation` and `angular_velocity` converted degrees → radians. |
| `visible` | Defaults to `true`. |
| `mesh` | `primitive` (default `"cube"`) resolved through `resolve_mesh`; `material` looked up by id; `cast_shadows` defaults to `true`. |
| `model` | glTF imported through `add_gltf` and parented under the node. |
| `light` | `kind` defaults to `point`; colour defaults to white, intensity to 1.0, range to 0.0; spots default to inner 15° / outer 30°; `cast_shadows` and `shadow_far` copied. |
| `collider` | Queued as `(entity, ColliderDef)` and turned into a body after the tree is built. |
| `children` | Recursed with the node as parent. |

`resolve_mesh` accepts either the id of a top-level `meshes` entry (whose `primitive` names the shape) or a primitive name directly. Primitives are uploaded once by `Primitives::load`: `cube`, `plane`, `sphere` (alias `ball`), `cylinder`, `capsule`, `cone`, `torus`. Unknown primitives log and drop the mesh.

glTF import (`add_gltf`) maps every glTF node to an entity, preserving the node hierarchy, and converts translation/rotation/scale animation channels into a `scaena` clip; the first clip of a model is played automatically.

### Materials and bindless textures

`setup_scene_from_file` builds one `memoria::Material` per `MaterialDef`: shader name defaults to `"pbr"`, texture paths resolve under `assets/`, albedo/emissive textures load as sRGB and normal/metallic-roughness/AO as linear, and the scalar factors (`roughness`, `metallic`, `normal_scale`, `transmission`, `clearcoat`, `clearcoat_roughness`, `double_sided`, `alpha_cutoff`) plus `alpha` (`opaque`/`mask`/`blend`) are copied across.

`ensure_material_set` then claims five consecutive slots per material in the single bindless heap (`MATERIAL_TEXTURE_HEAP = 1024`): albedo, normal, metallic-roughness, AO, emissive, with `default_white`/`default_normal` substitutes. The five indices are stored in `Material::texture_heap_indices` and pushed per draw.

`tabula` also defines standalone `.mat.ron` material files (`StandaloneMaterial`, `parse_material_file`, `save_material_file`), but `nucleus` only consumes inline `materials: [...]`; there is no `assets/materials/` directory and no `.mat.ron` loading in this crate yet.

### Environment block

| Field | Default when absent | Effect |
| --- | --- | --- |
| `skybox` | `false` | Adds a `Skybox` entity (cube mesh scaled 10) with the HDRI as albedo, rendered by the `skybox` pipeline. |
| `lighting` | `false` | Enables HDRI diffuse (SH9) and specular IBL; `false` forces `ibl_scale = 0`. |
| `ibl` | `1.0` (only used when `lighting`) | Specular IBL multiplier. |
| `ambient` | `None` | Flat ambient fill; with `lighting = false` ambient becomes `Some(ZERO)`. |
| `gravity` | `(0, -9.81, 0)` | Passed to `physica::Physics::new`. |
| `shadows` | `false` | Master switch for the shadow atlases and passes. |
| `shadow_resolution` | `2048` | Directional cascade atlas size. |
| `shadow_spot_resolution` | `1024` | Spot atlas size. |
| `shadow_point_resolution` | `1024` | Point atlas size. |
| `shadow_near` | `0.05` | Near plane of spot/point shadow projections. |
| `cascade_fractions` | `[0.05, 0.2, 0.55, 1.0]` | CSM far bounds as fractions of the camera depth range. |

Text scenes also zero `scene.global_light_color`, so the legacy global directional never contributes; the only directional light is an explicit `light` node.

Camera: `look_at(position, target, up)` with a default of `(0, 2.5, 2.5) → (0, 2, 0)`; `fov` defaults to 45°, `near` to 0.1, `far` to 100. `initialize` places the camera at `(0.2, 1.5, 6.5)` looking at `(0.9, 1.0, 0.0)` before the scene overrides it.

After nodes and physics are built, every material gets a bindless set, then `scene.update(0.0)` populates ECS globals before the first frame.

## Lights

Every scene light is packed into a per-frame-in-flight `STORAGE_BUFFER` at set 0 binding 5 (`MAX_LIGHTS = 64`). Each entry is `LightGpu` (64 bytes):

```rust
position_intensity: [f32; 4], // xyz = world position, w = intensity
direction_type:    [f32; 4], // xyz = direction the light shines toward, w = kind
color_range:       [f32; 4], // rgb = colour, a = distance cutoff (0 = none)
params:            [f32; 4], // x = cos(inner), y = cos(outer), z = slot, w = far
```

Kinds: `0.0` directional, `1.0` point, `2.0` spot (`LightGpu::TYPE_*`). Entries past `light_count` are `LightGpu::disabled()`, whose `params.z` is `-1.0` so the shader never samples a shadow map for them.

Packing (`light_uniforms`, `renderer.rs:60-216`):

- If `scene.global_light_color` is non-zero, a legacy global directional is emitted first with intensity 1.0 and `direction = -global_light_dir`.
- Every `Light` ECS component follows in query order, capped at 64 (extra lights log a warning and are dropped).
- Position comes from `GlobalTransform`; spot and directional lights aim along their node's local `-Z`; point/spot intensity lives in `position_intensity.w`; spot cones become `cos(inner)`/`cos(outer)` in radians.
- `color_range.w` is `range.max(0.0)`; point/spot attenuation is `1/(1 + d²)` with an optional range cutoff.

Shadow-slot assignment (only when `shadow_config.enabled` and the light's `cast_shadows` is true):

| Kind | Slots | Conditions |
| --- | --- | --- |
| Directional | 1 (CSM atlas, `params.z = 0`) | First shadow-casting directional only. |
| Point | 2 (`params.z = 0` or `1`) | Written in query order; `params.w` = far. |
| Spot | 2 (`params.z = 0` or `1`) | Written in query order; `params.w` = far. |

Far fallback for both point and spot lights: `shadow_far > 0` → light `range` (`color_range.w`) → `POINT_SHADOW_DEFAULT_FAR = 20.0`. Lights without a slot keep `params.z = -1.0` and are lit without shadows.

The returned `ShadowSlots` struct is what `draw_frame` renders: at most one directional, two point and two spot lights.

## Shadows

`ShadowConfig` is authored entirely by the scene (the engine keeps only atlas layer caps):

```rust
enabled: bool,
dir_resolution: u32,      // one layer per cascade
spot_resolution: u32,     // one layer per shadowed spot
point_resolution: u32,    // six layers per shadowed point
near: f32,
cascade_fractions: Vec<f32>,
```

Capabilities (`shadows.rs:85-91`): `CASCADE_COUNT = 4`, `POINT_SHADOW_COUNT = 2`, `POINT_SHADOW_LAYERS = 12`, `SPOT_SHADOW_COUNT = 2`, `POINT_SHADOW_DEFAULT_FAR = 20.0`.

Atlases (`create_shadow_targets`, `shadows.rs:119-213`), all `D32_SFLOAT` array images created as `machina::ShadowTarget`s:

| Atlas | Layers | Resolution | Sampled at |
| --- | --- | --- | --- |
| Directional (CSM) | 4 (`1` when disabled) | `dir_resolution` (`4` when disabled) | binding 6 |
| Point | 12, layer `slot * 6 + face` (`1` when disabled) | `point_resolution` (`4`) | binding 7 |
| Spot | 2 (`1` when disabled) | `spot_resolution` (`4`) | binding 9 |

Disabled shadows still create one-layer 4×4 dummies so bindings 6/7/9 always reference valid views. The sampler is linear/linear, `CLAMP_TO_EDGE`, no anisotropy, `max_lod 0`. `write_shadow_descriptors` writes the three sampled array views into every per-frame global set.

### Matrices

All builders emit Vulkan-convention depth (`z_ndc ∈ [0, 1]`): `to_vulkan_depth` remaps a GL projection with `z' = 0.5·(z + w)`.

- **CSM** (`cascade_splits` + `cascade_shadow_matrices`): splits are `near + fraction·(far − near)`. Each cascade band is unprojected from the camera's `view * proj`, fitted with `look_at` from `center − direction·50` and an orthographic projection over the band, padded by 1 unit, `near = 0.1`, `far = max(−min.z + camera.far()·0.5, near + 1.0)`. Fractions missing from the scene list fall back to `1.0`; the whole array stays identity when no directional light owns a slot.
- **Point** (`point_shadow_matrices`): 90° perspective, aspect 1, near = `shadow_config.near`, far = `light.far.max(near + 0.1)`, one right-handed look-at per `FACE_FORWARDS`/`FACE_UPS` pair.
- **Spot** (`spot_shadow_matrix`): perspective at twice the outer cone angle, aspect 1, up vector via `spot_up`.

### Depth storage, PCF and bias

- Directional cascades store the rasterizer's NDC depth (linear in view depth, `flags.x = 0`).
- Point and spot layers store the normalized ray distance `dist / far`, written by the shadow pass through `SV_Depth` (`flags.x = far`, `flags.y/z` = projection x/y scale). The scene pass compares world distances with a distance-invariant bias.
- Lookup (`lighting/shadows.slang`): manual 3×3 PCF over `Sampler2DArray<float>`, cascade chosen by positive view depth against `cascadeSplits`, point face chosen by dominant axis then projected with `pointShadowVP[slot*6+face]`, uv from NDC. No comparison samplers, no hardware cube sampling.
- Bias: window-depth `shadowBias = max(3(1−NdotL), 1)·texel·2 + 0.0005` for CSM, world-unit `distanceBias = 2·faceTan·dist·texel·(1 + 1.5·slope)` divided by `far` for point/spot. CSM also offsets the sample position along the geometric normal by `(0.015(1−NdotL) + 0.005)·(cascade+1)`.

`record_shadow_passes` renders one dynamic-rendering pass per layer: clear depth to 1.0, bind the depth-only pipeline, and draw every renderable that is visible, has a mesh, has a material, is neither `skybox` nor transparent, and has `cast_shadows = true`. Push constants are `ShadowPush { light_vp: light_vp * model, flags }`, vertex stage only.

Slot metadata the scene pass reads: `params.z` is the slot (CSM / point / spot index, `< 0` = unshadowed) and `params.w` is the far plane the point/spot atlas was rasterized with, so lookups un-normalize with the same value (0 and unused for the directional, which selects a cascade instead).

## Frame

`draw_frame` (`renderer.rs:617-1197`) executes one submission per frame slot:

1. Return early when minimized, or when `needs_resize` is set (recreate the swapchain and skip the frame).
2. Compute frame time (first frame forced to 1/60 for stats), update the rolling average, log a hitch line above 40 ms.
3. Wait the slot fence, save any pending capture readbacks, read the slot's timestamp pool (8 queries → shadow/scene/UI/composite ms).
4. `acquire_next_image` with the slot's `image_available` semaphore; suboptimal/out-of-date set `needs_resize`.
5. Reset the fence; move the camera from `petra::Input` only while captured; `CONCORDIA_AUTO_CAM` can override the camera (diagnostic).
6. `scene.update(frame_time)`, then `step_physics`.
7. Build the overlay UI via `overlay.run` (egui tessellation and texture uploads) when the overlay exists.
8. `light_uniforms` + `cascade_splits` + the three matrix arrays, then rewrite the slot's UBO and light SSBO.
9. Record into the slot's command buffer (`reset`, `begin(true)`), resetting the slot's 8-query timestamp pool (two timestamps per pass).
10. Record passes, in this order:
    - **Shadow atlases**: barrier atlases `DEPTH_READ_ONLY → DEPTH_ATTACHMENT` (skipped when they are already attachment layout), `record_shadow_passes` when enabled, barrier back to `DEPTH_READ_ONLY` for sampling. Barriers run every frame, even with shadows disabled.
    - **UI**: transition the overlay's sRGB target to `COLOR_ATTACHMENT`, `overlay.record_ui`, transition to `SHADER_READ_ONLY`.
    - **Scene (HDR)**: transition the `R16G16B16A16_SFLOAT` colour target to `COLOR_ATTACHMENT` and its `D32_SFLOAT` depth from `UNDEFINED`, `begin_rendering` with the scene `background` as clear colour, `record_scene`, end, then transition the colour target to `SHADER_READ_ONLY` for the composite.
    - **Composite**: transition the swapchain image `UNDEFINED → COLOR_ATTACHMENT`, `begin_rendering` (cleared), bind `registry.composite()` with `[global_set, composite_set]`, `draw(3)`. When a UI set exists, a second `begin_rendering_load` pass binds `registry.ui_composite()` with `[ui_set]` and draws the overlay on top.
    - **Present handoff**: `COLOR_ATTACHMENT → PRESENT_SRC_KHR` (replaced by a transfer copy when a shot is due).
11. `end`, mark timestamps written, `submit(image_available, command_buffer, render_finished, fence)`, `present(render_finished, image_index)`; suboptimal/out-of-date set `needs_resize`.
12. Store the CPU section breakdown for the next hitch line, advance `frame_index = (frame_index + 1) % 2`, increment `frame_counter`, `input.end_frame()`.

Two frames in flight (`MAX_FRAMES_IN_FLIGHT = 2`) own, per slot: in-flight fence, command buffer, acquire/present semaphores, global UBO, light SSBO, global descriptor set, and a timestamp query pool. `timestamp_written` is a `[bool; 2]` guard so a slot's queries are only read after a submission actually wrote them.

Synchronisation is explicit Vulkan 1.3 sync2 only (`image_barrier2`, `image_barrier2_layers`); layout state is tracked in `shadow_in_attachment_layout`, `scene_color_shader_layout` and `ui_color_shader_layout`.

### Render extraction (`record_scene`)

A single ECS query `(EcsEntity, &GlobalTransform, &Renderable, &NodeLink)` sorts entities into skyboxes, opaque and transparent (transparent sorted back-to-front by squared distance from the camera). Draw order: skybox → opaque → transparent. Hidden nodes (`scene.is_visible`) and nodes without a material are skipped.

### `draw_entity`

Resolves the pipeline with `registry.get_variant(shader_name, is_transparent, double_sided)` (falling back to the base shader), binds set 0 (global) and set 1 (bindless heap), pushes the 160-byte `PushConstants`, and draws indexed or non-indexed. Skybox materials use `Mat4::from_translation(camera.position)` as the model matrix so the sky follows the viewer.

## Uniforms

`GlobalUniforms` (1,520 bytes) mirrors `GlobalUBO` in `core/frame.slang`; offsets are asserted by `uniforms.rs:142`:

| Offset | Field | Meaning |
| --- | --- | --- |
| 0 | `view_pos: [f32; 4]` | Camera position, `w = 1`. |
| 16 | `view: [[f32; 4]; 4]` | Camera view. |
| 80 | `proj: [[f32; 4]; 4]` | Camera projection (column-major). |
| 144 | `exposure: f32` | Tone-mapping exposure. |
| 148 | `fxaa_enabled: f32` | `0` disables FXAA; `1` enables it. |
| 152 | `output_mode: f32` | 0 = linear for an sRGB swapchain, 1 = PQ for HDR10. |
| 156 | `ibl_scale: f32` | Specular IBL multiplier (0 for enclosed scenes). |
| 160 | `irradiance_sh: [[f32; 4]; 9]` | Diffuse SH9, already divided by π. |
| 304 | `light_count: u32` | Valid entries in the light SSBO. |
| 308 | `_pad: [u32; 7]` | Reproduces the std140 gap before `cascadeSplits`. |
| 336 | `cascade_splits: [f32; 4]` | Positive view-space depth of each cascade's far bound. |
| 352 | `dir_shadow_mat: [[[f32; 4]; 4]; 4]` | World → light clip per cascade. |
| 608 | `spot_shadow_mat: [[[f32; 4]; 4]; 2]` | World → light clip per shadowed spot. |
| 736 | `point_shadow_vp: [[[f32; 4]; 4]; 12]` | Per-face matrix, layer `slot * 6 + face`. |
| 1504 | `shadow_texel: [f32; 4]` | `1/dir_res`, `1/spot_res`, `1/point_res`, `near`. |

The `_pad` field is load-bearing: std140 gives the shader's `uint3 pad_` a 16-byte base alignment, so `cascadeSplits` starts at 336 while `lightCount` ends at 308. Writing tightly would shift every shadow matrix and scramble all lookups while `view`/`proj` stayed correct.

`irradiance_sh_uniforms`: an `ambient` override writes only `L0 = ambient / 0.282095` (all other bands zero); otherwise the loaded `Environment::irradiance_sh`; otherwise zeros.

`PushConstants` (160 bytes, matching `MATERIAL_PUSH_SIZE` in `lumen` and `machina`'s `maxPushConstantsSize` check):

```rust
model:          [[f32; 4]; 4], // object transform (camera translation for skybox)
base_color:     [f32; 4],
surface:        [f32; 4],      // roughness, metallic, transmission, normal scale
options:        [f32; 4],      // alpha cutoff, mask enabled, clearcoat, coat roughness
emissive:       [f32; 4],      // emissiveFactor rgb, emissive strength
tex_indices:    [f32; 4],      // bindless heap: albedo, normal, MR, AO
emissive_index: f32,           // bindless heap: emissive
_pad:           [f32; 3],
```

Local capacities: `MAX_FRAMES_IN_FLIGHT = 2`, `MAX_LIGHTS = 64`, `MATERIAL_TEXTURE_HEAP = 1024` (must stay below `maxPerStageDescriptorSamplers`).

### Descriptor sets

- **Set 0 (global, VS+FS)**: 0 = `UNIFORM_BUFFER` (per frame); 1–4 = combined image samplers (`skybox` equirect HDRI, `irradianceMap`, `prefilterMap` — all three written from the same HDRI view — and `brdfLUT`); 5 = `STORAGE_BUFFER` (lights); 6 = directional atlas, 7 = point atlas, 9 = spot atlas (8 reserved, unused). Missing HDRI swaps in `default_black`/`default_white`.
- **Set 1 (material)**: one bindless array binding 0 with 1,024 combined image samplers, filled with `default_white` at creation and overwritten slot-by-slot by `ensure_material_set`.
- **Composite/UI layout**: bindings 0 and 1, both combined image samplers. The composite set writes binding 0 = scene colour; each UI set writes binding 0 = overlay sRGB view; binding 1 is unused.
- The descriptor pool provisions 10 UBOs, `200 + 1024` samplers and 4 storage buffers across 50 sets.

## Physics

`build_physics` (`physics.rs:14-97`) creates `physica::Physics` with the scene gravity and one body per collider node:

- Body kinds: `static`, `dynamic` (default), `kinematic`.
- Shapes: `ball`/`sphere` (radius default `max(scale)·0.5`), `capsule` (`radius` default `min(x, z)·0.5`, `half_height = max(h/2 − r, 0.01)`), `cylinder` (`half_height = h/2`, same radius default), `box` (half extents from an explicit `size` or the node's world scale; the default shape).
- Defaults: friction 0.7, restitution 0.1, gravity scale 1.0, linear damping 0.0, angular damping 0.05, CCD off.

`step_physics` (`physics.rs:100-149`) calls `physics.step(frame_time)` (an accumulator with a fixed step inside `physica`) and returns early when no substep ran. Otherwise every **dynamic** body's pose is written back: world matrix `Mat4::from_rotation_translation(state.rotation, state.position)` → `parent_global.inverse() * world` → local position + rotation, with `angular_velocity` zeroed because the solver owns these bodies. Finally `scene.update(0.0)` refreshes children before rendering. `PhysicsBody { entity, handle, dynamic }` lives in `uniforms.rs`.

Only the presence of collider nodes enables the solver; a scene without them keeps `physics = None`.

## Event loop

- `main` creates the event loop with `ControlFlow::Poll`, runs `Engine`, then tears down GPU resources explicitly before dropping the context and the window.
- `ApplicationHandler::resumed` initializes exactly once (guarded by `window.is_none()`).
- `window_event` forwards events to the overlay first; unconsumed events reach `petra::Input`. Close exits, resize sets `minimized`/`needs_resize`, `Escape` releases mouse capture, `RedrawRequested` calls `draw_frame` (a render error prints and exits).
- `device_event` feeds raw mouse deltas to `petra::Input`; `about_to_wait` requests a redraw every iteration, so the loop is a continuous poll.
- `Engine`'s field order is the drop order: overlay, pipelines, assets/environment/scene, render and shadow targets, descriptor sets and buffers, then context, then window.

## Environment variables

Only the variables actually read by this crate:

| Variable | Read at | Use |
| --- | --- | --- |
| `CONCORDIA_SCENE` | `renderer.rs:265` | Scene path relative to `assets/`; empty/unset falls back to `scenes/demo.ron`, then the built-in demo. |
| `CONCORDIA_HDRI` | `renderer.rs:477` | HDRI path relative to `assets/`; default `images/skybox/hdri/kloofendal_48d_partly_cloudy_puresky_4k.hdr`. Only read when the scene needs the environment. |
| `CONCORDIA_FXAA=1` | `main.rs` | Enable the optional FXAA pass in the final tone-map composite; disabled by default. |
| `CONCORDIA_NO_UI` | `renderer.rs:359` | Skips overlay creation entirely: no UI set, no UI pass, no UI composite. |
| `CONCORDIA_AUTO_CAM` | `renderer.rs:734` | **Diagnostic**: presence orbits the camera between the default view and the lamp corner on an 8 s cycle. |
| `CONCORDIA_SHOT` | `capture.rs:49` | **Diagnostic**: PNG path for a swapchain screenshot. |
| `CONCORDIA_SHADOW_SHOT` | `capture.rs:56` | **Diagnostic**: PNG path for a point-atlas depth dump. |
| `CONCORDIA_DIR_SHOT` | `capture.rs:61` | **Diagnostic**: PNG path for a CSM-atlas depth dump. |
| `CONCORDIA_SHOT_FRAME` | `capture.rs:79` | **Diagnostic**: capture frame counter (default 120) for all three shots. |

Variables read by other crates, not by `nucleus`: `CONCORDIA_HDR` (`machina`, HDR10 swapchain opt-in), `CONCORDIA_ASSETS_DIR` (`basis`), `CONCORDIA_NO_INSPECTOR` and a second `CONCORDIA_NO_UI` read in `vigil`.

## Capture diagnostics

`capture.rs` is explicitly temporary ("Remove once rendering is verified visually without a screen"). Three `Shot`s are created at startup from the environment: swapchain colour, point-atlas depth and CSM-atlas depth. A shot records once at `frame_counter >= CONCORDIA_SHOT_FRAME` and saves after the same slot's fence is waited:

- Colour decodes the swapchain format (BGRA/RGBA swizzle, or an approximate BT.2100 PQ decode for `A2R10G10B10_UNORM_PACK32`) into an RGBA8 PNG.
- Depth copies every atlas layer into one tall L8 PNG, recovering view distance either from NDC depth with `n·f/(f − (f−n)·z)` or, for point/spot layers, by scaling the stored `dist/far`. It relies on the atlases still being in `DEPTH_READ_ONLY_OPTIMAL` from the previous frame, so it records before the shadow pass flips layouts.

## Constraints

- `#![forbid(unsafe_code)]`; all Vulkan `unsafe` stays in `machina`.
- Single-threaded by construction: `Rc`/`RefCell` materials and `scaena` scene resources, one render thread.
- Scene errors are fatal at startup (`panic!("failed to load scene …")`); runtime lookups that can fail degrade instead (a missing material or unresolvable primitive leaves the node without a mesh/material; unknown primitives also log).
- Shaders are Slang-only under `assets/shaders/{core,lighting,materials,environment,passes}` plus `fullscreen.slang`, compiled to `assets/spv` (10 embedded SPIR-V blobs loaded by `lumen`). There is no GLSL mirror and no `.cscn` scene format.
- Shadow capability limits (4 cascades, 2 point, 2 spot) are compile-time constants; every other shadow parameter comes from the scene.

### Rough edges seen in the code

- **Duplicated matrix work.** CSM, point and spot matrices are built twice per frame — once in `record_shadow_passes`, once for the UBO in `draw_frame`. The values are identical; it is pure duplicate computation.
- **Profiling scaffolding still in the hot path.** Per-section CPU timers (`section!`), the >40 ms hitch `eprintln!`, `last_frame_breakdown`, the first-frame timing special case, and `point_shadow_far` (a `Cell` that exists only for the atlas-decode diagnostic) are debug aids rather than engine features.
