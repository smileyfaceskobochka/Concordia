# forma

`crates/forma/src/lib.rs` (260 lines) — vertex and mesh data. It mirrors the original `Forma::Vertex` / `Forma::Mesh` pair: the GPU representation lives in `machina`, but the vertex *layout* is produced here so every pipeline agrees on attribute order.

## Purpose

- Define the engine-wide vertex format as one `#[repr(C)]` struct.
- Provide `MeshData`, a CPU-side mesh ready for upload by `memoria`.
- Generate the procedural cube that replaced the old `cube.obj` asset.

## Key types

### `Vertex`

```rust
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vertex {
  pub position: [f32; 3],
  pub color: [f32; 3],
  pub normal: [f32; 3],
  pub tex_coord: [f32; 2],
  pub tangent: [f32; 4],
}
```

- Field order is the exact memory layout the shaders expect; it matches the original C++ `getAttributeDescriptions()`.
- The `w` component of `tangent` is the glTF **handedness** (bitangent sign) — losing it broke TBN matrices in the original engine.
- `Vertex::new(position, normal, tex_coord)` sets white vertex color, the default tangent `[1, 0, 0, 1]`.
- `Vertex::layout()` returns the `machina::VertexLayout`: one binding (stride = `size_of::<Vertex>()`), five attributes at locations 0–4 (`position`, `color`, `normal`, `tex_coord`, `tangent`), using `offset_of!` so the struct layout is authoritative.

### `MeshData`

```rust
#[derive(Clone, Debug, Default)]
pub struct MeshData {
  pub vertices: Vec<Vertex>,
  pub indices: Vec<u32>,
}
```

- `MeshData::cube()` — the procedural unit cube (centred at origin, half extents 0.5), 24 vertices with correct per-face normals, UVs and tangents (including flipped tangents on the back/bottom faces so TBN stays right-handed), plus 36 indices. `memoria::AssetManager::load_mesh` uploads it, and text scenes reference it as `primitive = "cube"`.

## Interactions

- `machina` — `Vertex::layout()` output feeds `PipelineConfig`; the `vk` re-export used here comes from `machina`, so `forma` stays a pure-data crate.
- `memoria` — converts glTF primitives into `MeshData` and uploads it as a `MeshAsset`.
- `scaena` — nodes hold `Rc<MeshAsset>` (the uploaded form), not `MeshData`.
- `bytemuck::Pod/Zeroable` derive enables zero-copy upload via `bytemuck::cast_slice`.

## Constraints

- `#![forbid(unsafe_code)]`; `#[repr(C)]` plus `Pod` guarantees the layout matches the Vulkan attribute descriptions.
