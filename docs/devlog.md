# 🔥 Concordia Dev-Log (Kinda Sorta)

## 📅 Dev‑Log Entry: 15.11.26 - Shadows, End to End

The shadow atlases were already wired in, but the Cornell blocks still looked flat. This pass settled the depth conventions, fixed the spot push constants, split `nucleus` into real modules, and verified the result by diffing frames with shadows on and off. It supersedes the "GL-style, everywhere" convention described in the 12.11 entry.

### What Achieved

#### 1. One Depth Convention
* Vulkan 1.3 maps NDC z straight to `[0, 1]`, so every GL-convention light projection is remapped (`to_vulkan_depth`) before it reaches the shadow pass or the UBO. The fragment shader compares against the same mapping.
* Directional cascades are orthographic and keep the rasterizer's NDC depth: linear in view depth, so the lookup needs no reconstruction.
* Point and spot faces write **normalized ray distance** (`dist / far`) through `SV_Depth`. Perspective NDC depth compresses distance quadratically (`z ~ 1 - c/d`), which makes a fixed window-depth bias detach from the caster as distance grows. Linear distance keeps the bias in world units: one texel footprint scaled by the surface slope, plus slack.
* The shadow vertex stage recovers the view-space ray from the clip position alone (clip x/y divided by the projection scale, `w = -view z`). Every clip component is projective-affine, so the varying interpolates exactly even across the huge triangles a wall projects to.
* Sampling stays a manual 3×3 PCF over linear-filtered `D32_SFLOAT`; fragments outside a cascade or face are treated as lit, not black.

#### 2. The Bug That Kept the Blocks Flat
* The spot push-constant `flags` carried `matrix.x_axis.x` / `matrix.y_axis.y` — axes of the **view-projection**, not the projection. The vertex stage divides clip x/y by those values to rebuild the ray, so any rotated spot would have written a corrupted distance to `SV_Depth`. The fix exposes `spot_projection_scale` (`1 / tan(outer)`, aspect 1) and a unit test pins it to the projection.
* The temporary diagnostics are gone: the forward shader no longer overrides output with world position, and the point lookup no longer dumps its intermediate values through a separate debug function.
* Shadows were verified by rendering the same camera twice, `shadows: true` and `shadows: false`, and diffing the frames. The difference isolates the two block shadows on the floor and the wall shadows, so a plausible-looking image cannot hide a dead lookup.

#### 3. `nucleus` Grew Modules
* `main.rs` keeps `Engine` state and the application lifecycle; `scene.rs` turns RON into the node tree and ECS, builds materials and physics nodes; `renderer.rs` owns initialization and the frame loop; `shadows.rs` owns the atlases, slot bookkeeping and matrix builders; `uniforms.rs` defines `GlobalUniforms` and `LightGpu`; `capture.rs` records diagnostic readbacks; `physics.rs` bridges Rapier.
* `GlobalUniforms` and `LightGpu` are `#[repr(C)]` with compile-time offset assertions, mirrored field for field by `core/frame.slang` and `core/types.slang`.
* Shadow and scene passes share one command buffer and one submission; each shadow layer is a `begin_rendering`/`end_rendering` pair over a depth-only layer view, and the atlas layout toggles once per frame instead of once per layer.

#### 4. The Cornell Scenes
* `cornell_box.ron` keeps one shadow-casting point light on the ceiling panel. The panel itself is a separate cube with `cast_shadows: false`, because an emitter that casts shadows blocks its own light. The point light has `shadow_far: 12.0`, comfortably past the room's ~8.7 m diagonal.
* `cornell_physics.ron` uses the same lighting with static walls/blocks and six dynamic cubes; the log reports 13 bodies (13 colliders), and the solver settles them on the floor.

```sh
CONCORDIA_SCENE=scenes/cornell_box.ron cargo run -p nucleus --release
CONCORDIA_SCENE=scenes/cornell_physics.ron cargo run -p nucleus --release
```

<small>Shadow mapping is three matrices that must agree, one depth convention that must not drift, and a bias measured in the same units as the comparison. Every remaining bug was one of those three.</small>

---



## 📅 Dev‑Log Entry: 12.11.26 (Night, part two) - Vulkan 1.3: No More Render Passes

The whole rendering stack moves to Vulkan 1.3 dynamic rendering and synchronization2: render passes, framebuffers and the legacy barrier API are gone from the engine.

### What Achieved

#### 1. Device
* Instance and device now require **Vulkan 1.3** (`select_physical_device` skips older devices) and enable the core `dynamic_rendering` + `synchronization2` features alongside `shader_draw_parameters`.
* `Context` no longer owns a render pass or framebuffers — it owns the swapchain image views, the raw image handles and the depth attachment, all of which bind directly to `vkCmdBeginRendering`.

#### 2. Pipelines Bind Formats, Not Passes
* `PipelineConfig` takes `color_formats: &[Format]` + `depth_format: Option<Format>` and builds with `PipelineRenderingCreateInfo` (`render_pass: null`). `lumen` builds the scene pipelines against the offscreen HDR format, the shadow pipeline against `D32_SFLOAT` with no colour attachment, and the composite against the swapchain format.
* egui's renderer switches from `RenderMode::RenderPass` to `RenderMode::DynamicRendering`.

#### 3. Everything Records `vkCmdBeginRendering`
* `CommandBuffer::begin_rendering` (colour view + clear, optional depth view + clear, extent) and `end_rendering` replace the three `begin_render_pass*` variants. One entry serves the UI pass, the scene pass, the composite and each shadow layer's depth-only pass.
* `RenderTarget`/`ShadowTarget` are pure attachment holders: images, views, extents — `resize` just recreates attachments, and pipelines (format-based) stay valid across resizes.

#### 4. Synchronization2 Barriers and the Layout Dance
* `cmd_pipeline_barrier2` (`ImageMemoryBarrier2`, stages2/access2) replaces the legacy barrier call. With render passes gone, layout transitions are the frame loop's explicit job:
  - swapchain images: `UNDEFINED → COLOR_ATTACHMENT → PRESENT_SRC` around the composite;
  - offscreen colour targets: tracked by the engine between `COLOR_ATTACHMENT` and `SHADER_READ_ONLY` (the composite samples them);
  - depth buffers: `UNDEFINED → DEPTH_ATTACHMENT` per frame (contents discarded; they are cleared);
  - shadow atlases: `DEPTH_READ_ONLY ↔ DEPTH_ATTACHMENT` via the existing state flag.
* Smoke tests exercise all of it, including an HDR10 swapchain recreate mid-run (resize) with zero validation errors on RADV/NVIDIA.

#### 5. Stats Warm-Up
* The overlay's frame-time readout no longer reports the first frame — which carried one-time pipeline compilation — as a 440 ms outlier; the warm-up frame is excluded and the steady state shows through immediately.

```sh
CONCORDIA_HDR=1 cargo run -p nucleus --release   # PQ swapchain + dynamic rendering
```

<small>The render pass API was invented to make drivers fast in 2015. Three barrier structs and one begin call do the same job in 2026, and the engine's layout discipline is now written in one function instead of hidden inside subpass dependencies.</small>

---



## 📅 Dev‑Log Entry: 12.11.26 (Night) - Scenes Save Themselves

The scene format gained the write half: scenes and materials round-trip through RON, and the vigil inspector grows Save buttons.

### What Achieved

#### 1. `Serialize` Everywhere
* Every `tabula` scene type now derives `Serialize` (plus `PartialEq` for round-trip assertions) alongside its `Deserialize`: `tabula::save_str`/`save_file` emit pretty RON through the same `IMPLICIT_SOME` options, so saved files read like hand-written ones.
* Round-trip tests: both shipped scenes parse → serialize → parse → full `PartialEq`, plus a synthetic document with every field filled and a standalone material.

#### 2. Standalone Material Files (`.mat.ron`)
* `MaterialDef`'s required `id` does not fit a standalone file, so a sibling `StandaloneMaterial` (same fields, optional id) carries `.mat.ron` files with conversions both ways; `parse_material_file` takes the id from the file name (`bricks.mat.ron` → `bricks`).

#### 3. The Inspector Saves
* vigil's inspector gains **Save scene** (writes `assets/scenes/<name>.scn.ron`) below the outliner and **Save material** (writes `assets/materials/<id>.mat.ron`) in the material editor, with inline green/red status feedback.
* Honest limits documented: transforms convert radians → degrees and lights reconstruct fully, but glTF imports, texture paths and mesh names are not recoverable from the scene graph — saved meshes reference the `cube` primitive and materials carry factors only. That is the trade-off of not duplicating a resource registry into the ECS; a future resource table (Phase 1) will close it.

---



## 📅 Dev‑Log Entry: 12.11.26 (Late Night) - Shadows Without Comparison Samplers

The engine now casts shadows from all three light kinds — cascaded maps for the directional sun, six-face atlases for point lights and 2D-array layers for spots — entirely with manual depth reconstruction and PCF. No comparison samplers, no hardware cube sampling, and every shadow parameter authored by the scene.

### What Achieved

#### 1. Scene-Driven Configuration
* Shadow resolutions (2048² directional atlas with one cascade per layer, 1024² point atlas with six layers per light, 1024² spots), the shadow near plane (0.05) and the cascade split fractions all come from the scene's `environment` block and flow into the shaders through a new `shadowTexel`/`cascadeSplits` section of the UBO. The engine keeps only capability limits: atlas layer counts.
* Lights author `cast_shadows` (default on) and `shadow_far` (0 = auto, falling back to the light's range). The first shadow-casting directional owns the CSM; the first two point and spot lights take atlas slots, advertised to the shader through `GpuLight.params.z`.

#### 2. Depth-Only Rendering
* `machina::ShadowTarget`: a layered `D32_SFLOAT` depth image with one framebuffer per layer and a `DEPTH_ATTACHMENT → DEPTH_ATTACHMENT` render pass; the frame loop toggles the atlases between attachment and `DEPTH_READ_ONLY` layouts with explicit barriers tracked by an engine-side state flag, since one command buffer contains both the shadow passes and the sampling scene pass.
* A dedicated shadow pipeline: position-only vertex input, empty descriptor sets, an 80-byte push constant (`lightVP * model`), depth write on, no culling. A depth-only fragment stage keeps the pipeline valid.
* `draw_frame` renders each assigned slot — 4 cascade layers, 6 faces per point slot, 1 layer per spot — with the same opaque renderables the scene pass draws (skybox and transparent skipped).

#### 3. Convention Discipline
* Everything is GL-style (z_ndc ∈ [-1, 1], window depth = 0.5·z_ndc + 0.5), so the fragment shader reconstructs depth analytically: cascade/spot samples compare against `0.5·z_ndc + 0.5` from the light matrices in the UBO; point lights compute `z_ndc` from the view-space distance along the face axis with the same perspective math the CPU projection used.
* Point faces are plain 2D-array layers rendered through `look_at` views built from shared CPU/shader `FACE_*` basis tables and sampled with a manual face mapping — hardware `SamplerCube` is never touched, so the GL/Vulkan cube convention mismatch cannot happen.
* PCF is a hand-rolled 3×3 tap with slope-scaled bias; cascade selection by fragment view depth against the scene's split fractions.

#### 4. A Latent Layout Bug
* `GlobalUniforms` still carried the old `lightDir`/`lightColor` fields the shader struct had already dropped — every field after them was misaligned in the UBO. Removing them aligns Rust and Slang layouts field-for-field again (the multi-light commit's smoke tests ran, but the visible result was silently wrong).

```sh
CONCORDIA_SCENE=scenes/cornell_box.ron cargo run -p nucleus   # point-light shadows in the box
```

<small>Shadows used to be the milestone that needed a week of conventions doc. The conventions doc ended up being eight bullet points, four of them "GL-style, everywhere, no exceptions".</small>

---



## 📅 Dev‑Log Entry: 12.11.26 (Even Later) - Scenes Speak RON Now

The hand-rolled `.cscn` parser is gone. Scenes are RON documents now, deserialized by `serde` into compile-time-checked structs — which also became the vehicle for the "everything scene-authorable" rule: shadow configuration now lives in the scene, not in engine constants.

### What Achieved

#### 1. The Format
* `assets/scenes/*.ron` replace the `.cscn` files. A scene is one `SceneDocument` value: `name`, `scene`, `camera`, `environment`, `materials[]`, `meshes[]`, `nodes[]` with nested `children`.
* RON's `IMPLICIT_SOME` extension is on, so optional fields read like plain values (`exposure: 1.0`); bare identifiers work for enums (`body: static`, `kind: point`).
* Every struct is `#[serde(deny_unknown_fields)]` — a typo like `colliders:` now fails the load naming the offending field, instead of the old parser's silent default. The dynamic `Props`/`Value` property bag and all of its stringly-typed accessors (`str("shader")`, `f32("intensity")`...) are gone.

#### 2. Shadow Config Is Scene Data
* `environment` gained typed shadow fields: `shadows`, `shadow_resolution`, `shadow_spot_resolution`, `shadow_point_resolution`, `shadow_near`, `cascade_fractions`. `nucleus` stores them in a `ShadowConfig` the renderer will consume; the engine keeps only capability limits (atlas layer counts), never resolutions or splits.
* Lights gained `cast_shadows` (default true) and `shadow_far` (0 = auto) in the scene file.

#### 3. The Port
* `tabula` was rewritten around `ron` + `serde::Deserialize` (no more hand-rolled line parser, no more `basis` dependency). `parse_file`/`parse_str` signatures unchanged; every consumer field-by-field migrated in `nucleus` (materials, camera, environment, transforms, lights, colliders — physics scenes produce the same 13 bodies as before).
* RON tuple syntax maps to fixed-size arrays (`(x, y, z)` → `[f32; 3]`); variable-length lists use square brackets (`cascade_fractions: [0.05, 0.2, 0.55, 1.0]`).
* Docs updated: README and `docs/crates/tabula.md` describe the RON schema; the crate doc records the parser's history.

```ron
(
  name: "The Cornell Box",
  environment: (skybox: false, lighting: false, shadows: true, shadow_resolution: 2048),
  nodes: [ (name: "CornellBox", children: [ (name: "Floor", mesh: (material: "white"), ...) ]) ],
)
```

<small>Two hundred lines of hand-rolled tokenizer for what `serde` does with a derive macro. The parser had one job and it still got `key = value` outside a block wrong only sometimes.</small>

---



## 📅 Dev‑Log Entry: 12.11.26 (Later) - The Light Array

One directional and one point light were hard-wired into the UBO. The engine now has a real light architecture: every scene light — directional, point, spot — is packed into a per-frame storage buffer and the shader loops over all of them.

### What Achieved

#### 1. `scaena::Light`
* `PointLight` grew into a general `Light` component (`kind` = directional | point | spot, plus `range` and spot cone angles). Spot and directional lights aim along their node's local `-Z`, so rotating a node rotates the light, matching Godot's convention.
* `PointLight` survives as a type alias; the inspector's colour/intensity editing keeps working untouched.
* The `light` component block in `.cscn` now accepts `kind = point|spot|directional`, with `inner`/`outer` (degrees) and `range` for spots. Spot cones soften smoothly between outer and inner.

#### 2. Light Storage Buffer
* Set 0 gained binding 5: a `STORAGE_BUFFER` carrying up to 64 `GpuLight` entries (64 bytes each, four float4s) — position+intensity, direction+kind, colour+range, cone/shadow params.
* `machina::DescriptorSet::write_storage()` writes the new binding type; the pool grew a `STORAGE_BUFFER` slot.
* Like the UBO, the light buffer is one per frame in flight — no CPU/GPU race.
* The scene's legacy global directional (the one the inspector edits) becomes light 0; every `Light` component follows in ECS order. `GlobalUniforms` dropped its single point-light fields and carries only `lightCount`.

#### 3. Shader
* `frag.slang` replaces the two hard-coded light branches with one loop over `lights[]`: directional radiance directly, inverse-square falloff plus optional range cutoff for points, and a hand-rolled smooth cone falloff for spots (GLSL `smoothstep` demands `edge0 < edge1`; cos outer < cos inner).
* All seven Slang shaders recompiled; the PBR shading function (`shadeDirect`/`shadeCoat`) is unchanged — the loop just feeds it more lights.

```sh
CONCORDIA_SCENE=scenes/cornell_box.cscn cargo run -p nucleus
```

<small>Adding a second point light used to mean editing the UBO struct, the shader and the inspector. Now it means writing one more line of scene file.</small>

---

## 📅 Dev‑Log Entry: 12.11.26 - Startup Gets Out of Its Own Way

The engine spent the first seconds of every launch doing work it did not need, in ways the GPU could not see, while the window sat invisible on Wayland. All four are fixed, plus the frames-in-flight uniform hazard.

### What Achieved

#### 1. The Cornell Box Stops Loading the Sky
* `Environment::load()` used to decode the 4K HDRI (8.4M pixels), convert 33.5M floats to f16, project all 8.4M pixels onto SH9 and integrate 8.4M GGX samples for the BRDF LUT — unconditionally, even for `cornell_box.cscn` where `skybox = false` and `lighting = false`.
* `nucleus` now peeks at the scene's `environment` block before allocating descriptors. Sealed indoor scenes skip the HDRI entirely and bind the default 1×1 textures; total startup saving: the whole multi-second pipeline.
* The SH9 projection now runs on a 256×128 solid-angle-weighted downsample (`downsample_hdr`). SH9 cannot represent frequencies above l = 2, so the coefficients are identical — the downsample weights by `sin(θ)` because equirect texels are not equal-area.
* The split-sum BRDF LUT is a mathematical constant and is now cached at `assets/cache/brdf_lut_128_rgba16f.bin` (128 KB). First launch bakes it (~150 ms), every launch after loads it.
* `rgba16_bytes` is parallelised over row chunks across scoped threads.
* Measured: outdoor scene HDRI load ~3.9 s → ~1.1 s; indoor scene ~0 s.

#### 2. Dependencies Stop Being Deliberately Slow
* The workspace now sets `[profile.dev.package."*"] opt-level = 3`. `image`, `gltf`, `half` and `rapier3d` were previously compiled with zero optimisation in debug builds — decoding the helmet's 2048² textures was 10–25× slower than it needed to be.

#### 3. One Command Buffer Per Texture
* `transition_image_layout`, `copy_buffer_to_image` and `generate_mipmaps` each allocated, submitted and `queue_wait_idle`'d a command buffer — three full GPU stalls per texture.
* `machina::Gpu::upload_texture(TextureUploadDesc)` records the transition, the mip-0 copy, the mip-chain blits and the final shader-read transition into a single command buffer: one submit, one wait. The old helpers were refactored into `record_*` building blocks and stay available.

#### 4. The Window Exists Before the Assets Do
* On Wayland a surface is invisible until its first `vkQueuePresentKHR`, so the window appeared only after the entire asset load finished. `Context::present_clear()` presents one cleared frame right after device creation, before the blocking load; the engine's first real frame reuses frame 0's fence and command buffer.

#### 5. Uniform Buffers Stop Racing Frames in Flight
* The engine runs with two frames in flight but had one global UBO and one global descriptor set, overwritten by the CPU while the previous frame's command buffer might still be reading it.
* There are now `MAX_FRAMES_IN_FLIGHT` uniform buffers and descriptor sets; frame N writes and binds slot N. The known data race is gone without needing a fence-aware allocator.

#### 6. Docs
* `README.md` is a proper project README now; the devlog moved to `docs/devlog.md` and every crate got `docs/crates/<crate>.md`.

```sh
CONCORDIA_SCENE=scenes/cornell_box.cscn cargo run -p nucleus   # boots without touching the sky
```

<small>The BRDF LUT took 153 ms to bake the first time and will never take that again; it was 8.4M sqrt calls pretending to be scene data.</small>

---

## 📅 Dev‑Log Entry: 11.11.26 (Very Late Night, Again) - Nodes and ECS

The scene is now two layers instead of one graph pretending to be two things. Authoring stays a tree; execution moves to `hecs`. The `.cscn` format was reimagined around that split, and the Cornell Box finally lost its directional/ambient crutches.

### What Achieved

#### 1. Two Layers, One Scene
* **Nodes** are the authoring layer: a traditional parent → children tree with names, local transforms, visibility, render resources and optional light components. This is what the outliner, inspector, serialization and relative transforms use. Nodes are few, heavy and mutable.
* **ECS entities** are the execution layer: every node mirrors into a `hecs` entity with `NodeLink`, `LocalTransform`, `GlobalTransform`, `EcsParent`, `EcsChildren`, `Renderable` and `PointLight`. Transform propagation and render extraction query flat component storage.
* `Scene::update` syncs nodes → ECS, propagates world matrices through the ECS hierarchy, then copies globals back for the inspector and physics. Nodes remain the source of truth for local state.
* `hecs` is pure Rust and safe, so `#![forbid(unsafe_code)]` still holds everywhere outside `machina`.
* `Renderable` is currently a marker: meshes and materials use `Rc`/`RefCell` and are not `Send + Sync`, so GPU resources stay on the node until the renderer grows a stable resource-ID table. The extraction system already queries ECS and resolves the node through `NodeLink`.

#### 2. `.cscn` v4
* Files start with `cscn 4`. Nodes nest directly, which makes the hierarchy visible in the file instead of encoded as `parent="Path"` strings.
* Each node contains component blocks: `transform`, `mesh`, `model`, `collider`, `light`. Blocks become ECS components when loaded.
* Top-level `scene`, `camera`, `environment`, `material` and `mesh` blocks stay flat resources. Values are numbers, booleans, quoted/bare strings, and `[x, y, z]` / `[r, g, b, a]` vectors. `#` and `//` are comments.
* `tabula` keeps a small IR and six unit tests, including one that parses both shipped Cornell scenes so the format and assets cannot drift apart silently.

#### 3. Point-Light-Only Cornell
* `environment { lighting = false }` disables the HDRI's diffuse and specular contribution; the scene has no ambient and no directional key.
* The ceiling `LightPanel` node carries both a `mesh` and a `light` component (`kind = point`, intensity 35). It is the only thing lighting the room.
* The point light's position comes from its ECS `GlobalTransform`, so moving the panel moves the light. The inspector exposes point-light color and intensity alongside the transform.
* The point light flips its shading normal toward the light before evaluating the BRDF, so a thin wall is lit from whichever side the lamp sits on. Without shadow maps, a fixed normal left the Cornell walls dark when their authored side faced away; both Slang and the GLSL mirror do the flip per light.
* Physics scenes use the same v4 nodes: colliders are a `collider` block (`body = static|dynamic|kinematic`, plus shape, friction, restitution and damping properties). `cornell_physics.cscn` now logs 13 bodies.

```sh
CONCORDIA_SCENE=scenes/cornell_box.cscn cargo run -p nucleus
```

<small>The scene tree tells you where things are; the ECS tells you what the machine should do with them. Keeping both is cheaper than making one pretend to be the other.</small>

---

## 📅 Dev‑Log Entry: 11.11.26 (Very Very Late Night) - Rapier Moves In

The Cornell Box can now be dropped into. Physics is in, it is pure Rust, and it fits the same crate rules as everything else: safe API, cargo-only, and nothing outside `machina` touches a raw pointer.

### What Achieved

#### 1. `physica`
* New `physica` crate wrapping Rapier 0.36. It owns a `PhysicsWorld`, a 1/120 s fixed timestep and the accumulator; the engine keeps owning the scene graph.
* Bodies are described with a `BodyKind` (`Static`, `Dynamic`, `Kinematic`), a `Shape` (box, ball, capsule, cylinder), a world pose, friction, restitution, damping, gravity scale and an optional CCD flag.
* `glam` quaternions cross the boundary by components, because `basis` and Rapier currently link different `glam` releases. No `nalgebra` types leak into the engine.
* `step(frame_time)` consumes the frame delta in fixed steps and caps catch-up at four steps, so a stalled frame does not turn into a physics spiral. Two unit tests cover settling and the accumulator.

#### 2. Scene Integration
* Text scenes accept `RigidBody3D`, `StaticBody3D`, and `KinematicBody3D` nodes. They keep their `mesh`/`material`, so the collider and the visual are authored on the same node.
* Collider size defaults to the node's world scale (correct for the procedural unit cube) or can be overridden with `size`, `radius` and `height`. `friction`, `restitution`, `gravity_scale`, `linear_damping`, `angular_damping` and `ccd` are per-node properties.
* `[scene] physics_gravity` sets gravity. The presence of any body node is what enables the solver; scenes without bodies keep their old draw-only path.
* After each frame's fixed steps the dynamic poses are written back to the scene, converted from world space back to local space using the parent's current matrix, then `scene.update(0.0)` refreshes the hierarchy before rendering. Kinematic targets have an API for later moving platforms.
* Physics runs before the render pass and borrows `physics`/`scene` as separate fields, so it does not conflict with the `Context` borrow held by the frame loop.

#### 3. The Cornell Box Drops
* `assets/scenes/cornell_physics.cscn` makes the room and both classic blocks static bodies, then spawns six small cubes above them. They fall, bounce, and settle on the floor and on the blocks.
* The falling cubes use painted-gold/white/red/green materials rather than true metals: the box is sealed and specular IBL is zero, so a metal would have nothing to reflect.
* `physics: 14 bodies (14 colliders)` is logged at startup, which is the only instrumentation currently needed to know the scene and the solver agree on how many things exist.

```sh
CONCORDIA_SCENE=scenes/cornell_physics.cscn cargo run -p nucleus
```

<small>Rapier is pure Rust, which means the physics engine and the renderer can now both be blamed in the same language.</small>

---

## 📅 Dev‑Log Entry: 11.11.26 (Very Late Night) - Text Scenes, Cornell Box

The engine can be told what to draw without recompiling it. Scenes are now Godot-flavoured text files parsed by a new crate, and the first thing built with them is the Cornell Box — red wall, green wall, two blocks, one very bright ceiling panel.

### What Achieved

#### 1. `tabula` — Text Scenes
* New `tabula` crate: a pure parser that turns the format into a small IR, with no GPU or scene-graph knowledge. `nucleus` bridges the IR to `memoria`/`scaena`.
* Syntax is INI-like: `[gd_scene format=3]`, `[scene]`, `[ext_resource]`, `[sub_resource]`, `[node]`, then `key = value` lines. Comments are `#`, `;` or `//`. Values understand `Vector2()`, `Vector3()`, `Color()` (3 or 4 components), booleans, integers, floats and quoted or bare strings.
* Resources are referenced by `id`: a material names its textures (`albedo`, `normal`, `metallic_roughness`, `ao`, `emissive`), and a node names a `mesh` (`cube` for now, or a `[sub_resource type="Mesh"]`) and a `material`.
* Nodes use the Godot parent-path convention (`parent="."` for the root, `parent="Room"` for a child). `Model`/`GLTF` nodes import a `.glb` and hang its hierarchy under the node, so text scenes and glTF assets compose.
* `CONCORDIA_SCENE=scenes/cornell_box.cscn` loads a text scene; leaving it unset keeps the old demo. Paths resolve under `assets/` like every other asset.

#### 2. Scene-Level Lighting Knobs
* `[scene]` now controls `light_dir`, `light_color`, `light_intensity`, `exposure`, `ibl_scale`, `ambient`, `background`, `skybox` and the camera (`camera_position`, `camera_target`, `camera_up`, `camera_fov`, `camera_near`, `camera_far`).
* The previously unused UBO padding float is now `ibl_scale`, multiplying the specular IBL in both Slang and GLSL. Indoor scenes set it to zero so the outdoor HDRI stops leaking reflections into a sealed room.
* `ambient` overrides the HDRI's SH9 diffuse irradiance with a single constant term (`L0` only), giving an enclosed scene a controllable fill light without inventing a GI solver.
* Fixed the emissive fallback: a material with an `emissive_color` but no emissive texture was sampling `default_black`, so scalar emission multiplied itself by zero. It now falls back to white.

#### 3. The Cornell Box
* `assets/scenes/cornell_box.cscn` builds the classic 5×5×5 room from thin cube walls: white floor/ceiling/back, red left, green right, a black-albedo emissive ceiling panel, and the two rotated blocks.
* There is no global illumination and no shadow mapping, so the room is approximated with a directional ceiling light for the floor and block tops plus a constant ambient fill for the verticals. The emissive panel supplies the visible highlight.
* Skybox off, specular IBL zero: the box is sealed, so nothing outside should be reflected inside.

```sh
CONCORDIA_SCENE=scenes/cornell_box.cscn cargo run -p nucleus
```

<small>The first text scene reproduces a 1984 lighting experiment, which is a very elaborate way to avoid writing a scene editor.</small>

---

## 📅 Dev‑Log Entry: 11.11.26 (Late Night) - HDR10 Out, Metal Fixed, Sky Seam Dead

The engine now hands the compositor an actual 10-bit PQ signal instead of lighting an sRGB swapchain and calling it HDR. Scene and UI render into separate offscreen targets, a composite pass does exposure + ACES and then either sRGB or SMPTE ST 2084 encoding, and the swapchain carries Rec. 2020 / D65 HDR metadata. The demo cube is also gold now, because it turned out "gold" meant "dark purple marble with a near-black F0".

### What Achieved

#### 1. HDR10 Swapchain
* `machina::Context` asks the surface for `A2B10G10R10_UNORM_PACK32` + `HDR10_ST2084_EXT` first (falling back to `A2R10G10B10`), and only then for an sRGB format. The selected format and colour space are logged at startup.
* `VK_EXT_swapchain_colorspace` is enabled on the instance and `VK_EXT_hdr_metadata` on the device; after every swapchain (re)creation the context advertises Rec. 2020 primaries, D65 white, a 1000 cd/m² peak, and MaxCLL/MaxFALL values.
* `CONCORDIA_HDR=1` opts into the HDR10 path; SDR is the default, because most panels (including this laptop's) have no HDR metadata and a down-converted PQ signal looks washed out. The stats panel now shows the active output (`HDR10 PQ (…)` or `SDR sRGB (…)`) so there is no guessing which path a frame came from.

#### 2. Offscreen Scene + UI, One Composite Pass
* The scene renders into an `R16G16B16A16_SFLOAT` target with a `D32_SFLOAT` depth buffer; the PBR and skybox shaders now write **linear** radiance only.
* `egui` renders into its own `R8G8B8A8_SRGB` target through `egui-ash-renderer`'s render-pass mode, so the UI keeps its premultiplied blending and never has to be tone mapped.
* A fullscreen-triangle composite samples both, applies `exposure` and ACES (Narkowicz), then encodes: linear for the sRGB swapchain, or PQ for HDR10 with UI white pinned to 203 cd/m² and ACES white mapped to 1000 cd/m².
* New `machina::RenderTarget` owns a colour image, optional depth, the render pass and the framebuffer; the render pass survives a resize so pipelines stay valid and only the attachments are recreated.

#### 3. The Cube Was Never Gold
* The centre cube was `metallic = 1.0` with `CubeTexture.png` as albedo. That texture is dark purple (mean ≈ 0.17/0.15/0.23), so the metal's `F0` was near-black and every face only showed whatever the sky was reflecting — which reads exactly like the material changing as the cube spins.
* It now uses a real gold `F0` of `(1.0, 0.766, 0.336)`, `metallic = 1.0`, `roughness = 0.35`. Measured frame-to-frame variance over the cube region dropped from ≈40 to ≈15, and the region is now 14k+ warm gold pixels instead of blue-grey ones.
* The roughness/metallic path itself was already correct: the glTF scalar factors ride in the push constants and the missing metallic-roughness texture falls back to a white texel, which is mathematically the same as using the factors directly.

#### 4. Sky Seam
* The skybox samples the equirect HDRI at **explicit LOD 0** (`textureLod` / `SampleLevel`). Implicit derivatives blow up across the horizontal wrap and were pulling in blurry mips along the seam.

<small>HDR10 is real at the Vulkan level. Whether the display shows it is another question: this laptop's eDP-1 EDID advertises no HDR metadata and Hyprland keeps the output at `XRGB8888`, so the compositor down-converts the PQ signal to SDR and the highlights clip. The engine therefore defaults to SDR; set `CONCORDIA_HDR=1` on a machine with an actual HDR display.</small>

---

## 📅 Dev‑Log Entry: 11.11.26 (Night) - Actual HDRIs, Actual IBL

The fridge glass has a material now. What it did not have was anything to reflect. The IBL was a cross cubemap pretending to be three different maps and a 1×1 red texture pretending to be a BRDF LUT, so every "reflection" was really just the skybox wearing a fake moustache. That is over.

### What Achieved

#### 1. Native HDR In `memoria`
* New `memoria::Environment` loads a Radiance `.hdr` straight into an **equirectangular RGBA16F texture with a full GPU mip chain** — no cubemap bake, no `cmft`, no intermediate faces.
* **Skybox:** samples mip 0 of the native HDRI, so the background keeps the full 4096×2048 source detail.
* **Specular IBL:** reflection directions map to equirect UVs and select a mip from roughness (`roughness × 8`), with the same distribution for the clearcoat lobe.
* **Diffuse IBL:** nine spherical-harmonic coefficients are projected from the HDRI on the CPU, convolved with the clamped cosine kernel, and divided by π. The shader evaluates `albedo × SH9(N)` directly; no irradiance cubemap is allocated.
* Only the small 128² split-sum **BRDF LUT** is still precomputed (512 samples, Karis geometry/visibility term).
* The two CPU passes (SH projection and LUT) are parallelised across cores with scoped threads. The full load costs ~3.9 s in a debug build and nothing at frame time.
* `CONCORDIA_HDRI` overrides the HDRI path. The default is `kloofendal_48d_partly_cloudy_puresky_4k.hdr`; `moonless_golf_4k.hdr` and `sunset_jhbcentral_4k.hdr` are drop-in alternatives.

#### 2. PBR Shader Cleanup
* The global set now holds one native equirect HDRI, the SH9 irradiance coefficients in the UBO, and a real 128² BRDF LUT.
* `SamplerCube` bindings were removed from the PBR and skybox fragment shaders in both Slang and GLSL; equirect UVs are computed in-shader from world directions.
* The clearcoat lobe still uses the KHR `coatWeight = clearcoat × F_coat` composition, now lit by the native HDRI as well.
* Transmission keeps its full-strength surface reflection; the background only shows through `1 − transmission`.

#### 3. Exposure And Tone Mapping
* Added ACES filmic tone mapping (Narkowicz approximation) to both the PBR and skybox fragment shaders.
* Removed the manual gamma from the skybox pass. The swapchain is already an sRGB format, so the shaders now stay linear and let the hardware encode.
* The stats panel grew an **Exposure** slider (0.05–4.0, logarithmic). No recompile required to stop the sun from eating the fridge.

<small>The sky is a native 4096×2048 half-float texture now, and it has opinions about the fridge.</small>

---

## 📅 Dev‑Log Entry: 11.11.26 - The Great Rust Rewrite

The C++ is gone. Not commented out, not hiding in a `src/` folder "just in case" — gone. The engine now lives in ten Rust crates, builds with a single Cargo command, and the compiler refuses to accept `unsafe` anywhere outside the one module that actually talks to the driver.

### What Achieved

#### 1. Cargo-Only
* **CMake deleted:** `CMakeLists.txt` and `CMakePresets.json` are gone. `cargo build --workspace` is the entire build system now.
* **Submodules deleted:** `third_party/` (SDL3, vk-bootstrap, VMA, ImGui, glm, cgltf, fast_obj, stb) is out. Dependencies live in `Cargo.toml` and are pinned by `Cargo.lock`.
* **OBJ loading dropped:** the demo cube is generated by `forma::MeshData::cube()`. `cube.obj` is no longer an asset, a dependency, or a mystery.
* **Shaders still compiled offline:** the existing SPIR-V is embedded into `lumen` with `include_bytes!`, so the binary carries its shaders and needs no shader compiler at runtime.

#### 2. The Latin Architecture, Now With Crates
* **`basis`** — math re-exports and asset path resolution.
* **`petra`** — `winit` window creation and keyboard/mouse input.
* **`machina`** — thin Vulkan wrapper: instance, device, swapchain, allocator, buffers, images, pipelines.
* **`forma`** — vertex layout and CPU mesh data, including the procedural cube.
* **`lumen`** — named pipeline registry built from the embedded SPIR-V.
* **`vista`** — first-person camera with the Vulkan-flipped projection.
* **`scaena`** — authoring node tree on top of a `hecs` ECS runtime: local transforms, hierarchy, lights and render extraction.
* **`tabula`** — `.cscn` v4 parser: nested nodes, component blocks and resource IR.
* **`memoria`** — asset manager: textures, cubemaps, glTF import and PBR materials.
* **`physica`** — safe Rapier wrapper: rigid bodies, colliders and a fixed timestep.
* **`vigil`** — `egui` stats window and scene inspector.
* **`nucleus`** — engine loop, demo scene and entry point.

#### 3. `unsafe` Is a Four-Letter Word
* Every crate starts with `#![forbid(unsafe_code)]` except `machina`, the deliberate island where `ash` calls and raw GPU handles are allowed to exist.
* Third-party unsafe code stays behind `ash`, `ash-window`, `egui-ash-renderer` and `gpu-allocator`; the engine code itself never sees a raw pointer.

#### 4. winit + egui Replace SDL3 + ImGui
* `winit` 0.30 handles the window and input; `egui` 0.36 plus `egui-winit`/`egui-ash-renderer` draws the overlay inside the same render pass.
* The two panels survived the move intact: **Concordia Engine Stats** (FPS, frame time, draw calls, vertex count, camera state, GPU name, movement sliders) and **Scene Inspector** (light controls, hierarchy, transform and material editing).
* The texture-delta dance is handled explicitly: uploads are consumed every frame and frees are deferred until the frame fence, because `epaint` will absolutely panic if you drop unapplied deltas. Ask me how I know.

#### 5. The Discrete GPU Was Hiding
* **Root cause:** the device picker returned the first GPU Vulkan enumerated that supported graphics and presentation. That happened to be the AMD Radeon 660M iGPU, while the RTX 3050 sat in second place, silently judging.
* **Fix:** every usable device is now scored — discrete beats integrated, virtual, and CPU, and device-local VRAM breaks ties between GPUs of the same class.
* The engine now boots on the RTX 3050 with the same scene, same colors and considerably less fan noise from the wrong chip.

#### 6. It Actually Runs
* `cargo fmt --all`, `cargo check --workspace --all-targets` (zero warnings) and `cargo build --workspace` all pass.
* The demo scene renders on the discrete GPU: Damaged Helmet at the origin, skybox behind it, gold parent cube and its two children above (hold `S` to back up far enough to see them), and both egui panels on screen.
* The old C++ tree, CMake files, submodules and `cube.obj` are deleted, not archived. Git remembers them.

---

### 🫃 Next on My Course

#### 1. Startup Latency
* The window only appears after the first present, and debug builds spend several seconds decoding the helmet's 2048² textures and generating cubemap mips. Worth moving the expensive asset work off the first-frame critical path.

#### 2. Real Validation
* Install the Khronos validation layers and run a frame with `VK_LAYER_KHRONOS_validation`. "It renders" and "it is correct" are different sentences.

#### 3. Golden-Image Tests
* Capture a deterministic camera frame and diff it in CI. It would have caught the iGPU selection bug by name, and it will catch the next material regression before I do.

#### 4. Release Numbers
* Measure startup and frame time in `--release` instead of trusting the debug build to represent anything.

---

## 📅 Dev‑Log Entry: 25.03.26 - The Great CMake & vk-bootstrap Migration

Today, the entire foundation underwent a massive seismic shift. Meson was ripped out, and raw Vulkan initialization was purged in favor of a modern, streamlined, and highly robust architecture. The triangle no longer just sits there squashed—it spins dynamically, aspect-corrected, and time-driven.

<small>🫃 Building the engine, one struct at a time...</small>

### What Achieved

#### 1. Pure CMake + Ninja Build System
* **No more shell scripts or Meson:** Transitioned completely to a `CMakeLists.txt` driven by `CMakePresets.json`.
* **One-command builds:** `cmake --build --preset run` gracefully handles configuring, building, shader compilation, and execution.
* **Hermetic submodules:** `SDL3` and `vk-bootstrap` are now statically linked right from `third_party/`, ensuring guaranteed cross-platform reproducibility without system package hunting.

#### 2. vk-bootstrap Refactoring
* Ripped out hundreds of lines of fragile Vulkan boilerplate.
* Replaced with `vkb::InstanceBuilder`, `vkb::PhysicalDeviceSelector`, `vkb::DeviceBuilder`, and `vkb::SwapchainBuilder`.
* The engine now handles API version bounds, validation layers, debug messengers, and optimal surface formats implicitly and safely.

#### 3. Zero-Stdlib (Almost) & High-Precision Timing
* Nuked `<fstream>`, `<chrono>`, and `<iostream>`.
* Replaced file loading with `SDL_LoadFile`, logging with `SDL_Log`, and timing with `SDL_GetPerformanceCounter`.
* Animation now uses double-precision time to prevent float drift over long sessions.

#### 4. Rock-Solid Swapchains & Wayland Fixes
* **Aspect-ratio correction:** Passed dynamically via Vulkan Push Constants so the triangle is no longer squashed.
* **HiDPI/Wayland correctness:** Replaced logical window dimensions with `SDL_GetWindowSizeInPixels()` during swapchain creation to prevent resolution mismatches on scaling compositors.
* **Safe Resizing:** Moved swapchain recreation out of the synchronous event loop and into the top of the `drawFrame` boundary using a deferred `needsResize` flag.

#### 5. The Latin Architecture (Phase 1 Complete)
* Extracted the monolithic `main.cpp` into a clean, modular namespace architecture.
* **`Petra::Window`**: Manages the SDL3 window, OS events, and Vulkan surface.
* **`Render::Context`**: Owns Vulkan initialization, queues, and swapchain recreation via `vk-bootstrap`.
* **`Vigil::Overlay`**: Encapsulates `imgui` integration across SDL3 and Vulkan backends.
* **`Nucleus::Engine`**: The irreducible center. Owns the render loop, pipeline, and sync primitives.
* `main.cpp` is now a 10-line file that just instantiates `Nucleus::Engine` and runs.

<small>The triangle spins, therefore I am.</small>

---

### 🫃 Next on My Course

#### 1. Vertex & Index Buffers (Memory & Form)
* Introduce `VulkanMemoryAllocator` (VMA) as a submodule.
* Start loading arbitrary geometry (vertices with positions and colors) using VMA-backed `VkBuffer`s.
* Abstract a `Mesh` structure to handle vertex inputs.

#### 3. 3D Math & Uniform Buffers
* Integrate `glm` for vector and matrix math.
* Implement a `Camera` class (View/Projection matrices).
* Pass the MVP (Model-View-Projection) data to the shaders via Uniform Buffers instead of just relying on Push Constants.

#### 4. Depth Buffering & 3D Rendering
* Introduce a depth attachment to the RenderPass.
* Migrate from a 2D rotating triangle to proper 3D cubes with perspective projection.

---

## 📅 Dev‑Log Entry: 25.03.26 (Night) - Dimensions & Textures

With the foundation solid, the engine expanded into the third dimension and underwent a serious dependency detox. The squashed triangle is officially dead; long live the spinning, depth-tested cube.

<small>📦 Allocating the future, one texel at a time...</small>

### What Achieved

#### 1. VMA & Resource Management (`Memoria`)
* **Submodule Integration:** Fully integrated `VulkanMemoryAllocator` (VMA).
* **Unified Allocation:** All buffers (Vertex, Index) and Images are now managed via `Memoria::Allocator`, providing stable GPU memory management with minimal overhead.

#### 2. 3D Engine Core (`Vista`, `Forma`)
* **Perspective Camera:** Implemented `Vista::Camera` to handle View and Projection matrices.
* **Depth Testing:** Added a depth buffer and configured the pipeline to handle occlusion, finally making 3D geometry look correct.
* **Mesh Abstraction:** `Forma::Mesh` now supports UV coordinates and includes a primitive generator for spinning cubes.

#### 3. stb_image Detox & Pathing
* **Purged SDL_image:** Ripped out the complex `SDL_image` dependency and replaced it with the lightweight, header-only `stb_image.h`.
* **Centralized Assets:** Reorganized the build system to output compiled SPIR-V shaders directly to `assets/shaders/compiled/`.
* **Robust Pathing:** Introduced the `CONCORDIA_ASSETS_DIR` compile-time macro, allowing the engine to reliably find textures and shaders regardless of the working directory.

#### 4. Modern Pipeline Integration (`Lumen`)
* Extended `Lumen::Pipeline` to support `VkDescriptorSetLayout`, enabling the wiring of combined image samplers.
* Synchronized descriptor set updates with the texture loading lifecycle.

<small>The cube spins in depth, though its colors remain a mystery for now.</small>

---

#### Texture Pipeline — Fixed (Three Root Causes)
* **Missing UVs in OBJ:** `cube.obj` had no `vt` entries at all. `fast_obj` silently returned `(0.0, 0.0)` for every vertex, making every face sample the same single grey texel. Added proper `vt` entries with per-face UV assignments.
* **Wrong image format:** Texture was declared as `VK_FORMAT_R8G8B8A8_UNORM` during debugging. PNG stores sRGB data — sampling linearly skips gamma correction, making everything look flat and desaturated. Restored `VK_FORMAT_R8G8B8A8_SRGB`.
* **Dark vertex tint:** Some cube vertices had colors as low as `{0.1, 0.1, 0.1}`. The shader computes `texture * vertexColor`, so dark vertices washed out entire faces. Set all to white `{1.0, 1.0, 1.0}`.

<small>The cube finally has a face. And it looks great.</small>

---

> 💡 **Future Me:** Try Slang for shaders — compiles to SPIR-V/HLSL/GLSL/Metal, designed for large shader codebases with modules and generics. Unreal 5.5 adopted it. Overkill now, relevant when shader count grows.

---

## 📅 Dev‑Log Entry: 25.03.26 (Late Night) - Skybox, PBR & The Material Mystery

The engine gains a sky. The engine gains physically-based materials. The engine gains a deep appreciation for how many ways a GLB file can silently give you wrong data.

<small>🌅 The sky is real. The materials are... getting there.</small>

### What Achieved

#### 1. Skybox Pipeline
* Implemented a dedicated skybox render pass in `Nucleus::Engine::drawFrame` — rendered before scene geometry with depth writes disabled.
* Added `skybox_vert.glsl` / `skybox_frag.glsl` to `Lumen::ShaderRegistry` as a named pipeline.
* HDR equirectangular loading via `stbi_loadf` extended into `Memoria::AssetManager`.
* Equirectangular → Cubemap conversion handled offline via `cmft`; baked cubemap shipped as an engine asset.

#### 2. Ambient IBL — Working
* Diffuse irradiance map precomputed offline and sampled as the ambient lighting term.
* The scene now responds to environment color — no more flat uniform ambient.
* Skybox and irradiance map share the same HDR source, processed into separate cubemap assets.

#### 3. PBR Foundation (`Lumen`, Shaders)
* Replaced Blinn-Phong with Cook-Torrance BRDF in `frag.glsl`.
  * **D:** Trowbridge-Reitz GGX normal distribution.
  * **G:** Smith's method with Schlick-GGX geometry term.
  * **F:** Schlick's Fresnel approximation.
* Push constants extended to 128 bytes — MVP matrices and material properties (`baseColor`, `roughness`, `metallic`) in a single call.
* `blinn_phong` pipeline retained in `Lumen::ShaderRegistry` for comparison and fallback.

#### 4. GLB Material Loading — In Progress 🟡
* `cgltf` integrated for GLTF 2.0 / GLB loading in `Forma::Mesh`.
* Base color texture extraction working correctly.
* **Known issue:** Roughness and metallic channels falling back to white — `cgltf_material` values appear correct on extraction but are not reaching the shader correctly. Root cause not yet isolated — likely a descriptor binding slot mismatch or push constant packing error.

<small>The sky is beautiful. The cube is confused about what it's made of.</small>

---

### 🫃 Next Session

#### 1. HDRI Upgrade
* Source higher quality HDRIs from [Poly Haven](https://polyhaven.com/hdris) (CC0).
* Good candidates: `autumn_field`, `kloofendal_48d_partly_cloudy`, `venice_sunset`.
* Rebake cubemap + irradiance map via `cmft` for each new HDRI.
* A gold cube (`metallic=1.0, roughness=0.0`) under a quality outdoor HDRI is the screenshot milestone.

#### 2. Full PBR Texture Stack (Phase 6.5 Foundation)
* `Forma::Material` is missing several slots that GLB provides — wire them up while `cgltf` is already integrated:
  * **Normal map** (`binding=1`) — required for correct BRDF on complex geometry, face normals alone look flat.
  * **Metallic/Roughness map** (`binding=2`) — G channel = roughness, B channel = metallic. Separate from albedo.
  * **Ambient Occlusion map** (`binding=3`) — multiply against diffuse term.
  * **Emissive map** (`binding=4`) — additive on top of lighting result.
* Update `Lumen::Pipeline` descriptor set layout to accommodate all five bindings.
* Update `assets/shaders/frag.glsl` to sample each slot with correct fallback values when unbound (white for albedo/AO, `vec2(0.5, 0.0)` for metallic/roughness, black for emissive).

#### 3. Texture Inspector in `Vigil`
* Dropdown per material slot: Albedo, Normal, Metallic/Roughness, AO, Emissive.
* `ImGui::Image()` thumbnail for each bound texture — will make the PBR channel bug immediately visible without log diving.
* Show raw scalar values (`roughness`, `metallic`, `baseColor`) alongside texture thumbnails.
* "No texture" placeholder when a slot is unbound — grey checkerboard.

#### 4. Vigil Debug Additions
* **GBuffer / channel visualizer** — toggle to isolate albedo, normals, metallic, roughness, depth individually. Essential for diagnosing any remaining PBR issues after the fix.
* **Normal visualizer** — render normals as RGB colors directly, immediately catches broken normal map imports from GLB.
* **IBL contribution toggle** — switch between ambient only, diffuse IBL only, specular IBL only, and combined. Isolates lighting bugs fast.
* **Light controls panel** — direction, color, and intensity sliders for the directional light. Currently requires a recompile to adjust.
* **Frame time graph** — scrolling `ImGui::PlotLines` of the last 128 frames. Establish a performance baseline before Phase 7 ECS changes the entity model.
* **Console/log panel** — redirect `SDL_Log` output into a scrollable Vigil window with color-coded severity. `BigBlueTerm` font for this panel specifically.

---

## 📅 Dev-Log Entry: 26.03.26 - PBR Actually Works (No Really This Time)

The material system is no longer gaslighting me. GLTF PBR is now functionally correct, and the engine finally renders assets that look like they belong.

<small>It was not Vulkan. It was never Vulkan.</small>

### What Achieved

#### 1. GLTF PBR - FIXED 
* **Root cause:** Tangent data mismatch + missing handedness (`w`) component.
* GLTF provides tangents as **vec4 (xyz + handedness)**, but the engine was:
  * Uploading only **vec3**
  * Losing the **bitangent sign**
* Shader expected `fragTangent.w` → got garbage → **broken TBN matrix → lighting artifacts / black shading**

![26.03.26](./26_03_26.png)

> 💡 **Future Me:** Check out JoltPhysics when you're ready.

> 💡 **Future Me:** Check out [cmrc](https://github.com/vector-of-bool/cmrc) for embedding assets in the engine executable (like Godot).