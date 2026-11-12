# lumen

`crates/lumen/src/lib.rs` (149 lines) — graphics pipelines and the shader registry. All SPIR-V is embedded at compile time from `assets/shaders/compiled/`, so the binary never needs a shader compiler or the asset tree at runtime.

## Purpose

- Turn embedded SPIR-V + descriptor layouts into `machina::Pipeline` objects.
- Expose a small name → pipeline registry with automatic blending/culling variants.

## Embedded shaders

```rust
const VERT: &[u8]           = include_bytes!("../../../assets/shaders/compiled/slang/vert.spv");
const FRAG: &[u8]           = include_bytes!(".../frag.spv");
const UNLIT_FRAG: &[u8]     = include_bytes!(".../unlit_frag.spv");
const SKYBOX_VERT: &[u8]    = include_bytes!(".../skybox_vert.spv");
const SKYBOX_FRAG: &[u8]    = include_bytes!(".../skybox_frag.spv");
const COMPOSITE_VERT: &[u8] = include_bytes!(".../composite_vert.spv");
const COMPOSITE_FRAG: &[u8] = include_bytes!(".../composite_frag.spv");
```

The `.spv` files are committed; `cargo run -p xtask -- shaders` regenerates them (see [xtask](./xtask.md)).

## Key type

```rust
pub struct ShaderRegistry {
  pipelines: HashMap<String, Pipeline>,
  composite: Pipeline,
}

impl ShaderRegistry {
  pub fn new(
    context: &Context,
    global_layout: &DescriptorSetLayout,
    material_layout: &DescriptorSetLayout,
    composite_layout: &DescriptorSetLayout,
    swapchain_format: vk::Format,
  ) -> Result<Self>;

  pub fn composite(&self) -> &Pipeline;
  pub fn shadow(&self) -> &Pipeline;
  pub fn get(&self, name: &str) -> Option<&Pipeline>;
  pub fn get_variant(&self, name: &str, blend: bool, double_sided: bool) -> Option<&Pipeline>;
}

pub fn variant_key(name: &str, blend: bool, double_sided: bool) -> String;
```

## Pipeline variants

For each material shader (`pbr`, `unlit`), four variants are built against the offscreen HDR scene render pass:

| Name | Blend | Double-sided |
| --- | --- | --- |
| `pbr` / `unlit` | no | no |
| `pbr_blend` / `unlit_blend` | yes | no |
| `pbr_double` / `unlit_double` | no | yes |
| `pbr_blend_double` / `unlit_blend_double` | yes | yes |

Common scene-pipeline configuration (`build` closure, `crates/lumen/src/lib.rs:44-68`):

- push constant size **128 bytes** (shared by vertex + fragment stages),
- depth test on, depth compare `LESS`, **depth write disabled only for blend variants** (transparent objects still test against the opaque depth buffer, so overlapping panes blend correctly),
- back-face culling, or none for double-sided variants,
- descriptor sets: set 0 = `global_layout`, set 1 = `material_layout`.

The **skybox** pipeline is a special entry: depth test on with `ALWAYS` compare, depth write off, no culling — drawn first so opaque geometry overwrites it.

The **composite** pipeline is built against the *swapchain* render pass via `Context::create_pipeline`, not the scene pass: a fullscreen triangle with an empty `VertexLayout` (zero stride, no attributes — positions come from `gl_VertexIndex`), no push constants, set 0 = `global_layout` and set 1 = `composite_layout`.

`get_variant` falls back to the plain name when a variant is unregistered (e.g. `skybox`), so materials with unusual flags still render.

## Interactions

- `machina` — `Pipeline`, `PipelineConfig`, `VertexLayout`, descriptor layouts, `Context::create_pipeline`.
- `forma` — `Vertex::layout()` supplies the shared vertex input state.
- `nucleus` — creates the registry after the scene target exists, calls `get_variant` per entity in `record_scene` and `composite()` in the composite pass.

## Constraints

- `#![forbid(unsafe_code)]`; pipeline creation itself is fully delegated to `machina`.
- Pipelines are bound to a specific render pass, so the registry is rebuilt if the render pass structure ever changes; swapchain resizes do not require it (render passes survive resizes in `machina`).
