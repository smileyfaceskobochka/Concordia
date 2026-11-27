# Concordia

Concordia is a 3D rendering engine written in pure Rust on top of Vulkan 1.3, with one deliberate `unsafe` island in the `machina` crate where the driver API is touched. It renders PBR materials with image-based lighting and multi-light shadow mapping, outputs HDR10 (SMPTE ST 2084 / PQ) or SDR, runs scenes authored as a node tree mirrored into a `hecs` ECS, simulates rigid bodies with Rapier, and exposes a live egui overlay and scene inspector. Scenes are RON (Rust Object Notation) files.

![screenshot](./26_03_26.png)

## Features

- **Vulkan 1.3** — dynamic rendering and synchronization2 throughout: no `VkRenderPass`, framebuffer or legacy barrier objects. Two frames in flight, one command buffer and one submission per frame.
- **HDR10 output** — swapchain is created as `A2B10G10R10_UNORM_PACK32` / `HDR10_ST2084_EXT` via `VK_EXT_swapchain_colorspace`, and Rec. 2020 / D65 / 1000 cd/m² metadata is advertised through `VK_EXT_hdr_metadata`. SDR sRGB is the default; `CONCORDIA_HDR=1` opts in.
- **PBR** — Cook-Torrance BRDF (GGX distribution, Smith-Schlick geometry, Fresnel-Schlick), plus `KHR_materials_clearcoat` and `KHR_materials_transmission` (approximated with premultiplied alpha blending). Materials live in bindless texture heaps and are indexed by push constants.
- **Multi-light with shadows** — directional, point and spot lights share one per-frame storage buffer. Directional lights use a four-cascade orthographic CSM atlas; point lights use six-face cube atlases; spots use perspective layers. Shadow maps are scene-configured (resolution, near plane, cascade fractions, per-light `cast_shadows`/`shadow_far`), sampled with a manual 3x3 PCF, and point/spot faces store normalized ray distance so bias stays in world units.
- **IBL** — native equirectangular HDRI decoded to an RGBA16F texture with a full GPU mip chain; no cubemap bake. Specular IBL samples a roughness-selected mip; diffuse IBL comes from nine spherical-harmonic coefficients projected on the CPU; the small split-sum BRDF LUT (128², 512 Karis samples) is precomputed.
- **Tone mapping and antialiasing** — exposure, ACES, and FXAA in the fullscreen composite before sRGB or PQ encoding (UI white pinned to 203 cd/m²).
- **HDR pipeline** — the scene renders into an offscreen `R16G16B16A16_SFLOAT` target with a `D32_SFLOAT` depth buffer; the UI renders into its own sRGB target; a fullscreen composite pass tone maps and encodes into the swapchain.
- **Two-layer scene** — an authoring node tree (names, local transforms, visibility, render resources, lights, shadow flags) mirrored into a `hecs` ECS (`NodeLink`, `LocalTransform`, `GlobalTransform`, `EcsParent`, `EcsChildren`, `Renderable`, `Light`) that handles transform propagation and render extraction.
- **Physics** — Rapier rigid bodies (static/dynamic/kinematic) at a fixed 1/120 s timestep with an accumulator, driven by `collider` components in scene files.
- **Scene format** — RON documents deserialized into typed serde structs: recursive nodes with `transform`, `mesh`, `model`, `collider` and `light` components, plus `scene`, `camera`, `environment`, `materials` and `meshes` resources. Unknown fields are rejected, so typos fail loudly; shadow configuration (resolutions, cascade splits, per-light flags) is authored in the `environment` block, not hard-coded in the engine. Scenes and standalone `.mat.ron` materials round-trip through the same types.
- **Debug overlay** — egui stats window (FPS, frame time, draw calls, vertices, camera, GPU, active output path, exposure/speed/sensitivity sliders) and a scene inspector (outliner, transforms, animation playback, material editing).

## Architecture

The engine is a Cargo workspace of small, single-purpose crates named in Latin:

| Crate | Purpose |
| --- | --- |
| [basis](./docs/crates/basis.md) | Math re-exports (`glam`) and asset path resolution. |
| [petra](./docs/crates/petra.md) | `winit` window creation and accumulated keyboard/mouse input. |
| [machina](./docs/crates/machina.md) | Vulkan wrapper — the **only** crate with `unsafe`: instance, device, swapchain, allocator, buffers, images, pipelines, descriptors, render targets. |
| [forma](./docs/crates/forma.md) | `Vertex`/`MeshData` definitions and the procedural primitives (cube, plane, sphere, cylinder, capsule, cone, torus). |
| [lumen](./docs/crates/lumen.md) | Named pipeline registry over SPIR-V embedded with `include_bytes!`. |
| [vista](./docs/crates/vista.md) | First-person camera with the Vulkan-flipped projection. |
| [scaena](./docs/crates/scaena.md) | Authoring node tree on top of a `hecs` ECS scene: transforms, lights, animation. |
| [tabula](./docs/crates/tabula.md) | RON scene format deserialized into typed structs. |
| [memoria](./docs/crates/memoria.md) | Asset manager: glTF import, textures, HDRI environment/IBL. |
| [physica](./docs/crates/physica.md) | Safe Rapier physics wrapper with a fixed timestep. |
| [vigil](./docs/crates/vigil.md) | egui stats window and scene inspector. |
| [nucleus](./docs/crates/nucleus.md) | Engine loop and entry point; owns everything else. |
| [xtask](./docs/crates/xtask.md) | Shader build tooling (Slang → SPIR-V). |

Every crate starts with `#![forbid(unsafe_code)]` except `machina`, where `ash` calls and raw GPU handles live behind safe RAII wrappers.

## Build & run

```sh
cargo run -p nucleus --release
```

Debug builds are slow — the workspace sets all third-party dependencies to `opt-level = 3` in the dev profile to keep asset decoding and physics usable, but a release build of the engine itself is recommended.

Run a scene instead of the built-in demo:

```sh
CONCORDIA_SCENE=scenes/cornell_box.ron cargo run -p nucleus --release
```

Environment variables:

| Variable | Effect |
| --- | --- |
| `CONCORDIA_SCENE` | Path (relative to `assets/`) of a RON scene file; unset runs the built-in demo. |
| `CONCORDIA_HDR=1` | Request the HDR10 PQ swapchain instead of SDR sRGB. |
| `CONCORDIA_HDRI` | Override the HDRI path used for the skybox and IBL. |
| `CONCORDIA_FXAA=1` | Enable the optional FXAA post-process (off by default for sharpness and speed). |
| `CONCORDIA_ASSETS_DIR` | Override the asset directory (defaults to the repo's `assets/`). |
| `CONCORDIA_NO_UI` | Hide the egui overlay. |
| `CONCORDIA_NO_INSPECTOR` | Keep the stats window but hide the scene inspector. |

## Shaders

Shader sources are [Slang](https://shader-slang.com/) modules under `assets/shaders/`: `core/` (frame UBO, light/bindless layouts, math), `lighting/` (BRDF, IBL, shadows), `materials/`, `environment/` and `passes/` (forward, shadow, sky, unlit, tonemap, UI composite). They are compiled to SPIR-V in `assets/spv/` with:

```sh
cargo run -p xtask -- shaders          # rebuild
cargo run -p xtask -- shaders --check  # verify committed SPIR-V is current
```

This uses the `shader-slang` bindings against the Slang compiler bundled at `tools/slang/`, so no external compiler install is needed. The compiled `.spv` files are committed and embedded into the `lumen` crate with `include_bytes!`, so a plain `cargo build` needs no shader compiler. Matrices are compiled with column-major layout.

## Requirements

- Vulkan 1.3 capable GPU and driver (dynamic rendering + synchronization2 required; `VK_EXT_hdr_metadata` optional).
- Rust toolchain with the 2024 edition (stable recent enough).
- The bundled `tools/slang/` only when regenerating shaders — not needed for building or running.

## Documentation

- [docs/devlog.md](./docs/devlog.md) — the historical development log.
- [docs/antialiasing.md](./docs/antialiasing.md) — FXAA implementation and temporal-AA roadmap.
- [docs/crates/](./docs/crates/) — one document per crate.

## Roadmap

- **GPU resource table** — generational handles for meshes/materials/textures, GPU instancing and frustum culling; this also unlocks `Send + Sync` scene components (see `Renderable` in `scaena`).
- **Temporal antialiasing** — jittered projections, scene-colour history, depth rejection and motion-aware disocclusion handling; see [docs/antialiasing.md](./docs/antialiasing.md).
- **Additional post-processing** — MSAA, bloom and SSAO after temporal history is stable.
- **Asset streaming** — asynchronous loading off the first-frame critical path, plus BCn/KTX2 compressed textures.
