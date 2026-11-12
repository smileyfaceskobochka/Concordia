# tabula

`crates/tabula/src/lib.rs` — the Concordia scene format. Scenes are RON (Rust Object Notation) documents deserialized with `serde` into the typed structs in this crate, and serialized back out with the same structs. The crate has no GPU or scene-graph knowledge; `nucleus` bridges the typed IR to `memoria`/`scaena`/`physica`, and `vigil` writes documents straight from the inspector.

## The RON scene format

A scene file is a single `SceneDocument` value (the outer struct name is omitted, as is conventional for RON documents). Nodes form a tree via a `children` list; each node carries optional component structs (`transform`, `mesh`, `model`, `collider`, `light`) that become ECS components when the engine loads it.

```ron
(
  name: "Cornell Box",

  scene: (exposure: 1.25),
  camera: (position: (0.0, 2.5, 2.3), target: (0.0, 2.4, 0.0), fov: 55.0),
  environment: (
    skybox: false,
    lighting: false,
    // Shadow configuration is authored here, not hard-coded in the engine:
    shadows: true,
    shadow_resolution: 2048,
    cascade_fractions: [0.05, 0.2, 0.55, 1.0],
  ),

  materials: [
    (id: "white", shader: "pbr", albedo: (0.73, 0.73, 0.73, 1.0), roughness: 0.85),
  ],
  meshes: [ (id: "cube", primitive: "cube") ],

  nodes: [
    (name: "Root", children: [
      (name: "Floor",
        transform: (position: (0.0, -0.05, 0.0), scale: (5.1, 0.1, 5.1)),
        mesh: (primitive: "cube", material: "white")),
    ]),
  ],
)
```

Syntax facts:

- The parser enables RON's `IMPLICIT_SOME` extension, so an `Option<T>` field is filled by a plain value (`exposure: 1.0`); `None` can still be written explicitly.
- Vectors/colours are RON tuples: `(x, y, z)` maps to `[f32; 3]`, `(r, g, b, a)` to `[f32; 4]`. Variable-length lists (`cascade_fractions`) use square brackets `[a, b, c]`.
- Bare identifiers work for enums: `body: static`, `kind: point`, `alpha: blend`.
- Every struct uses `#[serde(deny_unknown_fields)]`, so a typo (`colliders:` instead of `collider:`) fails the load with the offending field name instead of silently falling back.
- `//` and `/* */` comments are RON's own.
- A scene with an empty `nodes` list is an error.

## Typed IR

Every struct below is `Deserialize + Serialize + Debug + PartialEq` (and `deny_unknown_fields`). Field defaults mirror the engine's semantics; `Option<T>` fields are only applied when present.

```rust
pub type Vec3 = [f32; 3];

pub struct SceneDocument {
  pub name: String,                 // default ""
  pub scene: SceneSettings,         // exposure: Option<f32>, background: Option<Vec3>
  pub camera: CameraDef,            // position/target/up: Option<Vec3>, fov/near/far: Option<f32>
  pub environment: EnvironmentDef,  // see below
  pub materials: Vec<MaterialDef>,  // { id, shader?, albedo?, *_map?, roughness?, metallic?,
                                    //   emissive?, emissive_power?, normal_scale?, transmission?,
                                    //   clearcoat?, clearcoat_roughness?, double_sided?,
                                    //   alpha_cutoff?, alpha: Option<AlphaModeDef> }
  pub meshes: Vec<MeshDef>,         // { id, primitive? }
  pub nodes: Vec<NodeDef>,
}

pub struct EnvironmentDef {
  pub skybox: bool,                    // display-only HDRI sky
  pub lighting: bool,                  // HDRI contributes diffuse (SH9) + specular (mip) light
  pub ibl: Option<f32>,                // specular IBL scale (default 1.0 when lighting)
  pub ambient: Option<Vec3>,           // flat ambient fill override
  pub gravity: Option<Vec3>,           // default (0, -9.81, 0)
  // Scene-driven shadow configuration (no engine-side constants):
  pub shadows: Option<bool>,           // default false
  pub shadow_resolution: Option<u32>,  // directional cascade atlas (default 2048)
  pub shadow_spot_resolution: Option<u32>,  // default 1024
  pub shadow_point_resolution: Option<u32>, // default 1024
  pub shadow_near: Option<f32>,        // default 0.05
  pub cascade_fractions: Option<Vec<f32>>,  // default [0.05, 0.2, 0.55, 1.0]
}

pub struct TransformDef { position/rotation/scale/angular_velocity: Option<Vec3> }  // degrees
pub struct NodeDef {
  pub name: String,
  pub visible: bool,                    // default true
  pub transform: TransformDef,
  pub mesh: Option<MeshRefDef>,         // { primitive?, material? }
  pub model: Option<ModelDef>,          // { path } -> glTF import under the node
  pub light: Option<LightDef>,          // { kind?, color?, intensity?, range?, inner?, outer?,
                                        //   cast_shadows: bool (default true), shadow_far? }
  pub collider: Option<ColliderDef>,    // { body?, shape?, friction?, restitution?, ... }
  pub children: Vec<NodeDef>,
}

pub enum LightKindDef  { Directional, Point, Spot }
pub enum AlphaModeDef  { Opaque, Mask, Blend }
pub enum BodyKindDef   { Static, Dynamic, Kinematic }  // default Dynamic
pub enum ShapeKindDef  { Box, Ball, Sphere, Capsule, Cylinder }  // default Box

pub fn parse_str(source: &str) -> Result<SceneDocument>;
pub fn parse_file(path: impl AsRef<Path>) -> Result<SceneDocument>;
pub fn save_str(document: &SceneDocument) -> Result<String>;
pub fn save_file(document: &SceneDocument, path: impl AsRef<Path>) -> Result<()>;
```

`SceneDocument::material(id)` / `mesh(id)` look up resources by id.

## Saving

`save_str` serializes with `ron::ser::to_string_pretty` through the same `ron::Options` used for parsing (the `IMPLICIT_SOME` extension applies in both directions, so `Some` values are written as plain values and `None` stays explicit). A parse → save → parse cycle is value-identical; this is asserted by tests against both shipped scenes and a synthetic document with every field set.

## Standalone material files

`.mat.ron` files are saved independently of a scene. Because `MaterialDef` requires its scene-internal `id`, a separate struct holds the material fields for files:

```rust
pub struct StandaloneMaterial {  // Deserialize + Serialize + Debug + Default, deny_unknown_fields
  pub id: Option<String>,        // written only when set; usually the file name carries it
  // ... the same fields as MaterialDef minus the required id
}

pub fn parse_material_str(source: &str) -> Result<StandaloneMaterial>;
pub fn parse_material_file(path: impl AsRef<Path>) -> Result<MaterialDef>; // id from file name unless the file sets one
pub fn save_material_str(material: &StandaloneMaterial) -> Result<String>;
pub fn save_material_file(path: impl AsRef<Path>, material: &MaterialDef) -> Result<()>; // drops the id

impl From<&MaterialDef> for StandaloneMaterial;
impl From<StandaloneMaterial> for MaterialDef;          // id falls back to ""
impl StandaloneMaterial { pub fn with_id(self, id: impl Into<String>) -> MaterialDef; }
```

The id is derived from the file name: the stem with a trailing `.mat` removed (`bricks.mat.ron` means id `bricks`; a plain `bricks.ron` also works). By convention the path ends in `.mat.ron`, but it is not enforced. `MaterialDef` itself is unchanged.

## History

Originally a hand-written `key = value` block parser (`.cscn` v4) with a dynamic `Props`/`Value` IR and typed accessors (`str`/`f32`/`bool`/`vec3`/`color`). It was replaced by RON + serde derive: the dynamic property bag became compile-time-checked structs, every component field became self-documenting, and unknown-key typos became hard errors instead of silent defaults.

## Tests

Eleven unit tests in `crates/tabula/src/lib.rs`: full document parsing (typed values, components, light/collider defs), defaults for omitted fields, unknown-field rejection, broken-RON rejection, missing-nodes rejection, one that parses **both shipped scenes** (`assets/scenes/cornell_box.ron`, `cornell_physics.ron`), asserting exactly one positive point light each so the format and the assets cannot drift apart silently — plus three serialization round-trips (`round_trips_the_shipped_scenes`, `round_trips_a_full_synthetic_document`, `round_trips_a_standalone_material`) and two standalone-material file tests (id from the file name, stem fallback).

## Interactions

- `serde`/`ron` — deserialization and serialization; scenes and standalone materials are written back with `ron::ser::to_string_pretty`.
- `nucleus` — `setup_scene_from_file` maps the typed document into materials (`memoria`), nodes (`scaena`) and colliders (`physica`), and stores the `environment` shadow fields in its `ShadowConfig`.
- `vigil` — serializes the runtime scene graph into a `SceneDocument` and saves it with `save_file`; single materials go out through `save_material_file`.

## Constraints

- `#![forbid(unsafe_code)]`; no I/O beyond `parse_file`'s `read_to_string`; the crate no longer depends on `basis`.
