# forma

`crates/forma/src/lib.rs` (1146 lines) — vertex and mesh data. It owns the engine-wide `Vertex` layout that every pipeline agrees on, the CPU-side `MeshData` uploaded by `memoria`, and seven procedural primitives (cube, plane, sphere, cylinder, capsule, cone, torus). The crate has no file loading at all: mesh files are either glTF (handled in `memoria`) or generated here.

## Purpose

- Define the engine-wide vertex format as one `#[repr(C)]` struct plus its Vulkan input description.
- Provide `MeshData`, a CPU-side mesh ready for zero-copy upload.
- Generate the procedural primitives that scenes reference by name; there is no OBJ loader in the engine, and the demo cube is `MeshData::cube()` rather than a mesh file.

## `Vertex`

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

- The field order is the exact memory layout the shaders declare: `passes/forward.slang` and `passes/sky.slang` both bind `position` as `[[vk::location(0)]]` through `tangent` at location 4, and `passes/unlit.slang` reuses the forward vertex stage. The struct is 60 bytes with no padding, which is what makes `bytemuck::cast_slice` legal.
- The `w` component of `tangent` is the glTF **handedness** (bitangent sign). The forward shader flips the bitangent when it is negative and normalises `0` to `+1`; every primitive generated here emits `w = 1` and instead flips the tangent's in-plane axis where needed (`-1` on x for the cube's back face).
- `Vertex::new(position: Vec3, normal: Vec3, tex_coord: Vec2)` produces a white vertex with the default tangent `[1, 0, 0, 1]`.
- `Vertex::layout() -> machina::VertexLayout` describes one binding with `stride = size_of::<Vertex>()` = 60 and `input_rate = VERTEX`, carrying five tightly packed attributes: `0` position `R32G32B32_SFLOAT` @0, `1` color `R32G32B32_SFLOAT` @12, `2` normal `R32G32B32_SFLOAT` @24, `3` tex_coord `R32G32_SFLOAT` @36, `4` tangent `R32G32B32A32_SFLOAT` @44. Offsets come from `offset_of!` and the stride from `size_of::<Self>()`, so the struct stays authoritative.

## `MeshData`

```rust
#[derive(Clone, Debug, Default)]
pub struct MeshData {
  pub vertices: Vec<Vertex>,
  pub indices: Vec<u32>,
}
```

All generators are associated functions returning an owned `MeshData`; none of them touch a device, a filesystem or the `memoria` cache. Every vertex gets white `color`, UVs inside `[0, 1]`, unit normals and unit tangents perpendicular to the normal, and every triangle's geometric normal agrees with the vertex normals at its corners — the invariant that `FrontFace::COUNTER_CLOCKWISE` plus back-face culling depends on.

| Generator | Verts | Indices | Geometry |
| --- | --- | --- | --- |
| `cube()` | 24 | 36 | Unit cube centred on the origin, half extents 0.5, six quads with per-face normals, UVs and tangents. |
| `plane()` | 4 | 6 | Flat quad on XZ facing +Y, corners at ±0.5; a node scale of `(w, 1, d)` makes a `w × d` floor. |
| `sphere()` | 559 | 2880 | Radius 0.5, 16 stacks × 32 slices; pole rows hold `slices` vertices, inner rows duplicate the seam. |
| `cylinder()` | 132 | 384 | Radius 0.5, height 1.0 along Y, 32-slice wall plus flat caps with planar disc UVs and a centre vertex each. |
| `capsule()` | 592 | 3072 | Total height 1.0, hemisphere radius 0.375, straight band half-height 0.125, 8 stacks per hemisphere × 32 slices; the equator rings are shared with the wall. |
| `cone()` | 98 | 192 | Base radius 0.5, height 1.0, apex at +Y; the apex is emitted once per slice so each side triangle has a valid θ-dependent normal, plus a flat `-Y` base cap. |
| `torus()` | 561 | 3072 | Major radius 0.35, minor radius 0.15, lying in the XZ plane (hole faces ±Y), 16 tube stacks × 32 ring slices with a duplicated seam. |

Implementation notes:

- `sphere()` is a thin wrapper over the private `sphere_with(stacks, slices)` (the assert requires at least 2 of each); the grid tests call the parameterised version directly.
- Pole and apex rows deliberately collapse one edge of the quad and emit only the non-degenerate triangle, which is why the index count is `stacks * slices * 6 - 2 * slices * 3` for the sphere.
- The capsule is built as two hemisphere grids whose equator rings sit at `y = ±0.125`; the cylinder wall indexes between those existing rings instead of duplicating vertices.
- `cylinder()` and `cone()` caps wrap their indices with `(slice + 1) % SLICES` because cap rings have no seam duplicate, unlike the wall/ring rows.
- Two private helpers keep the generators short: `vertex(position, normal, tex_coord, tangent)` (white colour) and `push_quad_at(indices, stride, offset, slice)`.

## Scene names

`nucleus::scene::Primitives` uploads one mesh per name and resolves `mesh: (primitive: …)` from RON scenes; the accepted names are `cube` (the default when the field is absent), `plane`, `sphere` (with `ball` as an alias so it matches the physics collider naming), `cylinder`, `capsule`, `cone` and `torus`.

## Tests

Eighteen unit tests, all runnable without a GPU:

- **Layout:** binding 0 uses `size_of::<Vertex>()` and `VERTEX` rate; the five attributes are dense, in locations 0–4, with the expected formats and packed offsets that exactly fill the vertex.
- **Per primitive:** cube has 24/36, stays inside ±0.5, has unit face normals with distinct corners and unit tangents perpendicular to the normals; plane is flat at `y = 0`; sphere is radius 0.5 with outward normals; cylinder is radius 0.5 with either wall or cap normals; capsule stays in ±0.5 with hemispherical normals beyond ±0.125; cone has an apex at +Y and a flat `-Y` base; torus stays within `MAJOR ± MINOR` on the ring and ±`MINOR` in Y.
- **Cross-primitive battery:** no NaN/inf, no out-of-bounds indices, no orphan vertices, UVs in `[0, 1]`, all colours white, no degenerate triangles, winding agreeing with the vertex normals, and — for the six closed solids, excluding the open plane — a watertight hull (every directed edge has exactly one opposite twin after quantising positions).
- **Grid variants:** a 2×3, 4×7 and 32×64 sphere must all pass the degenerate/watertight/winding checks; a dedicated test asserts the 16×32 pole rows are exactly at `y = ±0.5` with the seam duplicated at `u = 0` and `u = 1`.

## Interactions

- `machina` — `Vertex::layout()` returns `machina::VertexLayout`, and the `vk` re-export used to build it comes from `machina`, so `forma` never touches Vulkan directly.
- `memoria` — `AssetManager::load_mesh(key, &MeshData)` uploads vertices and `u32` indices via `bytemuck::cast_slice` and returns `Rc<MeshAsset>`; glTF primitives are converted into `MeshData` on import.
- `scaena` — nodes hold `Option<Rc<MeshAsset>>` (the uploaded form), never `MeshData`.
- `lumen` — `Vertex::layout()` supplies the vertex input state for the forward, unlit and sky pipelines; the depth-only shadow pipeline reuses the same 60-byte stride with position-only attributes, so one vertex buffer serves both.

## Constraints

- `#![forbid(unsafe_code)]`; `#[repr(C)]` plus `Pod`/`Zeroable` guarantees the layout matches the Vulkan attribute descriptions.
- No padding is allowed anywhere in `Vertex` (60 bytes, every attribute 4-byte aligned) or the zero-copy upload would read garbage.
- The crate only formats and generates geometry: no OBJ/glTF parsing, no GPU handles. Its dependencies are `basis`, `bytemuck`, `glam` and `machina`, though the source reaches glam types through `basis::{Vec2, Vec3}` and never names `glam` itself.
