//! `basis` — the mathematical and infrastructural foundation of Concordia.
//!
//! This crate deliberately contains no GPU or platform code.  It re-exports the
//! linear algebra types used across the engine and provides the single source of
//! truth for asset locations.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

pub use glam;

pub use glam::{EulerRot, Mat3, Mat4, Quat, Vec2, Vec3, Vec4, Vec4Swizzles};

/// Normalize a vector, returning zero for degenerate input.
pub fn safe_normalize(v: Vec3) -> Vec3 {
  let len2 = v.dot(v);
  if len2 <= 1e-20 {
    Vec3::ZERO
  } else {
    v / len2.sqrt()
  }
}

/// Absolute path to the engine asset directory.
///
/// `CONCORDIA_ASSETS_DIR` can be used to override the compile-time default,
/// which mirrors the old `CONCORDIA_ASSETS_DIR` CMake definition.
pub fn assets_dir() -> PathBuf {
  match std::env::var_os("CONCORDIA_ASSETS_DIR") {
    Some(dir) => PathBuf::from(dir),
    None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"),
  }
}

/// Resolve a path relative to [`assets_dir`].
pub fn asset(path: impl AsRef<Path>) -> PathBuf {
  assets_dir().join(path)
}
