# lumen

`crates/lumen/src/lib.rs` (299 lines) — the graphics pipeline and SPIR-V registry. Ten shader binaries are embedded at compile time from `assets/spv/` with `include_bytes!`, so the running binary needs neither a shader compiler nor the asset tree. Every pipeline is created for Vulkan 1.3 **dynamic rendering**: it declares attachment formats (`color_formats` / `depth_format`) instead of binding to a render pass, which is why the registry holds plain `Pipeline` objects rather than pass-bound ones.

## Purpose

- Turn embedded SPIR-V plus descriptor-set layouts and fixed-function state into `machina::Pipeline` objects.
- Own the small name → pipeline map that `nucleus` queries per entity (`pbr`, `unlit`, their blend/double-sided variants, and `skybox`).
- Keep the depth-only shadow pipeline, the HDR tonemap composite and the UI composite in the same object so there is one place to rebuild after a format change.

## Embedded SPIR-V

| Constant | Binary | Slang source (entry) |
| --- | --- | --- |
| `VERT` | `forward.vertex.spv` | `passes/forward.slang` (`main`) |
| `FRAG` | `forward.fragment.spv` | `passes/forward.slang` (`FSMain`) |
| `UNLIT_FRAG` | `unlit.fragment.spv` | `passes/unlit.slang` (`main`) |
| `SKYBOX_VERT` | `sky.vertex.spv` | `passes/sky.slang` (`main`) |
| `SKYBOX_FRAG` | `sky.fragment.spv` | `passes/sky.slang` (`FSMain`) |
| `COMPOSITE_VERT` | `fullscreen.vertex.spv` | `fullscreen.slang` (`main`) |
| `COMPOSITE_FRAG` | `tonemap.fragment.spv` | `passes/tonemap.slang` (`FSMain`) |
| `UI_COMPOSITE_FRAG` | `ui_composite.fragment.spv` | `passes/ui_composite.slang` (`FSMain`) |
| `SHADOW_VERT` | `shadow.vertex.spv` | `passes/shadow.slang` (`main`) |
| `SHADOW_FRAG` | `shadow.fragment.spv` | `passes/shadow.slang` (`FSMain`) |

The `.spv` files are committed; `cargo run -p xtask -- shaders` regenerates them and `cargo run -p xtask -- shaders --check` verifies the committed blobs are current (see [xtask](./xtask.md)). The Slang sources live under `assets/shaders/{core,lighting,materials,environment,passes}` plus `assets/shaders/fullscreen.slang`; there is no GLSL mirror.

## Public API

```rust
pub const SHADOW_VERTEX_LAYOUT: fn() -> VertexLayout;

pub struct ShaderRegistry {
  pipelines: HashMap<String, Pipeline>,
  composite: Pipeline,
  ui_composite: Pipeline,
  shadow: Pipeline,
}

impl ShaderRegistry {
  pub fn new(
    context: &Context,
    global_layout: &DescriptorSetLayout,    // set 0: per-frame UBO, IBL textures,
                                            // light storage buffer, shadow atlases
    bindless_layout: &DescriptorSetLayout,  // set 1: the 1024-entry sampler heap
    composite_layout: &DescriptorSetLayout, // colour image for the fullscreen passes
                                            // (binding 0 of both)
    swapchain_format: vk::Format,
  ) -> Result<Self>;

  pub fn composite(&self) -> &Pipeline;
  pub fn ui_composite(&self) -> &Pipeline;
  pub fn shadow(&self) -> &Pipeline;
  pub fn get(&self, name: &str) -> Option<&Pipeline>;
  pub fn get_variant(&self, name: &str, blend: bool, double_sided: bool) -> Option<&Pipeline>;
}

pub fn variant_key(name: &str, blend: bool, double_sided: bool) -> String;
```

`SHADOW_VERTEX_LAYOUT` is a `const` holding a function pointer rather than a `VertexLayout` value, so each use builds a fresh layout: one position attribute (`R32G32B32_SFLOAT` at location 0, offset 0) over a binding with the **full 60-byte `forma::Vertex` stride**. That lets the shadow pass consume the same vertex buffers as the forward pass while only reading positions.

## Pipeline groups

`new` builds twelve `Pipeline` objects in three groups.

### Scene (forward) pipelines

| Registered name | Fragment shader | Blend | Double-sided |
| --- | --- | --- | --- |
| `pbr` / `unlit` | `forward` / `unlit` | no | no |
| `pbr_blend` / `unlit_blend` | same | yes | no |
| `pbr_double` / `unlit_double` | same | no | yes |
| `pbr_blend_double` / `unlit_blend_double` | same | yes | yes |

All eight share the settings from the `build` closure:

- vertex shader `VERT` with `forma::Vertex::layout()`, colour format `R16G16B16A16_SFLOAT` (the linear HDR scene target) and depth `D32_SFLOAT`,
- descriptor sets `[global_layout, bindless_layout]`,
- push constant size **160 bytes** for both stages (`MATERIAL_PUSH_SIZE`, matching `nucleus::uniforms::PushConstants` and `PushConstants` in `core/types.slang`),
- depth test on, compare `LESS`, depth write **disabled only for blend variants**, so transparent surfaces still test against opaque depth but never occlude each other,
- cull `BACK`, or `NONE` for `_double` variants,
- `blend` enables premultiplied-alpha blending (`ONE` / `ONE_MINUS_SRC_ALPHA`), so transparent shaders must premultiply their output.

The **skybox** entry is a ninth scene pipeline: same vertex layout and 160-byte push block, `depth_write: false`, `depth_compare: ALWAYS`, no culling, no blending. The sky entity is a scaled cube (`nucleus` translates it to the camera), and `sky.vertex.spv` reads location 0 as a view direction and forces `z = w` at the far plane, so it writes linear radiance that opaque geometry later overwrites.

### Shadow pipeline

`shadow()` is one depth-only pipeline reused by every shadow atlas:

- `color_formats: &[]` with `depth_format: Some(D32_SFLOAT)`, depth test and write on, compare `LESS`,
- **no descriptor sets** — the light-space view-projection rides in push constants (`size_of::<[[f32; 4]; 5]>()` = 80 bytes, i.e. `nucleus::shadows::ShadowPush { light_vp, flags }`),
- cull `NONE`, so single-sided casters are not dropped,
- `SHADOW_VERTEX_LAYOUT` with the `shadow` vertex/fragment pair.

Because all three atlases (directional CSM, point faces, spot) are created with the same `D32_SFLOAT` format and no colour attachment, the one pipeline is compatible with every layer.

### Composite and UI composite

Both are fullscreen passes on the swapchain: `color_formats: &[swapchain_format]`, `depth_format: None`, depth test/write off, cull none, no push constants, and a zero-stride `VertexLayout` with no attributes (the fullscreen triangle comes from `gl_VertexIndex`, and callers issue `draw(3)`).

| Pipeline | Fragment | Descriptor sets | Blend |
| --- | --- | --- | --- |
| `composite()` | `tonemap` | 0 = `global_layout`, 1 = `composite_layout` (scene colour) | off |
| `ui_composite()` | `ui_composite` | 0 = `composite_layout` (overlay colour) | premultiplied |

## Variant selection

`variant_key` is the naming rule shared by the registry and its callers:

```rust
(false, false) => name,
(true, false)  => format!("{name}_blend"),
(false, true)  => format!("{name}_double"),
(true, true)   => format!("{name}_blend_double"),
```

`get` performs an exact lookup by key. `get_variant` builds the key and, if that entry is missing, falls back to the plain name — which is how `skybox` renders regardless of its material flags. A material naming a shader that was never registered (anything other than `pbr`, `unlit` or `skybox` in the current scene format) resolves to `None`, and `nucleus::renderer::draw_entity` skips the draw rather than substituting another shader.

## Tests

Three unit tests, no Vulkan required: the four-way key encoding, the invariant that a key always starts with the base name and is deterministic, and an equality check between the keys generated for `pbr`/`unlit` plus `skybox` and the exact set of names `ShaderRegistry::new` registers — so the naming rule cannot drift away from the map.

## Interactions

- `machina` — `Pipeline`, `PipelineConfig`, `VertexLayout`, `DescriptorSetLayout`, `Context::gpu_arc()`; `Pipeline::new(Arc<Gpu>, &PipelineConfig)` does all the Vulkan work.
- `forma` — `Vertex::layout()` supplies the forward/sky vertex input state, and `Vertex`'s size supplies the shadow stride.
- `nucleus` — builds the registry in `renderer::initialize` after the scene and shadow atlases exist (the atlases are scene-authored), binds `shadow()` for each atlas layer, `get_variant` per entity with the material's transparency and `double_sided` flags, then `composite()` and optionally `ui_composite()` (`CONCORDIA_NO_UI` skips the UI pass).

## Constraints

- `#![forbid(unsafe_code)]`; shader modules, layouts and pipelines are all created and destroyed inside `machina`.
- A `Pipeline` holds an `Arc<Gpu>`, so it may outlive the `Context` value but never the device; dropping the registry destroys every pipeline and pipeline layout.
- Attachment formats are baked into the pipelines, so they must match what the passes actually render into: `R16G16B16A16_SFLOAT` + `D32_SFLOAT` for the scene, `D32_SFLOAT` with no colour for shadows, and the swapchain format for both fullscreen passes. Swapchain resizes keep the format and leave the registry valid; a format change requires rebuilding it with the new `swapchain_format`.
- Both push-constant sizes are ABI: 160 bytes must stay in step with `nucleus::uniforms::PushConstants`, and 80 bytes with `nucleus::shadows::ShadowPush`. `machina` rejects devices whose `maxPushConstantsSize` is below the engine's 160-byte requirement at device creation.
- The 1024-entry bindless heap behind set 1 is `nucleus`'s concern; `lumen` only declares the layout slot.
