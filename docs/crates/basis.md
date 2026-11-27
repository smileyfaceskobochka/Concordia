# basis

`crates/basis/src/lib.rs` (75 lines) — the mathematical and infrastructural foundation of the engine. It deliberately contains no GPU or platform code, and every other crate depends on it for exactly two things: one pinned source of `glam` types, and one place that knows where the asset tree lives.

## Purpose

- Keep a single `glam` version across the workspace instead of letting each crate pick its own math types.
- Resolve asset paths from one function, both for the shipped `assets/` tree and for an out-of-tree install.
- Provide the one helper every camera needs: a normalization that cannot emit `NaN`.

## Public API

```rust
pub use glam;
pub use glam::{EulerRot, Mat3, Mat4, Quat, Vec2, Vec3, Vec4, Vec4Swizzles};

/// Normalize a vector, returning zero for degenerate input.
pub fn safe_normalize(v: Vec3) -> Vec3;

/// Absolute path to the engine asset directory.
pub fn assets_dir() -> PathBuf;

/// Resolve a path relative to `assets_dir`.
pub fn asset(path: impl AsRef<Path>) -> PathBuf;
```

- `safe_normalize` guards on the squared length: at or below `1e-20` it returns `Vec3::ZERO`, otherwise it divides by `sqrt(len²)`. The cutoff corresponds to a length of `1e-10`, so near-degenerate directions collapse to zero instead of producing infinities.
- `assets_dir()` reads `CONCORDIA_ASSETS_DIR` **at call time**; when it is unset the fallback is built from the compile-time `env!("CARGO_MANIFEST_DIR")` joined with `../../assets`, i.e. `<repo>/assets` for the crate at `crates/basis`. Because that fallback is baked in at build time, moving the binary does not relocate the assets — an installed build overrides the variable instead.
- `asset(path)` is just `assets_dir().join(path)`. It is generic over `AsRef<Path>`, so `&str`, `String` and `PathBuf` all work, including formatted paths.
- The whole `glam` crate is re-exported (`pub use glam;`) in addition to the individual types, so anything glam offers stays reachable as `basis::glam` — `nucleus::shadows` uses `basis::glam::camera::rh::{proj, view}` this way.

## Layout

One file, three functions, four unit tests, one dependency:

| Dependency | Use |
| --- | --- |
| `glam` (workspace, 0.34.3 with the `bytemuck` feature) | the only dependency; the feature lets GPU-side crates cast glam types directly |

## Consumers

| Crate | Uses |
| --- | --- |
| `vista` | `safe_normalize` for the camera's front/right/up basis; `Mat4`, `Vec2`, `Vec3`. |
| `scaena` | `EulerRot`, `Mat4`, `Quat`, `Vec3` for TRS and the `(pitch, yaw, roll)` convention. |
| `physica` | `Vec3`/`Quat` in its body/pose API; Rapier's `RigidBodyHandle` (also exported as the `BodyHandle` alias) is the one Rapier type that crosses the boundary. |
| `memoria` | `Vec3` in the environment/IBL code; `basis::asset` for the BRDF LUT cache file. |
| `nucleus` | `basis::asset` for scene, HDRI, model and texture paths; `basis::glam::camera::rh` for shadow projections. |
| `vigil` | `basis::asset` for material `.mat.ron` files and the UI font. |
| `forma` | `Vec2`/`Vec3` in `Vertex::new`. |

## Tests

The four unit tests need neither a GPU nor the asset tree: they check that `safe_normalize` returns a unit vector for `(3, 0, 4)`, that zero and `1e-12`-length vectors fold to `Vec3::ZERO`, that `assets_dir()` still ends in `assets`, and that `asset("meshes/cube.obj")` resolves under the asset directory.

## Constraints

- `#![forbid(unsafe_code)]`.
- No error handling, no serialization, no platform code — the crate has no dependency that could drag those in.
- **`glam` version split:** `basis` pins the workspace `glam` (0.34.3), while `physica` links Rapier, which may resolve a different `glam` release. `physica` therefore converts quaternions and vectors by components (`rotation`/`quat`/`vector` helpers) rather than relying on type identity.
- The re-export list is a fixed engine-wide set, so consumers never need a direct `glam` dependency. `EulerRot` feeds `scaena`'s rotations; `Mat3` and `Vec4Swizzles` are currently unused by the workspace but stay exported so they are available without re-adding glam.
