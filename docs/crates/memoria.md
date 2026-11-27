# memoria

`crates/memoria/src/lib.rs` (876 lines) plus `crates/memoria/src/environment.rs` (661 lines) — 1,537 lines total. Asset loading and GPU resource ownership: `memoria` turns decoded image and mesh data into `machina` resources, imports glTF into a flat node/animation model, and builds the native HDR environment lighting data. The allocator itself lives in `machina`; this crate holds no `unsafe` (`#![forbid(unsafe_code)]`).

## Purpose

- Upload meshes and textures, with a single string-keyed cache and four default 1×1 textures.
- Describe materials (PBR factors plus bindless texture-slot indices) independently of the renderer.
- Flatten a glTF document into parent-before-child `GltfNode`s and `GltfAnimation` clips.
- Produce the equirectangular RGBA16F HDRI, its SH9 irradiance coefficients and the split-sum BRDF LUT used by IBL.

## Layout

| File | Lines | Contents |
| --- | --- | --- |
| `lib.rs` | 876 | `MeshAsset`, `TextureAsset`, `Material`, glTF import, texture upload, `AssetManager`. |
| `environment.rs` | 661 | `Environment`: HDR decode, RGBA16F upload, SH9 projection, BRDF LUT bake/cache. |

## GPU assets

```rust
pub struct MeshAsset {
  pub vertex_buffer: Buffer,
  pub index_buffer: Option<Buffer>,   // None when the mesh is non-indexed
  pub vertex_count: u32,
  pub index_count: u32,
}

pub struct TextureAsset {
  pub image: Image,
  pub view: ImageView,                // default view (cube view when built from a cross)
}
```

`MeshAsset::upload` (private, used by both `load_mesh` and glTF import) fails on a mesh with no vertices, uploads vertices with `VERTEX_BUFFER` usage and indices with `INDEX_BUFFER` through `Gpu::create_buffer_init` (staging upload). Index data is `u32`, matching `CommandBuffer::bind_index_buffer`.

`TextureAsset` always pairs a sampled `Image` with a `ImageView` created from it; the view is a `TYPE_CUBE` view when the image has `CUBE_COMPATIBLE`.

## `Material` (`lib.rs:83-151`)

```rust
pub enum AlphaMode { Opaque, Mask, Blend }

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
  pub emissive_factor: [f32; 3],
  pub emissive_strength: f32,                  // KHR_materials_emissive_strength
  pub normal_scale: f32,                       // glTF normalTexture.scale

  pub clearcoat: f32,                          // KHR_materials_clearcoat (read raw)
  pub clearcoat_roughness: f32,

  pub alpha_mode: AlphaMode,
  pub alpha_cutoff: f32,
  pub double_sided: bool,
  pub transmission: f32,                       // KHR_materials_transmission

  /// Bindless heap slots: albedo, normal, metallic-roughness, ao, emissive.
  /// u32::MAX means "not assigned yet"; the renderer claims slots at load time.
  pub texture_heap_indices: [u32; 5],
}

impl Material {
  pub fn new(shader_name: impl Into<String>) -> Self;  // defaults below
  pub fn is_transparent(&self) -> bool;                // alpha_mode == Blend
}
```

`Material::new` defaults: `base_color = [1,1,1,1]`, `roughness = 0.5`, `metallic = 0`, `emissive_factor = [0,0,0]`, `emissive_strength = 1`, `normal_scale = 1`, no clearcoat, `AlphaMode::Opaque`, `alpha_cutoff = 0.5`, `double_sided = false`, `transmission = 0`, `texture_heap_indices = [u32::MAX; 5]`.

There is **no per-material `DescriptorSet`** in this type any more. Materials carry indices into the renderer's single bindless combined-image-sampler heap (set 1, binding 0 of the material pipelines); `nucleus::scene::ensure_material_set` allocates five consecutive slots per material, writes them with `DescriptorSet::write_image_at`, and stores the indices back into `texture_heap_indices`. Missing textures are substituted there: white for albedo, metallic-roughness, AO and emissive; the flat normal `128,128,255` for normals.

Materials are shared as `Rc<RefCell<Material>>`, matching the original `std::shared_ptr` behaviour, and are deliberately not `Send + Sync`.

## glTF import (`load_gltf`, `lib.rs:377-713`)

```rust
pub struct GltfNode {
  pub name: String,
  pub parent: Option<usize>,        // index into GltfScene::nodes
  pub position: Vec3,
  pub rotation: Vec3,               // Euler (pitch, yaw, roll), rebuilt with YXZ
  pub scale: Vec3,
  pub mesh: Option<Rc<MeshAsset>>,
  pub material: Option<Rc<RefCell<Material>>>,
}

pub enum GltfAnimationPath { Translation, Rotation, Scale }
pub enum GltfAnimationValues {
  Translations(Vec<Vec3>), Rotations(Vec<Quat>), Scales(Vec<Vec3>),
}
pub struct GltfAnimationChannel {
  pub node: usize,                  // glTF node index, not the flattened index
  pub path: GltfAnimationPath,
  pub times: Vec<f32>,
  pub values: GltfAnimationValues,
  pub step: bool,                   // STEP interpolation; false = linear/slerp
}
pub struct GltfAnimation { pub name: String, pub duration: f32,
                           pub channels: Vec<GltfAnimationChannel> }
pub struct GltfScene { pub nodes: Vec<GltfNode>,
                       pub node_map: HashMap<usize, usize>,  // glTF node → nodes index
                       pub animations: Vec<GltfAnimation> }
```

Behaviour:

- `gltf::import` is called with the workspace's enabled extensions (`KHR_materials_transmission`, `KHR_materials_emissive_strength`). `KHR_materials_clearcoat` is not modelled by the `gltf` crate, so `clearcoatFactor` / `clearcoatRoughnessFactor` are read from `material.extension_value("KHR_materials_clearcoat")`.
- Node traversal starts at `default_scene()` (or the first scene) and pushes each node **before** its children, so callers can recreate the hierarchy with a simple `add_entity(name, parent)` loop. `node_map` records only document nodes; synthesised children are not mapped.
- A mesh with a single primitive attaches its `MeshAsset` and material to the node itself. A mesh with several primitives produces one child node per primitive named `{node}_{primitive}` with identity transform; those children are not in `node_map`.
- Rotation is converted with `Quat::to_euler(EulerRot::YXZ)` and stored as `Vec3::new(pitch, yaw, roll)` to match `scaena::Transform`.
- `primitive_data` reads positions (required), normals (fallback `+Z`), UV set 0 (fallback `(0, 0)`), tangents (fallback `[1, 0, 0, 1]`), writes `color = [1, 1, 1]`, and reads indices as `u32` (absent indices → empty, i.e. non-indexed).
- Material mapping: `base_color_factor`; metallic/roughness factors; `double_sided`; `emissiveFactor` and `emissive_strength`; `normalTexture.scale`; alpha mode with `alpha_cutoff`; base-colour and emissive textures uploaded as sRGB, metallic-roughness/normal/occlusion as UNORM. A `KHR_materials_transmission` factor > 0 sets `alpha_mode = Blend` (glass is approximated with premultiplied blending, keeping reflections). Primitives without a material get a shared default `pbr` material.
- Animations keep only translation/rotation/scale channels; morph-target channels are skipped. Cubic-spline samplers are collapsed to their middle value by `fit_keyframes` (in-tangent, value, out-tangent → value). Channels whose key count does not match are dropped. A clip's `duration` is the largest final keyframe time, and clips with no surviving channels are not emitted.

## `AssetManager` (`lib.rs:208-618`)

```rust
pub struct AssetManager {
  /* gpu, sampler, default_white/black/normal/brdf, meshes, textures */
}

impl AssetManager {
  pub fn new(gpu: Arc<Gpu>) -> Result<Self>;
  pub fn gpu(&self) -> &Arc<Gpu>;
  pub fn sampler(&self) -> &Sampler;
  pub fn default_white(&self) -> Rc<TextureAsset>;
  pub fn default_black(&self) -> Rc<TextureAsset>;
  pub fn default_normal(&self) -> Rc<TextureAsset>;
  pub fn default_brdf(&self) -> Rc<TextureAsset>;

  pub fn load_mesh(&mut self, key: impl Into<String>, data: &MeshData) -> Result<Rc<MeshAsset>>;
  pub fn load_texture(&mut self, path: impl AsRef<Path>, srgb: bool) -> Result<Rc<TextureAsset>>;
  pub fn load_texture_from_memory(&mut self, name: &str, rgba: &[u8],
                                  width: u32, height: u32, srgb: bool) -> Result<Rc<TextureAsset>>;
  pub fn load_cubemap_from_cross(&mut self, path: impl AsRef<Path>) -> Result<Rc<TextureAsset>>;
  pub fn load_gltf(&mut self, path: impl AsRef<Path>) -> Result<GltfScene>;
}
```

- One shared sampler for material/UI textures: `LINEAR`/`LINEAR`, `REPEAT` on all axes, no anisotropy, `max_lod = LOD_CLAMP_NONE`.
- Four 1×1 defaults built at construction: white (sRGB), black (sRGB), flat normal `128,128,255` (UNORM), and a red `255,0,0` "BRDF" placeholder (UNORM). `default_brdf()` has no consumer in the current renderer — the no-environment fallback binds `default_white` where the LUT would go — so it exists only for callers that want a non-zero placeholder.
- Cache keys: textures `"{path}:{srgb}"`, memory textures `"{name}:{srgb}"`, cross cubemaps `"cross:{path}"`, glTF images `"gltf:{gltf path}:image-{index}:{srgb}"` (namespaced per document so two models cannot alias one another). Meshes are cached under the caller-supplied key. Every hit returns a cloned `Rc`.
- `load_texture` decodes with `image::open(...).to_rgba8()` and uploads a full mip chain (`mip_levels_for(width, height)`). `load_texture_from_memory` uploads exactly one mip level, so it is meant for small data/UI textures rather than mip-mapped albedo.
- `load_cubemap_from_cross` accepts a 4×3 or 3×4 cross, slices the six faces in `+X, -X, +Y, -Y, +Z, -Z` order, and uploads a cube image (sRGB, 6 layers, `CUBE_COMPATIBLE`, `log2(face) + 1` mips).
- `load_gltf` itself only touches the texture cache and creates mesh assets; it does not create entities or descriptor sets.

### Texture upload path

`upload_texture` (private, `lib.rs:808`) validates that the RGBA8 slice covers `width * height * layers * 4` bytes, picks `R8G8B8A8_SRGB` or `R8G8B8A8_UNORM`, and creates a `GpuOnly` image with `TRANSFER_DST | TRANSFER_SRC | SAMPLED`, the requested layer/mip count and optional `CUBE_COMPATIBLE`. A single `CpuToGpu` staging buffer is written, then `Gpu::upload_texture` records transition → mip-0 copy → mip-chain blits into one command buffer and one submit.

Helpers: `mip_levels_for(w, h) = max(w, h).max(1).ilog2() + 1`; `image_to_rgba8` passes `R8G8B8A8` through, expands `R8G8B8` with alpha 255, `R8G8` to `[r, g, 0, 255]`, `R8` to grey, and falls back to opaque white for rare 16-bit formats instead of failing the import.

## `Environment` — HDR image-based lighting (`environment.rs`)

```rust
pub struct Environment {
  pub hdr: Rc<TextureAsset>,           // equirectangular radiance, RGBA16F, full mip chain
  pub brdf_lut: Rc<TextureAsset>,      // 128² RGBA16F split-sum LUT (x = scale, y = bias)
  pub irradiance_sh: [[f32; 4]; 9],    // SH9, clamped-cosine convolved, divided by π
  sampler: Sampler,                    // REPEAT, for the equirect HDRI
  lut_sampler: Sampler,                // CLAMP_TO_EDGE, for the LUT
}

impl Environment {
  pub fn load(gpu: &Gpu, path: impl AsRef<Path>) -> Result<Self>;
  pub fn sampler(&self) -> &Sampler;
  pub fn lut_sampler(&self) -> &Sampler;
  pub fn max_lod() -> f32;             // 8.0
}
```

| Constant | Value | Meaning |
| --- | --- | --- |
| `HDR_FORMAT` | `R16G16B16A16_SFLOAT` | both the equirect texture and the LUT |
| `ENV_MAX_LOD` | `8.0` | roughness → mip mapping (`roughness * 8`) |
| `BRDF_SIZE` | `128` | LUT edge in texels |
| `BRDF_SAMPLES` | `512` | GGX importance samples per texel |
| `SH_TARGET_WIDTH/HEIGHT` | `256 × 128` | downsample used only for SH projection |
| `BRDF_CACHE` | `cache/brdf_lut_128_rgba16f.bin` | relative to `basis::asset(..)` |

`Environment::load` is a startup-time CPU pipeline; there is no cubemap render pass, no GGX-prefiltered specular cubemap and no external tooling:

1. **Decode** — `image::open(path)?.to_rgb32f()` on a Radiance `.hdr`; zero dimensions are rejected later with an explicit error.
2. **SH downsample** — `downsample_hdr` box-averages the equirect image down to 256×128 with per-row `sin(theta)` solid-angle weights, so the poles are not over-weighted. SH9 cannot represent anything above `l = 2`, so the full 4K image would be wasted work.
3. **SH9 projection** — `compute_irradiance_sh` sums radiance × `sh_basis(direction)` × `texel_solid_angle * sin(theta)` on `thread_count` scoped threads (row chunks, order-preserving join), scales each band by the clamped-cosine factors `[π, 2π/3 ×3, π/4 ×5]`, divides by π, and stores `[[f32; 4]; 9]` with `w = 0`. The shader can then evaluate `albedo * sh(N)` directly.
4. **HDRI upload** — `rgba16_bytes` converts RGB f32 → RGBA16F in parallel row chunks (alpha forced to 1.0), `upload_hdr` allocates a `GpuOnly` `TRANSFER_DST | TRANSFER_SRC | SAMPLED` image with `max(w, h).ilog2() + 1` mips, stages it with `bytes_per_pixel = 8`, and calls `Gpu::upload_texture`. The mip chain is generated by `vkCmdBlitImage` with a linear filter — i.e. plain averaged levels, not a GGX prefilter; `assets/shaders/lighting/ibl.slang` samples `roughness * ENV_MAX_LOD` from it directly, and the skybox reads mip 0.
5. **BRDF LUT** — `load_or_bake_brdf_lut` first tries `basis::asset("cache/brdf_lut_128_rgba16f.bin")` and uses it only if it is exactly `128 × 128 × 8` bytes. Otherwise `integrate_brdf` (Karis split-sum: Hammersley sequence, GGX importance sampling, Schlick-GGX visibility) is evaluated for all 16,384 texels across threads with 512 samples each, written back best-effort (a read-only asset tree only logs), and uploaded as a single-mip `R16G16B16A16_SFLOAT` image.

Host-side HDR values pass through `sanitize_hdr_channel`: NaN, negative and `-inf` become 0, and `+inf` or anything above `f16::MAX` (65504) clamps to `f16::MAX`, so `f16::from_f32` never emits an infinity that would poison mip averaging and shader math. `Environment::max_lod()` returns 8.0 but is not called from Rust — the shader carries its own `ENV_MAX_LOD = 8.0` in `assets/shaders/core/math.slang`, so the two must be kept in sync.

A unit test (`uniform_environment_collapses_to_dc`) checks that a uniform radiance-1 environment yields `sh[0][0] ≈ 1 / 0.282095` with near-zero higher bands; another covers `sanitize_hdr_channel` clamping.

## Interactions

- `machina` — every image, buffer, sampler, view and upload command.
- `forma` — `MeshData`/`Vertex` are the input to `MeshAsset::upload`.
- `basis` — math types (`Vec3`, `Quat`, `EulerRot`) and `asset()`/`assets_dir()`; `glam` is declared in `Cargo.toml` but all math is imported through `basis`'s re-exports.
- `scaena` — nodes hold `Rc<MeshAsset>` and `Rc<RefCell<Material>>`; glTF rotations are pre-converted to the `YXZ` Euler layout used by `Transform`.
- `nucleus` — owns the `AssetManager`, loads glTF models, claims bindless heap slots per material, and loads `Environment` once. `Environment::hdr` is bound to set 0 bindings 1–3 (skybox and IBL), `brdf_lut` to binding 4, and `irradiance_sh` is copied into `GlobalUniforms`. Scenes with `skybox = false` and `lighting = false` skip the HDRI load entirely and bind the default textures instead.

## Constraints

- `#![forbid(unsafe_code)]`; GPU work is entirely `machina` calls.
- `Rc`-based sharing keeps assets single-threaded. Uploads are synchronous (`submit` + `queue_wait_idle` inside `machina`), so loading is simple but blocks the main thread.
- Loading is expensive on the CPU: the HDRI path converts every pixel to f16, projects SH9 and (on a cold cache) bakes 8.4M BRDF samples, which is why `nucleus` gates it on the scene's environment flags and why the LUT is cached in `assets/cache/`.
- Environment assets are addressed through `basis::asset`, so `CONCORDIA_ASSETS_DIR` relocates both the HDRI default and the LUT cache.
