# Concordia

Concordia is a 3D rendering engine written in pure Rust on top of Vulkan, with one deliberate `unsafe` island in the `machina` crate where the driver API is touched. It renders PBR materials with image-based lighting, outputs HDR10 (SMPTE ST 2084 / PQ) or SDR, runs scenes authored as a node tree mirrored into a `hecs` ECS, simulates rigid bodies with Rapier, and exposes a live egui overlay and scene inspector. Scenes are RON (Rust Object Notation) files.

![screenshot](./26_03_26.png)

## Features

- **HDR10 output** — swapchain is created as `A2B10G10R10_UNORM_PACK32` / `HDR10_ST2084_EXT` via `VK_EXT_swapchain_colorspace`, and Rec. 2020 / D65 / 1000 cd/m² metadata is advertised through `VK_EXT_hdr_metadata`. SDR sRGB is the default; `CONCORDIA_HDR=1` opts in.
- **PBR** — Cook-Torrance BRDF (GGX distribution, Smith-Schlick geometry, Fresnel-Schlick), plus `KHR_materials_clearcoat` and `KHR_materials_transmission` (approximated with premultiplied alpha blending).
- **IBL** — native equirectangular HDRI decoded to an RGBA16F texture with a full GPU mip chain; no cubemap bake. Specular IBL samples a roughness-selected mip; diffuse IBL comes from nine spherical-harmonic coefficients projected on the CPU; the small split-sum BRDF LUT (128², 512 Karis samples) is precomputed.
- **Tone mapping** — exposure and ACES (Narkowicz) in a composite pass, encoding to sRGB or PQ (UI white pinned to 203 cd/m²).
- **HDR pipeline** — the scene renders into an offscreen `R16G16B16A16_SFLOAT` target with a `D32_SFLOAT` depth buffer; the UI renders into its own sRGB target; a fullscreen composite pass tone maps and encodes into the swapchain.
- **Two-layer scene** — an authoring node tree (names, local transforms, visibility, render resources, lights) mirrored into a `hecs` ECS (`NodeLink`, `LocalTransform`, `GlobalTransform`, `EcsParent`, `EcsChildren`, `Renderable`, `PointLight`) that handles transform propagation and render extraction.
- **Physics** — Rapier rigid bodies (static/dynamic/kinematic) at a fixed 1/120 s timestep with an accumulator, driven by `collider` components in scene files.
- **Text scene format** — RON documents deserialized into typed structs: nested nodes with `transform`, `mesh`, `model`, `collider` and `light` components, plus flat `scene`, `camera`, `environment`, `material` and `mesh` resources. Unknown fields are rejected, so typos fail loudly; shadow configuration (resolutions, cascade splits, per-light flags) is authored in the `environment` block, not hard-coded in the engine.
- **Debug overlay** — egui stats window (FPS, frame time, draw calls, vertices, camera, GPU, active output path, exposure/speed/sensitivity sliders) and a scene inspector (outliner, transforms, animation playback, material editing).

## Architecture

The engine is a Cargo workspace of small, single-purpose crates named in Latin:

| Crate | Purpose |
| --- | --- |
| [basis](./docs/crates/basis.md) | Math re-exports (`glam`) and asset path resolution. |
| [petra](./docs/crates/petra.md) | `winit` window creation and accumulated keyboard/mouse input. |
| [machina](./docs/crates/machina.md) | Vulkan wrapper — the **only** crate with `unsafe`: instance, device, swapchain, allocator, buffers, images, pipelines, descriptors, render targets. |
| [forma](./docs/crates/forma.md) | `Vertex`/`MeshData` definitions and the procedural cube. |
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

Run a text scene instead of the built-in demo:

```sh
CONCORDIA_SCENE=assets/scenes/cornell_box.ron cargo run -p nucleus --release
```

Environment variables:

| Variable | Effect |
| --- | --- |
| `CONCORDIA_SCENE` | Path (relative to `assets/`) of a RON scene file; unset runs the built-in demo. |
| `CONCORDIA_HDR=1` | Request the HDR10 PQ swapchain instead of SDR sRGB. |
| `CONCORDIA_HDRI` | Override the HDRI path used for the skybox and IBL. |
| `CONCORDIA_ASSETS_DIR` | Override the asset directory (defaults to the repo's `assets/`). |
| `CONCORDIA_NO_UI` | Hide the egui overlay. |

## Shaders

Shader sources are [Slang](https://shader-slang.com/) files in `assets/shaders/slang/`. They are compiled to SPIR-V with:

```sh
cargo run -p xtask -- shaders        # rebuild
cargo run -p xtask -- shaders --check  # verify committed SPIR-V is current
```

This requires `slangc` on `PATH` (or in `$SLANGC`). The compiled `.spv` files are committed to the repository and embedded into the `lumen` crate with `include_bytes!`, so a plain `cargo build` needs no shader compiler. Matrices are compiled with column-major layout.

## Requirements

- Vulkan 1.1 capable GPU and driver (swapchain, WSI extensions; `VK_EXT_hdr_metadata` optional).
- Rust toolchain with the 2024 edition (stable recent enough).
- `slangc` only when regenerating shaders — not needed for building or running.

## Documentation

- [docs/devlog.md](./docs/devlog.md) — the historical development log.
- [docs/crates/](./docs/crates/) — one document per crate.

## Roadmap

- **Multi-light architecture and shadow mapping** — light arrays in the global UBO, cascaded shadow maps for the directional path and cube maps for point lights.
- **GPU resource table** — generational handles for meshes/materials/textures, GPU instancing and frustum culling; this also unlocks `Send + Sync` scene components (see `Renderable` in `scaena`).
- **Post-processing and antialiasing** — MSAA, TAA, bloom and SSAO in the composite chain.
- **Asset streaming** — asynchronous loading off the first-frame critical path, plus BCn/KTX2 compressed textures.
