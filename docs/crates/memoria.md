# memoria

`crates/memoria/src/` (~1360 lines) — asset loading and GPU resource ownership. It ports the C++ `Memoria::Texture` / `AssetManager` into one small crate; the allocator itself lives in `machina`. This crate turns decoded image and mesh data into Vulkan resources.

## Module layout

| File | Lines | Contents |
| --- | --- | --- |
| `lib.rs` | 881 | `MeshAsset`, `TextureAsset`, `Material`, glTF import, texture upload, `AssetManager`. |
| `environment.rs` | 485 | `Environment`: native HDRI + IBL precompute. |

## Key public types

### `MeshAsset` / `TextureAsset`

```rust
pub struct MeshAsset {
  pub vertex_buffer: Buffer,
  pub index_buffer: Option<Buffer>,
  pub vertex_count: u32,
  pub index_count: u32,
}

pub struct TextureAsset {
  pub image: Image,
  pub view: ImageView,
}
```

`MeshAsset::upload` uses `gpu.create_buffer_init` (staging upload) for vertices/indices; `TextureAsset` wraps a sampled image with a matching view.

### `Material` (`lib.rs:83-147`)

```rust
pub struct Material {
  pub name: String,
  pub shader_name: String,                     // "pbr" | "unlit" | "skybox"
  pub albedo: Option<Rc<TextureAsset>>,
  pub normal: Option<Rc<TextureAsset>>,
  pub metallic_roughness: Option<Rc<TextureAsset>>,
  pub ao: Option<Rc<TextureAsset>>,
  pub emissive: Option<Rc<TextureAsset>>,
  pub base_color: [f32; 4],
  pub roughness: f32,
  pub metallic: f32,
  pub emissive_factor: [f32; 3],               // glTF emissiveFactor
  pub emissive_strength: f32,                  // KHR_materials_emissive_strength
  pub normal_scale: f32,                       // glTF normalTexture.scale
  pub clearcoat: f32,                          // KHR_materials_clearcoat
  pub clearcoat_roughness: f32,
  pub alpha_mode: AlphaMode,                   // Opaque | Mask | Blend
  pub alpha_cutoff: f32,
  pub double_sided: bool,
  pub transmission: f32,                       // KHR_materials_transmission
  pub descriptor_set: Option<DescriptorSet>,   // set 1: 5 combined image samplers
}

impl Material {
  pub fn new(shader_name: impl Into<String>) -> Self;
  pub fn is_transparent(&self) -> bool;        // alpha_mode == Blend
}
```

Materials are shared between entities through `Rc<RefCell<Material>>`, matching the original `std::shared_ptr` behaviour. **They are deliberately not `Send + Sync`**, which is why `Renderable` in `scaena` is still a marker component (see the resource-table roadmap in the README). Missing textures are filled by defaults when `nucleus` binds set 1: white for albedo/metallic-roughness/AO/emissive, flat normal `128,128,255` for normals.

### `AssetManager` (`lib.rs:203+`)

```rust
pub struct AssetManager { /* gpu, sampler, four default textures, mesh/texture caches */ }

impl AssetManager {
  pub fn new(gpu: Arc<Gpu>) -> Result<Self>;
  pub fn load_mesh(&mut self, key, data: &MeshData) -> Result<Rc<MeshAsset>>;
  pub fn load_texture(&mut self, path, srgb: bool) -> Result<Rc<TextureAsset>>;
  pub fn load_texture_from_memory(&mut self, name, rgba, width, height, srgb) -> Result<Rc<TextureAsset>>;
  pub fn load_cubemap_from_cross(&mut self, path) -> Result<Rc<TextureAsset>>; // legacy path
  pub fn load_gltf(&mut self, path) -> Result<GltfScene>;
  // accessors: gpu(), sampler(), default_white/black/normal/brdf()
}
```

- Every asset is cached by a string key (`"path:srgb"`, `"gltf:{path}:image-{i}:{srgb}"`, mesh keys) and returned as `Rc`.
- `upload_texture` (lib.rs:804+) creates an `R8G8B8A8_SRGB`/`_UNORM` image, stages via a `CpuToGpu` buffer, transitions → copies → generates a full mip chain with `Gpu::generate_mipmaps` (or transitions directly for single-mip).
- glTF import (`load_gltf`): `gltf::import` with `KHR_materials_transmission` and `KHR_materials_emissive_strength` enabled; `KHR_materials_clearcoat` is read from the raw extension value because the `gltf` crate does not model it. Transmission > 0 forces `AlphaMode::Blend` (glass is approximated with premultiplied alpha blending while the shader keeps the reflection at full strength). Nodes are flattened parent-before-child into `GltfNode { name, parent, position, rotation(Euler YXZ), scale, mesh, material }` with a `node_map` from glTF node index; multi-primitive meshes get child nodes. Animations are extracted into `GltfAnimation` clips (cubic-spline keys collapsed to the middle value by `fit_keyframes`).

### `Environment` — the IBL CPU pipeline (`environment.rs`)

```rust
pub struct Environment {
  pub hdr: Rc<TextureAsset>,        // native equirect RGBA16F, full mip chain
  pub brdf_lut: Rc<TextureAsset>,   // 128² split-sum LUT (x = scale, y = bias)
  pub irradiance_sh: [[f32; 4]; 9], // SH9, cosine-convolved, divided by π
}

impl Environment {
  pub fn load(gpu: &Gpu, path: impl AsRef<Path>) -> Result<Self>;
  pub fn sampler(&self) -> &Sampler;      // REPEAT for the equirect HDRI
  pub fn lut_sampler(&self) -> &Sampler;  // CLAMP_TO_EDGE for the LUT
  pub fn max_lod() -> f32;                // 8.0: roughness × 8 mip selection
}
```

`Environment::load` is a pure-CPU pipeline executed once at startup (no cubemap bake, no external tools):

1. **HDR decode** — `image::open(...).to_rgb32f()` of a Radiance `.hdr`.
2. **f16 conversion** — `rgba16_bytes` packs each pixel into `R16G16B16A16_SFLOAT` on the host; `upload_hdr` stages it with `copy_buffer_to_image_ext(bytes_per_pixel = 8)` and lets the GPU build the mip chain (`generate_mipmaps`).
3. **SH9 projection** — `compute_irradiance_sh` (environment.rs:119-202) sums the radiance over the sphere with solid-angle weights using scoped threads (parallelised by row chunks, `parallel_collect`), then applies the clamped-cosine convolution factors for bands 0–2 (`[π, 2π/3 ×4, π/4 ×4]`) and divides by π, so the shader can evaluate `albedo * sh(N)` directly.
4. **BRDF LUT** — `integrate_brdf` (Karis split-sum: Hammersley sequence, GGX importance sampling, Schlick-GGX visibility) fills a 128² RGBA16F LUT with 512 samples, also multithreaded.

A unit test (`uniform_environment_collapses_to_dc`) verifies that a uniform radiance-1 environment yields `sh[0][0] ≈ 1 / 0.282095`.

## Texture upload helpers

- `mip_levels_for(width, height)` = `max(w,h).ilog2() + 1`.
- `image_to_rgba8` handles R8G8B8A8/R8G8B8/R8G8/R8 glTF formats and falls back to opaque white for rare 16-bit formats rather than failing the import.

## Interactions

- `machina` — all GPU resources and upload commands.
- `forma` — `MeshData`/`Vertex` input to `MeshAsset::upload`.
- `scaena` — nodes hold `Rc<MeshAsset>` and `Rc<RefCell<Material>>`.
- `nucleus` — creates the `AssetManager`, loads glTF models, binds material descriptor sets (set 1), and loads the `Environment` for the global descriptor set.

## Constraints

- `#![forbid(unsafe_code)]`.
- `Rc`-based sharing keeps assets single-threaded; uploads run synchronously through `machina`'s `with_upload_commands` (submit + queue wait idle), so loading is simple but blocking.
