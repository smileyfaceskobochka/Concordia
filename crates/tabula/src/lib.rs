//! `tabula` — the Concordia scene format.
//!
//! Scenes are [RON](https://github.com/ron-rs/ron) documents deserialized into
//! the typed structs below.  A scene declares nested nodes (the tree used by
//! the editor, serialization and relative transforms); each node carries
//! optional component structs (`transform`, `mesh`, `model`, `collider`,
//! `light`) that become ECS components when the engine loads it.
//!
//! ```ron
//! (
//!   name: "Cornell Box",
//!
//!   scene: (exposure: 1.25),
//!   camera: (position: (0.0, 2.5, 2.3), target: (0.0, 2.4, 0.0), fov: 55.0),
//!   environment: (
//!     skybox: false,
//!     lighting: false,
//!     // Shadow configuration is authored here, not hard-coded in the engine:
//!     shadows: true,
//!     shadow_resolution: 2048,
//!     cascade_fractions: [0.05, 0.2, 0.55, 1.0],
//!   ),
//!
//!   materials: [
//!     (id: "white", shader: "pbr", albedo: (0.73, 0.73, 0.73, 1.0), roughness: 0.85),
//!   ],
//!   meshes: [ (id: "cube", primitive: "cube") ],
//!
//!   nodes: [
//!     (name: "Root", children: [
//!       (name: "Floor",
//!         transform: (position: (0.0, -0.05, 0.0), scale: (5.1, 0.1, 5.1)),
//!         mesh: (primitive: "cube", material: "white")),
//!     ]),
//!   ],
//! )
//! ```
//!
//! Vector values are RON tuples `(x, y, z)`; colours are four components.
//! Unknown fields are rejected (`deny_unknown_fields`), so a typo in a scene
//! fails the load with the offending key instead of silently falling back.

#![forbid(unsafe_code)]

use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;

/// Top-level units: three floats.
pub type Vec3 = [f32; 3];

/// The full scene document; the outermost RON value of a scene file.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneDocument {
  /// Display name, used by the overlay title.
  #[serde(default)]
  pub name: String,
  /// Scene-wide rendering settings.
  #[serde(default)]
  pub scene: SceneSettings,
  /// Initial camera placement.
  #[serde(default)]
  pub camera: CameraDef,
  /// Sky/lighting/shadow configuration.
  #[serde(default)]
  pub environment: EnvironmentDef,
  /// Named material resources, referenced by `mesh.material`.
  #[serde(default)]
  pub materials: Vec<MaterialDef>,
  /// Named mesh resources, referenced by `mesh.primitive`.
  #[serde(default)]
  pub meshes: Vec<MeshDef>,
  /// The node tree (at least one root node).
  #[serde(default)]
  pub nodes: Vec<NodeDef>,
}

impl SceneDocument {
  pub fn material(&self, id: &str) -> Option<&MaterialDef> {
    self.materials.iter().find(|material| material.id == id)
  }

  pub fn mesh(&self, id: &str) -> Option<&MeshDef> {
    self.meshes.iter().find(|mesh| mesh.id == id)
  }
}

/// Scene-wide settings (`scene:` block).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSettings {
  /// Tone-mapping exposure (composite pass).
  pub exposure: Option<f32>,
  /// Clear colour of the HDR target.
  pub background: Option<Vec3>,
}

/// Initial camera (`camera:` block).  `position` and `target` are required
/// together; rotations come from `look_at`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraDef {
  pub position: Option<Vec3>,
  pub target: Option<Vec3>,
  pub up: Option<Vec3>,
  /// Vertical field of view in degrees.
  pub fov: Option<f32>,
  pub near: Option<f32>,
  pub far: Option<f32>,
}

/// Environment (`environment:` block): sky, lighting and — authorable, not
/// hard-coded — shadow configuration.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentDef {
  /// Render the HDRI as the sky background.
  #[serde(default)]
  pub skybox: bool,
  /// Let the HDRI contribute diffuse (SH9) and specular (mip) light.
  #[serde(default)]
  pub lighting: bool,
  /// IBL intensity multiplier when `lighting` is on (default 1.0).
  pub ibl: Option<f32>,
  /// Flat ambient fill colour for sealed scenes without IBL.  Defaults to
  /// black (env-lighting off) when the HDRI provides the light.
  pub ambient: Option<Vec3>,
  /// Physics gravity (default `(0, -9.81, 0)`).
  pub gravity: Option<Vec3>,

  /// Render shadow maps for lights that request them.
  pub shadows: Option<bool>,
  /// Directional (cascade) atlas resolution, one layer per cascade.
  pub shadow_resolution: Option<u32>,
  /// Spot shadow map resolution (one layer per shadowed spot light).
  pub shadow_spot_resolution: Option<u32>,
  /// Point shadow map resolution (six layers per shadowed point light).
  pub shadow_point_resolution: Option<u32>,
  /// Near plane of spot/point shadow projections (default 0.05).
  pub shadow_near: Option<f32>,
  /// Cascade far-bound fractions of the camera frustum depth, near → far.
  /// Defaults to engine-chosen splits when absent.
  pub cascade_fractions: Option<Vec<f32>>,
}

/// A material resource.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialDef {
  pub id: String,
  /// Pipeline name (`pbr`, `unlit`, ...).  Default `pbr`.
  pub shader: Option<String>,
  /// Base colour factor.
  pub albedo: Option<[f32; 4]>,
  /// Texture paths, relative to the assets directory.
  pub albedo_map: Option<String>,
  pub normal_map: Option<String>,
  pub metallic_roughness_map: Option<String>,
  pub ao_map: Option<String>,
  pub emissive_map: Option<String>,
  /// Emissive colour factor.
  pub emissive: Option<Vec3>,
  /// Emissive strength multiplier.
  pub emissive_power: Option<f32>,
  pub roughness: Option<f32>,
  pub metallic: Option<f32>,
  pub normal_scale: Option<f32>,
  pub transmission: Option<f32>,
  pub clearcoat: Option<f32>,
  pub clearcoat_roughness: Option<f32>,
  pub double_sided: Option<bool>,
  /// Alpha-as-coverage threshold.
  pub alpha_cutoff: Option<f32>,
  /// Alpha interpretation: `opaque`, `mask` or `blend`.
  pub alpha: Option<AlphaModeDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlphaModeDef {
  Opaque,
  Mask,
  Blend,
}

/// A mesh resource.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshDef {
  pub id: String,
  /// Procedural primitive name (`cube`).  Default `cube`.
  pub primitive: Option<String>,
}

/// Per-node transform.  All fields optional; missing means identity.
#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformDef {
  /// World-space position (local, under the parent's transform).
  pub position: Option<Vec3>,
  /// Euler rotation in degrees, `(pitch, yaw, roll)`.
  pub rotation: Option<Vec3>,
  pub scale: Option<Vec3>,
  /// Constant rotation speed in degrees per second.
  pub angular_velocity: Option<Vec3>,
}

/// The mesh component of a node.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshRefDef {
  /// Either a procedural primitive or the id of a top-level `meshes` entry.
  pub primitive: Option<String>,
  /// Id of a material resource.
  pub material: Option<String>,
}

/// glTF model import into the node's children.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDef {
  /// glTF/GLB path, relative to the assets directory.
  pub path: String,
}

/// Light component: kind plus the parameters each kind uses.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightDef {
  /// Light kind.  Default `point`.
  pub kind: Option<LightKindDef>,
  /// Radiance colour.  Default white.
  pub color: Option<Vec3>,
  /// Intensity; point/spot falloff divides by `1 + d²`.
  pub intensity: Option<f32>,
  /// Point/spot distance cutoff (0 = infinite).
  pub range: Option<f32>,
  /// Spot inner cone half-angle, degrees (fully lit).
  pub inner: Option<f32>,
  /// Spot outer cone half-angle, degrees (falloff to zero).
  pub outer: Option<f32>,
  /// Render shadow maps for this light.  Default true.
  #[serde(default = "yes")]
  pub cast_shadows: bool,
  /// Shadow projection far plane for point lights, world units (0 = auto).
  pub shadow_far: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LightKindDef {
  Directional,
  Point,
  Spot,
}

/// Collider component: one Rapier body per node.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColliderDef {
  /// Body kind.  Default `dynamic`.
  pub body: Option<BodyKindDef>,
  /// Collision shape.  Default `box`.
  pub shape: Option<ShapeKindDef>,
  pub friction: Option<f32>,
  pub restitution: Option<f32>,
  pub gravity_scale: Option<f32>,
  pub linear_damping: Option<f32>,
  pub angular_damping: Option<f32>,
  /// Continuous collision detection for fast movers.
  pub ccd: Option<bool>,
  /// Explicit box half-size hint (default: the node's world scale).
  pub size: Option<Vec3>,
  /// Ball/capsule/cylinder radius (default: derived from world scale).
  pub radius: Option<f32>,
  /// Capsule/cylinder height (default: derived from world scale).
  pub height: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyKindDef {
  Static,
  #[default]
  Dynamic,
  Kinematic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShapeKindDef {
  #[default]
  Box,
  Ball,
  Sphere,
  Capsule,
  Cylinder,
}

/// An authoring node.  Children are nested in the `children` list.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeDef {
  pub name: String,
  /// Hidden nodes are skipped by rendering and physics.  Default true.
  #[serde(default = "yes")]
  pub visible: bool,
  #[serde(default)]
  pub transform: TransformDef,
  pub mesh: Option<MeshRefDef>,
  pub model: Option<ModelDef>,
  pub light: Option<LightDef>,
  pub collider: Option<ColliderDef>,
  #[serde(default)]
  pub children: Vec<NodeDef>,
}

fn yes() -> bool {
  true
}

/// Parse a scene from a RON string.
pub fn parse_str(source: &str) -> Result<SceneDocument> {
  // `IMPLICIT_SOME` lets scene authors write plain values (`exposure: 1.0`)
  // for `Option<T>` fields — the explicit `Some(...)`/`None` wrappers stay
  // available for the rare case where they are wanted.
  let parser = ron::Options::default()
    .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME);
  let document: SceneDocument =
    parser.from_str(source).map_err(|error| anyhow!("invalid scene: {error}"))?;
  if document.nodes.is_empty() {
    bail!("scene contains no nodes");
  }
  Ok(document)
}

/// Parse a scene file from disk.
pub fn parse_file(path: impl AsRef<Path>) -> Result<SceneDocument> {
  let path = path.as_ref();
  let source = std::fs::read_to_string(path)
    .with_context(|| format!("failed to read scene {}", path.display()))?;
  parse_str(&source).with_context(|| format!("failed to parse scene {}", path.display()))
}

#[cfg(test)]
mod tests {
  use super::*;

  const SAMPLE: &str = r#"
(
  name: "Cornell Box",

  scene: (exposure: 1.25, background: (0.0, 0.0, 0.0)),
  camera: (position: (0.0, 2.5, 2.3), target: (0.0, 2.4, 0.0), fov: 55.0),
  environment: (
    skybox: false,
    lighting: false,
    gravity: (0.0, -9.81, 0.0),
    shadows: true,
    shadow_resolution: 2048,
    cascade_fractions: [0.05, 0.2, 0.55, 1.0],
  ),

  materials: [
    (id: "white", albedo: (0.73, 0.73, 0.73, 1.0), roughness: 0.85),
  ],
  meshes: [ (id: "cube", primitive: "cube") ],

  nodes: [
    (name: "Root", children: [
      (name: "Floor", visible: true,
        transform: (position: (0.0, -0.05, 0.0), scale: (5.1, 0.1, 5.1)),
        mesh: (primitive: "cube", material: "white"),
        collider: (body: static)),
      (name: "Light",
        transform: (position: (0.0, 4.86, 0.75)),
        light: (kind: point, color: (1.0, 0.95, 0.88), intensity: 35.0)),
    ]),
  ],
)
"#;

  #[test]
  fn parses_nodes_components_and_values() {
    let document = parse_str(SAMPLE).unwrap();
    assert_eq!(document.name, "Cornell Box");
    assert_eq!(document.scene.exposure, Some(1.25));
    assert_eq!(document.scene.background, Some([0.0, 0.0, 0.0]));
    assert_eq!(
      document.camera.position,
      Some([0.0, 2.5, 2.3])
    );
    assert!(!document.environment.lighting);
    assert_eq!(document.environment.shadow_resolution, Some(2048));
    assert_eq!(
      document.environment.cascade_fractions,
      Some(vec![0.05, 0.2, 0.55, 1.0])
    );
    assert_eq!(document.materials.len(), 1);
    assert_eq!(document.meshes.len(), 1);
    assert_eq!(document.nodes.len(), 1);

    let root = &document.nodes[0];
    assert_eq!(root.name, "Root");
    assert_eq!(root.children.len(), 2);

    let floor = &root.children[0];
    assert_eq!(floor.name, "Floor");
    assert!(floor.visible);
    assert_eq!(
      floor.transform.scale,
      Some([5.1, 0.1, 5.1])
    );
    let mesh = floor.mesh.as_ref().unwrap();
    assert_eq!(mesh.material.as_deref(), Some("white"));
    assert_eq!(mesh.primitive.as_deref(), Some("cube"));
    assert_eq!(
      floor.collider.as_ref().and_then(|collider| collider.body),
      Some(BodyKindDef::Static)
    );

    let light = &root.children[1];
    let light_def = light.light.as_ref().unwrap();
    assert_eq!(light_def.kind, Some(LightKindDef::Point));
    assert_eq!(light_def.intensity, Some(35.0));
    assert!(light_def.cast_shadows);

    let material = document.material("white").unwrap();
    assert_eq!(material.roughness, Some(0.85));
    assert_eq!(material.albedo, Some([0.73, 0.73, 0.73, 1.0]));
  }

  #[test]
  fn defaults_are_applied() {
    let document = parse_str("(nodes: [(name: \"A\")])").unwrap();
    assert_eq!(document.name, "");
    assert_eq!(document.scene.exposure, None);
    assert!(document.nodes[0].visible);
    assert!(document.nodes[0].transform.scale.is_none());
    assert!(document.nodes[0].light.is_none());
  }

  #[test]
  fn rejects_unknown_fields() {
    let error = parse_str("(nodes: [(name: \"A\", colliders: [])])").unwrap_err();
    assert!(error.to_string().contains("Unexpected field"), "{error}");
  }

  #[test]
  fn rejects_missing_nodes() {
    let error = parse_str("(name: \"empty\")").unwrap_err();
    assert!(error.to_string().contains("no nodes"));
  }

  #[test]
  fn rejects_broken_ron() {
    assert!(parse_str("(nodes: [").is_err());
  }

  #[test]
  fn parses_the_shipped_scenes() {
    let scenes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/scenes");
    for name in ["cornell_box.ron", "cornell_physics.ron"] {
      let document =
        parse_file(scenes.join(name)).unwrap_or_else(|error| panic!("{name}: {error:#}"));
      assert!(!document.nodes.is_empty(), "{name} has no nodes");
      assert!(!document.environment.lighting, "{name}");

      let lights: Vec<_> = document
        .nodes
        .iter()
        .flat_map(|node| node.children.iter())
        .filter_map(|node| node.light.as_ref())
        .collect();
      assert_eq!(lights.len(), 1, "{name} should have exactly one light");
      assert_eq!(lights[0].kind, Some(LightKindDef::Point));
      assert!(lights[0].intensity.unwrap_or(0.0) > 0.0);
    }
  }
}
