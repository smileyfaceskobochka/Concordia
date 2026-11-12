# basis

`crates/basis/src/lib.rs` (39 lines) — the mathematical and infrastructural foundation of the engine. It deliberately contains no GPU or platform code, and every other crate depends on it for two things: linear algebra and asset paths.

## Purpose

- Provide a single, pinned source of `glam` types so crates do not each pick their own math library version.
- Resolve asset paths from one place, both at compile time and at runtime.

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

- `assets_dir()` reads the `CONCORDIA_ASSETS_DIR` environment variable; if unset it falls back to `<repo>/assets` derived from `CARGO_MANIFEST_DIR` (i.e. relative to where the crate was compiled, not the current working directory). This mirrors the old CMake `CONCORDIA_ASSETS_DIR` definition.
- `safe_normalize` is used by `vista::Camera` and elsewhere to avoid `NaN` propagation from zero-length inputs.

## Notes and constraints

- `#![forbid(unsafe_code)]`, like every crate except `machina`.
- The crate re-exports the whole `glam` crate (`pub use glam;`) in addition to the individual types, so consumers can reach anything `glam` offers through `basis::glam`.
- **Glam version split:** `basis` pins `glam` 0.34 for the engine. `physica` converts quaternions to/from Rapier's math types *by components* rather than relying on type identity, because Rapier may link a different `glam` release (see `crates/physica/src/lib.rs`, `rotation`/`quat` helpers).
- Re-exports are chosen for engine use: `Vec4Swizzles` and `EulerRot` support the `(pitch, yaw, roll)` Euler convention used by `scaena::Transform`.
