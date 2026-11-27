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
//!
//! Every type also derives `Serialize`, so documents can be written back out
//! with [`save_str`]/[`save_file`] — this is how the vigil inspector saves
//! edited scenes.  Standalone material files (`.mat.ron`) use the separate
//! [`StandaloneMaterial`] struct, which carries the material fields without
//! the scene-internal `id`.

#![forbid(unsafe_code)]

use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

/// Top-level units: three floats.
pub type Vec3 = [f32; 3];

/// The full scene document; the outermost RON value of a scene file.
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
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
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSettings {
  /// Tone-mapping exposure (composite pass).
  pub exposure: Option<f32>,
  /// Clear colour of the HDR target.
  pub background: Option<Vec3>,
}

/// Initial camera (`camera:` block).  `position` and `target` are required
/// together; rotations come from `look_at`.
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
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
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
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
  /// Angular size of the directional (sun) light in degrees, driving the
  /// PCSS penumbra width (default 0.53 — the physical sun; larger values
  /// stylize toward soft area lighting).
  pub shadow_sun_angle: Option<f32>,
  /// Largest PCSS filter radius in world units (default 1.0).  Also the
  /// blocker-search radius: occluders farther than this cannot affect the
  /// receiver's penumbra.
  pub shadow_penumbra_max: Option<f32>,
  /// Default angular size for punctual (point/spot) light emitters in
  /// degrees, driving their PCSS penumbra (default 5.0).  Individual lights
  /// override via `shadow_angular_size`.
  pub shadow_light_angle: Option<f32>,
  /// Default upper bound of the punctual PCSS penumbra radius in world
  /// units (default 1.0).  Individual lights override via
  /// `shadow_penumbra_max`.
  pub shadow_light_penumbra_max: Option<f32>,
}

/// A material resource.
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AlphaModeDef {
  Opaque,
  Mask,
  Blend,
}

/// A mesh resource.
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeshDef {
  pub id: String,
  /// Procedural primitive name: `cube`, `plane`, `sphere` (alias `ball`),
  /// `cylinder`, `capsule`, `cone` or `torus`.  Default `cube`.
  pub primitive: Option<String>,
}

/// Per-node transform.  All fields optional; missing means identity.
#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize, Serialize)]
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
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeshRefDef {
  /// Either a procedural primitive or the id of a top-level `meshes` entry.
  pub primitive: Option<String>,
  /// Id of a material resource.
  pub material: Option<String>,
  /// Whether this mesh casts shadows (Godot's `cast_shadow` equivalent).
  /// Default true.  Lights that sit inside their own emitter mesh — a lamp
  /// panel, a tube — must set this to false on the emitter, or every shadow
  /// ray hits the emitter itself.
  pub cast_shadows: Option<bool>,
}

/// glTF model import into the node's children.
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDef {
  /// glTF/GLB path, relative to the assets directory.
  pub path: String,
}

/// Light component: kind plus the parameters each kind uses.
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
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
  /// Angular size of this light's emitter in degrees, driving the PCSS
  /// penumbra width.  `None` = the scene default (`shadow_light_angle`).
  pub shadow_angular_size: Option<f32>,
  /// Upper bound of this light's PCSS penumbra radius in world units.
  /// `None` = the scene default (`shadow_light_penumbra_max`).
  pub shadow_penumbra_max: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LightKindDef {
  Directional,
  Point,
  Spot,
}

/// Collider component: one Rapier body per node.
#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyKindDef {
  Static,
  #[default]
  Dynamic,
  Kinematic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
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
#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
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

/// The RON options shared by parsing and saving.  `IMPLICIT_SOME` lets scene
/// authors write plain values (`exposure: 1.0`) for `Option<T>` fields; using
/// the same extension when serializing keeps saved scenes in that style
/// instead of wrapping every value in `Some(...)`.
fn ron_options() -> ron::Options {
  ron::Options::default().with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
}

/// Parse a scene from a RON string.
pub fn parse_str(source: &str) -> Result<SceneDocument> {
  let document: SceneDocument = ron_options()
    .from_str(source)
    .map_err(|error| anyhow!("invalid scene: {error}"))?;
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

/// Serialize a scene to a pretty RON string.
pub fn save_str(document: &SceneDocument) -> Result<String> {
  ron_options()
    .to_string_pretty(document, ron::ser::PrettyConfig::default())
    .map_err(|error| anyhow!("failed to serialize scene: {error}"))
}

/// Write a scene document to disk as pretty RON.
pub fn save_file(document: &SceneDocument, path: impl AsRef<Path>) -> Result<()> {
  let path = path.as_ref();
  let source = save_str(document)?;
  std::fs::write(path, source).with_context(|| format!("failed to write scene {}", path.display()))
}

// ---------------------------------------------------------------------------
// Standalone material files (`.mat.ron`)
// ---------------------------------------------------------------------------

/// A material as stored in a standalone `.mat.ron` file.
///
/// This mirrors the fields of [`MaterialDef`] minus the required resource
/// `id`: standalone files take their id from the file name (`bricks.mat.ron`
/// means id `bricks`), so flattening `MaterialDef` — whose `id` is required —
/// would not work.  The field list must stay in sync with [`MaterialDef`].
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StandaloneMaterial {
  /// Optional explicit resource id; usually omitted because the file name
  /// carries it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub id: Option<String>,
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

impl From<&MaterialDef> for StandaloneMaterial {
  fn from(def: &MaterialDef) -> Self {
    Self {
      id: None,
      shader: def.shader.clone(),
      albedo: def.albedo,
      albedo_map: def.albedo_map.clone(),
      normal_map: def.normal_map.clone(),
      metallic_roughness_map: def.metallic_roughness_map.clone(),
      ao_map: def.ao_map.clone(),
      emissive_map: def.emissive_map.clone(),
      emissive: def.emissive,
      emissive_power: def.emissive_power,
      roughness: def.roughness,
      metallic: def.metallic,
      normal_scale: def.normal_scale,
      transmission: def.transmission,
      clearcoat: def.clearcoat,
      clearcoat_roughness: def.clearcoat_roughness,
      double_sided: def.double_sided,
      alpha_cutoff: def.alpha_cutoff,
      alpha: def.alpha,
    }
  }
}

impl From<StandaloneMaterial> for MaterialDef {
  fn from(material: StandaloneMaterial) -> Self {
    material.with_id(String::new())
  }
}

impl StandaloneMaterial {
  /// Convert into a [`MaterialDef`] with an explicit resource id.
  pub fn with_id(self, id: impl Into<String>) -> MaterialDef {
    MaterialDef {
      id: id.into(),
      shader: self.shader,
      albedo: self.albedo,
      albedo_map: self.albedo_map,
      normal_map: self.normal_map,
      metallic_roughness_map: self.metallic_roughness_map,
      ao_map: self.ao_map,
      emissive_map: self.emissive_map,
      emissive: self.emissive,
      emissive_power: self.emissive_power,
      roughness: self.roughness,
      metallic: self.metallic,
      normal_scale: self.normal_scale,
      transmission: self.transmission,
      clearcoat: self.clearcoat,
      clearcoat_roughness: self.clearcoat_roughness,
      double_sided: self.double_sided,
      alpha_cutoff: self.alpha_cutoff,
      alpha: self.alpha,
    }
  }
}

/// Parse a standalone material from a RON string.
pub fn parse_material_str(source: &str) -> Result<StandaloneMaterial> {
  ron_options()
    .from_str(source)
    .map_err(|error| anyhow!("invalid material: {error}"))
}

/// Parse a standalone material file.  The resource id comes from the file
/// name (`bricks.mat.ron` means id `bricks`) unless the file sets one
/// explicitly.
pub fn parse_material_file(path: impl AsRef<Path>) -> Result<MaterialDef> {
  let path = path.as_ref();
  let source = std::fs::read_to_string(path)
    .with_context(|| format!("failed to read material {}", path.display()))?;
  parse_material_str(&source)
    .with_context(|| format!("failed to parse material {}", path.display()))
    .map(|mut material| {
      let id = material
        .id
        .take()
        .unwrap_or_else(|| material_id_from_path(path));
      material.with_id(id)
    })
}

/// Serialize a standalone material to a pretty RON string.
pub fn save_material_str(material: &StandaloneMaterial) -> Result<String> {
  ron_options()
    .to_string_pretty(material, ron::ser::PrettyConfig::default())
    .map_err(|error| anyhow!("failed to serialize material: {error}"))
}

/// Write a material to disk as a standalone pretty-RON file.  By convention
/// the path ends in `.mat.ron`; the material's `id` is not written because
/// the file name carries it (see [`parse_material_file`]).
pub fn save_material_file(path: impl AsRef<Path>, material: &MaterialDef) -> Result<()> {
  let path = path.as_ref();
  let source = save_material_str(&StandaloneMaterial::from(material))?;
  std::fs::write(path, source)
    .with_context(|| format!("failed to write material {}", path.display()))
}

/// Derive a material id from a file name: the stem with the conventional
/// `.mat` part of the `.mat.ron` double extension removed.
fn material_id_from_path(path: &Path) -> String {
  let stem = path
    .file_stem()
    .and_then(|stem| stem.to_str())
    .unwrap_or("material");
  let stem = stem.strip_suffix(".mat").unwrap_or(stem);
  if stem.is_empty() {
    "material".to_string()
  } else {
    stem.to_string()
  }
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
    assert_eq!(document.camera.position, Some([0.0, 2.5, 2.3]));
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
    assert_eq!(floor.transform.scale, Some([5.1, 0.1, 5.1]));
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

  #[test]
  fn round_trips_the_shipped_scenes() {
    let scenes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/scenes");
    for name in ["cornell_box.ron", "cornell_physics.ron"] {
      let document = parse_file(scenes.join(name)).unwrap();
      let serialized = save_str(&document).unwrap();
      let reparsed = parse_str(&serialized).unwrap();
      assert_eq!(
        document, reparsed,
        "{name} did not survive a save/load cycle"
      );
    }
  }

  #[test]
  fn round_trips_a_full_synthetic_document() {
    let document = SceneDocument {
      name: "Full".to_string(),
      scene: SceneSettings {
        exposure: Some(1.5),
        background: Some([0.1, 0.2, 0.3]),
      },
      camera: CameraDef {
        position: Some([1.0, 2.0, 3.0]),
        target: Some([0.0, 1.0, 0.0]),
        up: Some([0.0, 1.0, 0.0]),
        fov: Some(55.0),
        near: Some(0.05),
        far: Some(120.0),
      },
      environment: EnvironmentDef {
        skybox: true,
        lighting: true,
        ibl: Some(0.75),
        ambient: Some([0.02, 0.02, 0.03]),
        gravity: Some([0.0, -13.0, 0.0]),
        shadows: Some(true),
        shadow_resolution: Some(4096),
        shadow_spot_resolution: Some(512),
        shadow_point_resolution: Some(256),
        shadow_near: Some(0.1),
        cascade_fractions: Some(vec![0.1, 0.4, 0.8, 1.0]),
        shadow_sun_angle: Some(1.0),
        shadow_penumbra_max: Some(0.8),
        shadow_light_angle: Some(6.0),
        shadow_light_penumbra_max: Some(1.2),
      },
      materials: vec![MaterialDef {
        id: "glass".to_string(),
        shader: Some("pbr".to_string()),
        albedo: Some([0.9, 0.8, 0.7, 0.6]),
        albedo_map: Some("textures/albedo.png".to_string()),
        normal_map: Some("textures/normal.png".to_string()),
        metallic_roughness_map: Some("textures/mr.png".to_string()),
        ao_map: Some("textures/ao.png".to_string()),
        emissive_map: Some("textures/emissive.png".to_string()),
        emissive: Some([0.1, 0.2, 0.3]),
        emissive_power: Some(2.5),
        roughness: Some(0.25),
        metallic: Some(0.75),
        normal_scale: Some(1.5),
        transmission: Some(0.5),
        clearcoat: Some(0.4),
        clearcoat_roughness: Some(0.2),
        double_sided: Some(true),
        alpha_cutoff: Some(0.4),
        alpha: Some(AlphaModeDef::Mask),
      }],
      meshes: vec![MeshDef {
        id: "cube".to_string(),
        primitive: Some("cube".to_string()),
      }],
      nodes: vec![NodeDef {
        name: "Root".to_string(),
        visible: false,
        transform: TransformDef {
          position: Some([1.0, 2.0, 3.0]),
          rotation: Some([10.0, 20.0, 30.0]),
          scale: Some([2.0, 2.0, 2.0]),
          angular_velocity: Some([0.0, 45.0, 0.0]),
        },
        mesh: Some(MeshRefDef {
          primitive: Some("cube".to_string()),
          material: Some("glass".to_string()),
          cast_shadows: Some(true),
        }),
        model: Some(ModelDef {
          path: "models/helmet.glb".to_string(),
        }),
        light: Some(LightDef {
          kind: Some(LightKindDef::Spot),
          color: Some([1.0, 0.9, 0.8]),
          intensity: Some(25.0),
          range: Some(12.0),
          inner: Some(15.0),
          outer: Some(35.0),
          cast_shadows: false,
          shadow_far: Some(30.0),
          shadow_angular_size: Some(2.0),
          shadow_penumbra_max: Some(0.5),
        }),
        collider: Some(ColliderDef {
          body: Some(BodyKindDef::Kinematic),
          shape: Some(ShapeKindDef::Capsule),
          friction: Some(0.6),
          restitution: Some(0.3),
          gravity_scale: Some(0.5),
          linear_damping: Some(0.1),
          angular_damping: Some(0.2),
          ccd: Some(true),
          size: Some([0.5, 1.0, 0.5]),
          radius: Some(0.25),
          height: Some(1.0),
        }),
        children: vec![NodeDef {
          name: "Child".to_string(),
          visible: true,
          transform: TransformDef::default(),
          mesh: None,
          model: None,
          light: None,
          collider: None,
          children: Vec::new(),
        }],
      }],
    };

    let serialized = save_str(&document).unwrap();
    let reparsed = parse_str(&serialized).unwrap();
    assert_eq!(document, reparsed);
  }

  #[test]
  fn round_trips_a_standalone_material() {
    let material = StandaloneMaterial {
      id: None,
      shader: Some("pbr".to_string()),
      albedo: Some([0.8, 0.6, 0.4, 1.0]),
      roughness: Some(0.3),
      metallic: Some(0.9),
      emissive: Some([0.2, 0.1, 0.0]),
      emissive_power: Some(3.0),
      alpha: Some(AlphaModeDef::Blend),
      ..StandaloneMaterial::default()
    };

    let serialized = save_material_str(&material).unwrap();
    let reparsed = parse_material_str(&serialized).unwrap();
    assert_eq!(reparsed.shader, material.shader);
    assert_eq!(reparsed.albedo, material.albedo);
    assert_eq!(reparsed.roughness, material.roughness);
    assert_eq!(reparsed.metallic, material.metallic);
    assert_eq!(reparsed.emissive_power, material.emissive_power);
    assert_eq!(reparsed.alpha, material.alpha);

    // The explicit id round-trips and the conversions keep it / drop it.
    let explicit = StandaloneMaterial {
      id: Some("steel".to_string()),
      ..material
    };
    let explicit = parse_material_str(&save_material_str(&explicit).unwrap()).unwrap();
    assert_eq!(explicit.id.as_deref(), Some("steel"));
    let converted = explicit.with_id("steel");
    assert_eq!(converted.id, "steel");
    assert_eq!(StandaloneMaterial::from(&converted).id, None);
  }

  #[test]
  fn material_files_take_their_id_from_the_file_name() {
    let mut path = std::env::temp_dir();
    let stem = format!("tabula-test-{}", std::process::id());
    path.push(format!("{stem}.mat.ron"));

    let material = MaterialDef {
      id: "ignored-on-save".to_string(),
      albedo: Some([1.0, 0.0, 0.0, 1.0]),
      alpha: Some(AlphaModeDef::Mask),
      ..MaterialDef::default()
    };
    save_material_file(&path, &material).unwrap();

    let loaded = parse_material_file(&path).unwrap();
    assert_eq!(loaded.id, stem);
    assert_eq!(loaded.albedo, material.albedo);
    assert_eq!(loaded.alpha, material.alpha);
    std::fs::remove_file(&path).ok();
  }

  #[test]
  fn material_ids_fall_back_to_the_stem_without_mat() {
    assert_eq!(material_id_from_path(Path::new("bricks.mat.ron")), "bricks");
    assert_eq!(material_id_from_path(Path::new("bricks.ron")), "bricks");
    assert_eq!(material_id_from_path(Path::new("bricks")), "bricks");
  }
}
