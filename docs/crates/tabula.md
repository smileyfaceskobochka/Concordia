# tabula

`crates/tabula/src/lib.rs` — the Concordia scene format. Scenes are RON (Rust Object Notation) documents deserialized with `serde` into the typed structs in this crate. It is a pure parser with no GPU or scene-graph knowledge; `nucleus` bridges the typed IR to `memoria`/`scaena`/`physica`.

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

Every struct below is `Deserialize + Debug` (and `deny_unknown_fields`). Field defaults mirror the engine's semantics; `Option<T>` fields are only applied when present.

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
```

`SceneDocument::material(id)` / `mesh(id)` look up resources by id.

## History

Originally a hand-written `key = value` block parser (`.cscn` v4) with a dynamic `Props`/`Value` IR and typed accessors (`str`/`f32`/`bool`/`vec3`/`color`). It was replaced by RON + serde derive: the dynamic property bag became compile-time-checked structs, every component field became self-documenting, and unknown-key typos became hard errors instead of silent defaults.

## Tests

Six unit tests in `crates/tabula/src/lib.rs`: full document parsing (typed values, components, light/collider defs), defaults for omitted fields, unknown-field rejection, broken-RON rejection, missing-nodes rejection — and one that parses **both shipped scenes** (`assets/scenes/cornell_box.ron`, `cornell_physics.ron`), asserting exactly one positive point light each, so the format and the assets cannot drift apart silently.

## Interactions

- `serde`/`ron` — deserialization only; no serialization yet (a `Serialize` derive is an easy add for editor round-trips).
- `nucleus` — `setup_scene_from_file` maps the typed document into materials (`memoria`), nodes (`scaena`) and colliders (`physica`), and stores the `environment` shadow fields in its `ShadowConfig`.

## Constraints

- `#![forbid(unsafe_code)]`; no I/O beyond `parse_file`'s `read_to_string`; the crate no longer depends on `basis`.
