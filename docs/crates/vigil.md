# vigil

`crates/vigil/src/lib.rs` (1677 lines) — the egui debug overlay and scene inspector. It owns an `egui::Context`, the `egui-winit` bridge and an `egui-ash-renderer` `Renderer`, and draws both windows into a private offscreen `R8G8B8A8_SRGB` target that `nucleus` composites over the tone-mapped scene. Window layout follows the original SDL3 + ImGui overlay: performance stats top-left, inspector top-right.

## Purpose

- Own the egui context, the winit input bridge and the Vulkan UI renderer.
- Render the UI into its **own sRGB target** so it never passes through tone mapping or the HDR scene format.
- Show two windows: *Concordia Engine Stats* and *Scene Inspector*.
- Edit the live scene graph in place (transforms, meshes, lights, materials, animation playback) and serialise scenes/materials back to `assets/`.

## Public API

```rust
/// Per-frame values shown by the stats window.  Every control is a `&mut`
/// into engine state, so the overlay writes straight back into it.
pub struct DebugStats<'a> {
  pub fps: f32,
  pub frame_time: f32,             // milliseconds, rolling average
  pub draw_calls: u32,
  pub vertex_count: u32,
  /// Per-pass GPU milliseconds from the previous frame:
  /// `[shadow, scene, ui, composite]`.
  pub gpu_pass_ms: &'a [f32; 4],
  pub camera_pos: Vec3,
  pub camera_front: Vec3,
  pub gpu_name: &'a str,
  /// "HDR10 PQ (<format>)" or "SDR sRGB (<format>)".
  pub output: &'a str,
  pub camera_speed: &'a mut f32,
  pub camera_sensitivity: &'a mut f32,
  pub exposure: &'a mut f32,
  pub capture_mouse: &'a mut bool,
}

/// Owns the egui context, the winit bridge and the Vulkan renderer.
pub struct Overlay {
  // private: egui, state, renderer, target, primitives, pixels_per_point,
  //          pending_free, selected_entity, property_search, hierarchy_search,
  //          transform_defaults, material_defaults, save_status
}

impl Overlay {
  pub fn new(context: &Context, window: &Window) -> Result<Self>;
  pub fn on_window_event(
    &mut self,
    window: &Window,
    event: &petra::winit::event::WindowEvent,
  ) -> bool;
  pub fn run(
    &mut self,
    context: &Context,
    window: &Window,
    stats: DebugStats<'_>,
    scene: &mut Scene,
  ) -> Result<()>;
  pub fn resize(&mut self, width: u32, height: u32) -> Result<()>;
  /// The sRGB UI texture consumed by the UI composite pass.
  pub fn ui_view(&self) -> &ImageView;
  pub fn record_ui(&mut self, command_buffer: &CommandBuffer) -> Result<()>;
}
```

`Overlay::new` sizes the target from `Context::swapchain_extent` with format `R8G8B8A8_SRGB` and no depth attachment, then builds the renderer with `Renderer::with_default_allocator` in `RenderMode::DynamicRendering` (colour format `R8G8B8A8_SRGB`, no depth/stencil format) and `Options { in_flight_frames: 2, enable_depth_test: false, enable_depth_write: false, srgb_framebuffer: true }`. `new` returns errors wrapped with `anyhow::Context` messages (`failed to create the overlay target`, `failed to create the egui renderer`).

## Design

### Frame lifecycle (driven by `nucleus::Renderer::draw_frame`)

1. **`on_window_event(window, event) -> bool`** — forwards the winit event to `egui_winit::State::on_window_event` and returns `consumed`. `nucleus` forwards the event to `petra::Input` only when this is `false`, so a click on the overlay never enters viewing mode.
2. **`run(context, window, stats, scene)`**:
   - Frees the textures queued **last** frame (`pending_free` → `renderer.free_texture`) — safe now that the frame fence has been waited on. `epaint` panics if unapplied texture deltas are dropped, so the split is explicit: uploads happen immediately, frees are deferred.
   - `state.take_egui_input(window)` → `egui.run_ui` → `state.handle_platform_output` → `egui.tessellate`.
   - Texture `set` deltas are uploaded through `renderer.set_texture(context.graphics_queue(), context.command_pool_raw(), id, &delta)`, i.e. a synchronous queue drain; `free` deltas are queued instead.
3. **`resize(width, height)`** — resizes the offscreen target; `nucleus` calls it from the swapchain-recreate path and then rewrites the UI descriptor binding.
4. **`record_ui(command_buffer)`** — dynamic-rendering pass over the target: `begin_rendering` with a transparent clear `[0.0, 0.0, 0.0, 0.0]`, `set_viewport`/`set_scissor` to the target extent, `renderer.cmd_draw` when `primitives` is non-empty, `end_rendering`. The caller (`nucleus`) owns the image-layout transitions into and out of `COLOR_ATTACHMENT_OPTIMAL`. Keeping the last tessellation means a frame that skipped `run` (e.g. `CONCORDIA_NO_UI`) still draws the previous UI instead of blinking off.

### Stats window (`stats_window`, lines 246–305)

Fixed at `(10, 10)`, no title bar, not resizable/collapsible. Rows:

- `Performance` — FPS, frame time (ms), draw calls, vertex count, and one line of per-pass GPU ms: `shadow | scene | ui | comp`. `nucleus` fills these as a rolling frame-time average, the `Renderable` component count, the summed `Mesh::vertex_count`, and the previous frame's timestamp-query results; it quantizes FPS and frame time (to 10 FPS / 0.5 ms) so new glyphs do not churn the font atlas.
- `Camera` — position (`{:.1}`) and front (`{:.2}`).
- `Graphics` — GPU name, output path description, and a logarithmic **Exposure** slider over `0.05..=4.0`.
- `Controls` — **Move Speed** `0.1..=50.0`, **Sensitivity** `0.01..=1.0` (both write through to `vista::Camera`'s public fields).
- *Enter Viewing Mode (Press ESC to exit)* button when `capture_mouse` is false, otherwise an orange `VIEWING MODE ACTIVE (ESC TO EXIT)` label. The button only sets the flag; `nucleus` applies it with `Input::set_capture`, and `Escape` is intercepted by `nucleus` before the event reaches `petra`.

### Inspector window (`inspector_window`, lines 307–514)

Anchored `RIGHT_TOP` at `(-10, 10)`, default width 390, minimum 330, resizable. Top-down:

- **DETAILS** header with a `✕` button that clears the selection.
- **Property search** (`property_search`) — a case-insensitive substring filter checked by `section_visible` (whole section) and `visible` (single row) against a fixed list of section/row labels per block. A matching section name shows all of its rows.
- **World Outliner** (collapsing, open by default) — its own actor search (`hierarchy_search`) plus a 170 px scroll area. `draw_node` (lines 529–603) walks from every parentless entity, draws a `CollapsingState` header (each node defaults to open) with an `👁`/`—` toggle that flips `entity.visible`, and renders the selected row as `▶ <name>` in blue. Rows are hidden only when neither the node nor any descendant matches the query, so a hit on a child keeps its ancestors visible; `Scene::is_visible` (parent-aware) decides whether a row is drawn weak/italic as hidden.
- **Save scene** row — enabled only when `!scene.is_empty()`; see below.
- **Nothing selected** placeholder when the selection is empty or out of range.
- **Actor card** — `👁`/`—` toggle (`entity.visible`), an editable name field written back to `entity.name`, and the subtitle `Static Mesh Actor` when a mesh is attached, `Actor` otherwise.
- **Animation**, **Transform**, **Mesh**, **Point Light**, **Material** sections (see below).
- **Footer** — `World Position (x, y, z)` from `entity.global_transform.w_axis` (written back by `Scene::update`), and a `Deselect` button on the right.

### Detail sections (`draw_inspector`, lines 804–1016)

| Section | Contents |
| --- | --- |
| Transform | Grid of `Position`, `Rotation`, `Scale`, `Angular Velocity`. Rotations/angular velocity are shown in **degrees** and stored in radians (`display_scale = 1°`); drag speeds 0.1 / 1.0 / 0.05 / 5.0, three decimals. |
| Mesh | Read-only vertex and index count, or `No mesh attached`. Collapsed by default. |
| Point Light | Header is always *Point Light* — but only shown when the entity has a light. Colour picker (`color_edit_button_rgb`) and intensity `0.0..=500.0` (step 0.5, one decimal). |
| Material | Full material editor, see below. |

Most editable rows end with a `↺` reset button (`reset_cell`), enabled only when the value differs from its captured default: the first transform seen for that entity index (`transform_defaults`, keyed by `usize`) or the first material state seen for that `Rc` (`material_defaults`, keyed by the pointer address, holding a `MaterialDefaults` snapshot). The light block has no captured defaults, so its two reset buttons are always disabled.

The inspector is deliberately **not** a general scene editor: light `kind`, `range`, `inner_degrees`/`outer_degrees`, `shadow_far` and `cast_shadows` are not editable (they are preserved when saving), node parenting cannot be changed, and there is no physics panel — colliders live in `physica`, outside the scene graph, and are neither shown nor edited here.

### Material editor (`draw_material`, lines 1018–1361)

Borrows the shared `Rc<RefCell<Material>>` mutably for the duration of the block, so edits are immediate. Controls:

- **Shader** dropdown limited to `pbr`, `unlit`, `skybox` (free-form `shader_name` values are displayed but cannot be picked).
- **Save material** button (see below) and the material name (or `<unnamed>`).
- **Base Color** RGB picker; **Opacity** `0.0..=1.0` on `base_color[3]`. Dropping opacity below `0.999` switches `alpha_mode` from `Opaque` to `Blend`; raising it back to `1.0` switches `Blend` → `Opaque` only when `transmission <= 0.0`.
- **Roughness** `0.04..=1.0`, **Metallic** `0.0..=1.0`.
- **Alpha Mode** combo (`Opaque`/`Mask`/`Blend`); selecting `Blend` on a fully opaque, non-transmissive material also drops alpha to `0.5`.
- **Alpha Cutoff** `0.0..=1.0`, disabled unless the mode is `Mask`.
- **Double Sided** checkbox, **Transmission** `0.0..=1.0` (alpha-blended approximation), **Normal Scale** `0.0..=2.0`.
- **Clearcoat** and **Clearcoat Roughness** `0.0..=1.0`, **Emissive Color**, **Emissive Strength** `0.0..=10.0`.
- **Textures** table for the five slots (`Albedo`, `Normal`, `Metal/Rough`, `Ambient Occlusion`, `Emissive`): `W×H` in green when a texture is bound, `default` in grey otherwise.

### Animation section (`animation_section`, lines 638–802)

Hidden entirely when `scene.animations` is empty (or filtered out by the property search). The clip combo lists `scene.animations` names; selecting one calls `Scene::play_animation`, which also resets `animation.time` to `0.0` and sets `playing = true`.

Transport row: `⏮` restart (time 0, playing), `⏪`/`⏩` previous/next keyframe (seek and pause, clamped to the first/last), `⏸`/`▶` toggle (restarting from 0 when resuming at the end), then `time / duration s` and `Key n/total`. Below: an unlabelled time slider, `Speed` drag `0.0..=4.0`, a `Loop` checkbox, and `N channels · M on this actor`.

`keyframe_times` (lines 616–636) gathers the times of the channels targeting the selected node — or of *all* channels when the node itself is not animated — sorts them and de-duplicates within `1e-4`.

### Saving

Both buttons share `Overlay::save_status: Option<Result<String, String>>`; `save_status_label` prints the written path in green or the formatted error chain (`{error:#}`) in red. Missing directories are created with `create_dir_all`. Both paths are resolved with `basis::asset`, so a `CONCORDIA_ASSETS_DIR` override (read by `basis`) redirects them along with every other asset lookup.

**Save scene** (`save_scene_now`, lines 1369–1381) builds a `tabula::SceneDocument` from the runtime graph via `scene_document` (1410), writes pretty RON with `tabula::save_file`, and returns the path. The target is `assets/scenes/<sanitized name>.scn.ron`; the runtime scene carries no name, so the document name is the constant `Saved Scene` (line 1365) and the file is always `assets/scenes/saved_scene.scn.ron`. That is **not** the default scene path (`scenes/demo.ron`) — load it explicitly, e.g. `CONCORDIA_SCENE=scenes/saved_scene.scn.ron`. `tabula::parse_file` does not care about the extension, but the shipped scenes are `assets/scenes/*.ron`.

What round-trips and what does not:

- Saved: exposure (from the stats slider), node names, visibility, `cast_shadows`, parent/child nesting, material references, and the light block (`light_def`, lines 1478–1495: kind, colour, intensity, range, `cast_shadows`, `shadow_far`; `inner`/`outer` only for spots).
- Transforms: identity position/scale/rotation/angular velocity fields are omitted; rotations and angular velocities are converted back to degrees.
- Materials: one entry per unique `Rc` address (`MaterialCollector`, lines 1529–1547). Unnamed materials get `material_<index>`, name collisions get `_2`, `_3`, … (`unique_material_id`).
- **Not** saved: colliders (owned by `physica`), glTF model imports (already expanded into plain nodes), texture paths (not retained at runtime), and mesh identity — every saved mesh is written as `primitive: "cube"`. `camera` and `environment` are written as `CameraDef::default()` / `EnvironmentDef::default()`, so they always come back as placeholders.

**Save material** (`save_material_now`, lines 1385–1398) writes one material to `assets/materials/<sanitized id>.mat.ron` through `tabula::save_material_file`; the id is `material.name`, or `material` when unnamed. The standalone file drops the scene-internal id (the file name carries it) and, like the scene save, carries factors only — `*_map` fields are `None`.

`sanitize_file_name` (line 1568) lowercases, keeps `[a-z0-9-]`, collapses everything else into a single `_`, trims leading/trailing `_`, and falls back to `scene` if nothing is left.

### Fonts (`install_fonts`, lines 1641–1677)

Loads `assets/fonts/JetBrainsMonoNF/JetBrainsMonoNerdFont-Regular.ttf` and inserts it at the front of both the proportional and monospace families; a missing file is silently ignored. The font tweak sets `subpixel_binning = false` on every family: binned glyphs cache up to four bitmaps per glyph, and per-frame readouts would churn new bins until egui rebuilt the whole atlas and stalled the queue on a full re-upload. One bitmap per glyph keeps the atlas static.

## Usage

Environment variables read by this crate:

| Variable | Effect |
| --- | --- |
| `CONCORDIA_NO_UI` | Re-checked inside every `run`: both windows are skipped (the cleared UI pass is still recorded). `nucleus` also reads it at startup to skip creating the `Overlay` and the UI descriptor set entirely. |
| `CONCORDIA_NO_INSPECTOR` | Inside `run`: the stats window still draws, the inspector is skipped. |

Typical engine wiring (`nucleus::Renderer`): one `Overlay` stored in `Renderer::overlay`; the target's `ui_view()` is written to binding 0 of a dedicated `ui_set` that reuses the composite set layout; `record_ui` runs right after the shadow passes and before the scene pass; the composite stage then draws the regular tone-map triangle and, when `ui_set` exists, a second fullscreen triangle with the `ui_composite` pipeline into the swapchain with a load op, sampling the sRGB UI target.

## Interactions

- `machina` — `Context`, `RenderTarget` (sRGB, no depth), `CommandBuffer` for recording, `ImageView` for the descriptor write.
- `egui` / `egui-winit` / `egui-ash-renderer` — `Context`, input bridge and renderer described above.
- `petra` — the `winit` re-export supplies `Window` and `WindowEvent`; the same event stream also feeds `petra::Input`.
- `scaena` — the overlay reads and mutates `Scene`/`Entity` directly: transforms, `visible`, `name`, `material`, `light`, `animation`, `animations`, `global_transform`.
- `memoria` — `Material` / `AlphaMode` for the material editor.
- `tabula` — `SceneDocument`, `NodeDef`, `LightDef`, `MaterialDef` and the two save functions.
- `basis` — `Vec3`, `asset()` path resolution for the font and both save targets.

## Constraints

- `#![forbid(unsafe_code)]`; all Vulkan unsafe lives in `egui-ash-renderer` and `machina`.
- Single-threaded by design: `egui::Context` clones, `Rc<RefCell<Material>>` scene access, `Save` writes on the render thread.
- Texture uploads drain the graphics queue synchronously, and texture frees must be deferred by exactly one frame; the two cannot be merged into one path without reintroducing either a stall or a panic in `epaint`.
- The inspector edits the *runtime* graph, not the file: it cannot add/remove nodes, re-parent, choose a light kind, or recover texture paths. Scene saves are lossy in the ways listed above.
- `ron` is declared in `crates/vigil/Cargo.toml` but nothing in `lib.rs` references it; all RON serialisation goes through `tabula`.
