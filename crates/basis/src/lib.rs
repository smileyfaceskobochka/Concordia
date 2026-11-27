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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn safe_normalize_returns_a_unit_vector() {
    let v = safe_normalize(Vec3::new(3.0, 0.0, 4.0));
    assert!((v.x - 0.6).abs() < 1e-6, "x = {}", v.x);
    assert!(v.y.abs() < 1e-6, "y = {}", v.y);
    assert!((v.z - 0.8).abs() < 1e-6, "z = {}", v.z);
    assert!((v.length() - 1.0).abs() < 1e-6);
  }

  #[test]
  fn safe_normalize_falls_back_to_zero_for_degenerate_input() {
    assert_eq!(safe_normalize(Vec3::ZERO), Vec3::ZERO);
    // 1e-24 squared length is below the 1e-20 cutoff.
    assert_eq!(safe_normalize(Vec3::new(0.0, 1e-12, 0.0)), Vec3::ZERO);
  }

  #[test]
  fn assets_dir_defaults_to_the_workspace_asset_tree() {
    assert!(assets_dir().ends_with("assets"));
  }

  #[test]
  fn asset_joins_paths_relative_to_the_asset_directory() {
    let path = asset("meshes/cube.obj");
    assert_eq!(
      path.file_name().and_then(|name| name.to_str()),
      Some("cube.obj")
    );
    assert!(path.ends_with("assets/meshes/cube.obj"));
  }
}
