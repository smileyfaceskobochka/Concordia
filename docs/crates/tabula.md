# tabula

`crates/tabula/src/lib.rs` (855 lines) — the Concordia scene and material format. Scenes are [RON](https://github.com/ron-rs/ron) documents deserialized with `serde` into the typed structs in this crate, and serialized back out through the same structs. The crate depends only on `anyhow`, `ron` and `serde`: it has no GPU, scene-graph or physics knowledge. `nucleus` maps the typed IR onto `memoria`/`scaena`/`physica`, and `vigil` writes documents straight from the inspector.

## The RON scene format

A scene file is a single `SceneDocument` value (the outer struct name is omitted, as is conventional for RON). Nodes form a tree through `children`; each node carries optional component structs (`transform`, `mesh`, `model`, `light`, `collider`) that become runtime data when the engine loads it.

```ron
(
  name: "Cornell Box",

  scene: (exposure: 1.25, background: (0.0, 0.0, 0.0)),
  camera: (position: (0.0, 2.5, 2.3), target: (0.0, 2.4, 0.0), fov: 55.0),
  environment: (
    skybox: false,
    lighting: false,
    // Shadow configuration is authored here, not hard-coded in the engine:
    shadows: true,
    shadow_resolution: 2048,
    shadow_spot_resolution: 1024,
    shadow_point_resolution: 1024,
    shadow_near: 0.05,
    cascade_fractions: [0.05, 0.2, 0.55, 1.0],
  ),

  materials: [
    (id: "white", shader: "pbr", albedo: (0.73, 0.73, 0.73, 1.0), roughness: 0.85),
    (id: "lamp", emissive: (1.0, 0.9, 0.7), emissive_power: 8.0, double_sided: true),
  ],
  meshes: [ (id: "cube", primitive: "cube") ],

  nodes: [
    (name: "Root", children: [
      (name: "Floor",
        transform: (position: (0.0, -0.05, 0.0), scale: (5.1, 0.1, 5.1)),
        mesh: (primitive: "cube", material: "white"),
        collider: (body: static)),
      (name: "Lamp",
        transform: (position: (0.0, 4.86, 0.75)),
        mesh: (primitive: "cube", material: "lamp", cast_shadows: false),
        light: (kind: point, color: (1.0, 0.95, 0.88), intensity: 35.0, shadow_far: 12.0)),
    ]),
  ],
)
```

Syntax facts:

- Parsing and saving share one `ron::Options` with the `IMPLICIT_SOME` extension, so an `Option<T>` field is filled by a plain value (`exposure: 1.0`) and saved the same way instead of being wrapped in `Some(...)`. `None` is still written explicitly.
- Vectors/colours are RON tuples: `(x, y, z)` maps to `[f32; 3]`, `(r, g, b, a)` to `[f32; 4]`. Variable-length lists (`cascade_fractions`) use brackets `[a, b, c]`.
- Bare lowercase identifiers work for enums (`kind: point`, `body: static`, `alpha: blend`, `shape: capsule`); every enum uses `#[serde(rename_all = "lowercase")]`.
- Every document/node/component struct is `#[serde(deny_unknown_fields)]`, so a typo (`colliders:` instead of `collider:`) fails with the offending field name instead of silently falling back.
- `//` and `/* */` comments are RON's own.
- A scene whose `nodes` list is empty is rejected at parse time with `scene contains no nodes`.

## Typed IR

Every struct derives `Debug + Default + PartialEq + Deserialize + Serialize` (`TransformDef` is additionally `Clone + Copy`, `ColliderDef` is `Clone`). Absent `Option<T>` fields deserialize as `None` and are written back as explicit `None`; there are no `skip_serializing_if` attributes on document structs.

```rust
pub type Vec3 = [f32; 3];

pub struct SceneDocument {
  pub name: String,                        // default ""
  pub scene: SceneSettings,                // exposure: Option<f32>, background: Option<Vec3>
  pub camera: CameraDef,
  pub environment: EnvironmentDef,
  pub materials: Vec<MaterialDef>,
  pub meshes: Vec<MeshDef>,
  pub nodes: Vec<NodeDef>,                 // at least one root node
}

pub struct SceneSettings {
  pub exposure: Option<f32>,               // tone-mapping exposure (composite pass)
  pub background: Option<Vec3>,            // clear colour of the HDR target
}

pub struct CameraDef {                     // all optional
  pub position: Option<Vec3>,
  pub target: Option<Vec3>,
  pub up: Option<Vec3>,
  pub fov: Option<f32>,                    // vertical, degrees
  pub near: Option<f32>,
  pub far: Option<f32>,
}

pub struct EnvironmentDef {
  pub skybox: bool,                        // #[serde(default)]; display-only HDRI sky
  pub lighting: bool,                      // HDRI contributes diffuse (SH9) + specular (mip)
  pub ibl: Option<f32>,                    // specular IBL scale
  pub ambient: Option<Vec3>,               // flat ambient fill override
  pub gravity: Option<Vec3>,
  pub shadows: Option<bool>,
  pub shadow_resolution: Option<u32>,      // directional cascade atlas
  pub shadow_spot_resolution: Option<u32>,
  pub shadow_point_resolution: Option<u32>,
  pub shadow_near: Option<f32>,
  pub cascade_fractions: Option<Vec<f32>>, // camera-depth fractions, near -> far
}

pub struct MaterialDef {
  pub id: String,
  pub shader: Option<String>,               // "pbr" | "unlit" (default "pbr")
  pub albedo: Option<[f32; 4]>,
  pub albedo_map: Option<String>,
  pub normal_map: Option<String>,
  pub metallic_roughness_map: Option<String>,
  pub ao_map: Option<String>,
  pub emissive_map: Option<String>,
  pub emissive: Option<Vec3>,
  pub emissive_power: Option<f32>,
  pub roughness: Option<f32>,
  pub metallic: Option<f32>,
  pub normal_scale: Option<f32>,
  pub transmission: Option<f32>,
  pub clearcoat: Option<f32>,
  pub clearcoat_roughness: Option<f32>,
  pub double_sided: Option<bool>,
  pub alpha_cutoff: Option<f32>,
  pub alpha: Option<AlphaModeDef>,
}

pub struct MeshDef {
  pub id: String,
  pub primitive: Option<String>,            // cube, plane, sphere (alias ball),
                                            // cylinder, capsule, cone, torus
}

pub struct TransformDef {
  pub position: Option<Vec3>,               // local, under the parent's transform
  pub rotation: Option<Vec3>,               // Euler degrees, (pitch, yaw, roll)
  pub scale: Option<Vec3>,
  pub angular_velocity: Option<Vec3>,       // degrees per second
}

pub struct MeshRefDef {
  pub primitive: Option<String>,            // primitive name or a `meshes` id
  pub material: Option<String>,             // id of a material resource
  pub cast_shadows: Option<bool>,           // #[serde(default = "yes")] -> true
}

pub struct ModelDef { pub path: String }    // glTF/GLB, relative to assets

pub struct LightDef {
  pub kind: Option<LightKindDef>,           // default point
  pub color: Option<Vec3>,                  // default white
  pub intensity: Option<f32>,
  pub range: Option<f32>,                   // point/spot cutoff, 0 = infinite
  pub inner: Option<f32>,                   // spot inner half-angle, degrees
  pub outer: Option<f32>,                   // spot outer half-angle, degrees
  #[serde(default = "yes")]
  pub cast_shadows: bool,                   // default true
  pub shadow_far: Option<f32>,              // point/spot shadow far plane, 0 = auto
}

pub struct ColliderDef {
  pub body: Option<BodyKindDef>,            // default dynamic
  pub shape: Option<ShapeKindDef>,          // default box
  pub friction: Option<f32>,
  pub restitution: Option<f32>,
  pub gravity_scale: Option<f32>,
  pub linear_damping: Option<f32>,
  pub angular_damping: Option<f32>,
  pub ccd: Option<bool>,
  pub size: Option<Vec3>,                   // explicit box size hint
  pub radius: Option<f32>,                  // ball/capsule/cylinder
  pub height: Option<f32>,                  // capsule/cylinder
}

pub struct NodeDef {
  pub name: String,
  #[serde(default = "yes")]
  pub visible: bool,                        // default true
  pub transform: TransformDef,              // #[serde(default)]
  pub mesh: Option<MeshRefDef>,
  pub model: Option<ModelDef>,              // glTF import under the node
  pub light: Option<LightDef>,
  pub collider: Option<ColliderDef>,
  pub children: Vec<NodeDef>,               // #[serde(default)]
}

pub enum AlphaModeDef  { Opaque, Mask, Blend }
pub enum LightKindDef  { Directional, Point, Spot }
pub enum BodyKindDef   { Static, Dynamic, Kinematic }        // Default::Dynamic
pub enum ShapeKindDef  { Box, Ball, Sphere, Capsule, Cylinder } // Default::Box
```

`SceneDocument::material(id)` and `SceneDocument::mesh(id)` look resources up by id.

`MeshRefDef.primitive` is resolved by `nucleus` in two steps: if it names a top-level `meshes` entry that entry's `primitive` is used, otherwise the string is treated as a primitive name directly. `ball` is an alias for `sphere`, matching the collider shape names.

## Engine-side defaults

`tabula` only types the data; the numbers below are what `nucleus` applies when the field is absent (they are not constants in this crate).

| Field | Fallback |
| --- | --- |
| `scene.exposure` | engine's current exposure (only overridden when present) |
| `scene.background` | `(0, 0, 0)` |
| `camera.position` | fixed default view at `(0, 2.5, 2.5)` looking at `(0, 2.0, 0)` |
| `camera.target` / `camera.up` | `(0, 0, 0)` / `(0, 1, 0)` |
| `camera.fov` / `near` / `far` | `45.0` / `0.1` / `100.0` |
| `environment.gravity` | `(0, -9.81, 0)` |
| `environment.shadows` | `false` |
| `environment.shadow_resolution` | `2048` |
| `environment.shadow_spot_resolution` | `1024` |
| `environment.shadow_point_resolution` | `1024` |
| `environment.shadow_near` | `0.05` |
| `environment.cascade_fractions` | `[0.05, 0.2, 0.55, 1.0]` |
| `environment.ibl` | `1.0` when `lighting`, otherwise the IBL scale is forced to `0.0` |
| `environment.ambient` | `(0, 0, 0)`; a non-zero ambient is only honoured when `lighting` is true |
| `light.kind` / `color` / `intensity` | `point` / white / `1.0` |
| `light.inner` / `outer` (spot) | `15.0` / `30.0` degrees half-angles |
| `light.cast_shadows` / `shadow_far` | `true` / `0.0` (point/spot shadows fall back to `range`, then 20 m) |
| `mesh.primitive` / `material` absent | `cube` / no material (node stays unrendered) |
| `mesh.cast_shadows` | `true` |
| `collider.body` / `shape` | `dynamic` / `box` |
| `collider.friction` / `restitution` | `0.7` / `0.1` |
| `collider.gravity_scale` / damping | `1.0` / `0.0` linear, `0.05` angular |
| `collider.ccd` | `false` |
| collider sizing | box half extents `size * 0.5` (or world `scale * 0.5`); ball radius `max(scale) * 0.5`; capsule radius `min(scale.x, scale.z) * 0.5`, height `scale.y`; cylinder half height `height * 0.5` |

`transform.rotation` and `transform.angular_velocity` are authored in degrees and converted to radians by the loader; positions and scales are used as written.

## Parsing and saving

```rust
pub fn parse_str(source: &str) -> Result<SceneDocument>;
pub fn parse_file(path: impl AsRef<Path>) -> Result<SceneDocument>;
pub fn save_str(document: &SceneDocument) -> Result<String>;
pub fn save_file(document: &SceneDocument, path: impl AsRef<Path>) -> Result<()>;
```

- `parse_str` wraps RON errors as `invalid scene: ...` and then rejects an empty `nodes` list.
- `parse_file` / `save_file` add the path to the error context (`failed to read scene <path>`, `failed to parse scene <path>`, `failed to write scene <path>`).
- `save_str` uses `ron::Options::to_string_pretty` with `PrettyConfig::default()` and the same `IMPLICIT_SOME` extension as parsing, so `Some` values are written as plain values and `None` stays explicit.
- A parse → save → parse cycle is value-identical; tests assert this for the two Cornell scenes and a synthetic document with every field populated.

The default scene loaded by `cargo run -p nucleus` is `assets/scenes/demo.ron`, overridable with the `CONCORDIA_SCENE` environment variable. Six scenes ship under `assets/scenes/`: `demo.ron`, `cornell_box.ron`, `cornell_physics.ron`, `cornell_underlight.ron`, `shadow_probe_axes.ron` and `sphere_probe.ron`.

## Standalone material files

Materials can also live in their own `.mat.ron` files. Because `MaterialDef` requires a scene-internal `id`, a parallel struct holds the field list for files:

```rust
pub struct StandaloneMaterial {  // Debug + Default + Deserialize + Serialize, deny_unknown_fields
  pub id: Option<String>,        // written only when set; usually the file name carries it
  pub shader: Option<String>,
  pub albedo: Option<[f32; 4]>,
  // ... every MaterialDef field except the required id, in the same order
}

pub fn parse_material_str(source: &str) -> Result<StandaloneMaterial>;
pub fn parse_material_file(path: impl AsRef<Path>) -> Result<MaterialDef>;
pub fn save_material_str(material: &StandaloneMaterial) -> Result<String>;
pub fn save_material_file(path: impl AsRef<Path>, material: &MaterialDef) -> Result<()>;

impl From<&MaterialDef> for StandaloneMaterial;   // id is dropped
impl From<StandaloneMaterial> for MaterialDef;    // id falls back to ""
impl StandaloneMaterial { pub fn with_id(self, id: impl Into<String>) -> MaterialDef; }
```

- `parse_material_file` returns a `MaterialDef`: the id comes from an explicit `id:` field when present, otherwise from the file name — the stem with a trailing `.mat` removed (`bricks.mat.ron` → `bricks`; plain `bricks.ron` and `bricks` also yield `bricks`; an empty stem yields `material`).
- `save_material_file` converts to `StandaloneMaterial`, so the id is deliberately not written; the path conventionally ends in `.mat.ron`, but nothing enforces the suffix.
- `parse_material_str` performs no node/empty check — it is a pure RON deserialization.
- The crate ships no `.mat.ron` files; `assets/materials/` is created on demand. `vigil` is the only writer today (`save_material_now` → `assets/materials/<id>.mat.ron`), and nothing in the engine loads standalone material files yet — scene materials are always inline in `materials:`.

## Tests

Eleven unit tests in `crates/tabula/src/lib.rs`:

- document parsing: typed values, component structs, light/collider defs, and `material(id)` lookup;
- defaults for omitted fields; unknown-field rejection (`Unexpected field`); missing-`nodes` rejection; broken-RON rejection;
- `parses_the_shipped_scenes` — parses **`cornell_box.ron` and `cornell_physics.ron` only** (two of the six shipped scenes), asserting no environment lighting, exactly one light directly under a root child, that it is a point light, and that its intensity is positive;
- three round trips: the two Cornell scenes, a fully populated synthetic document (every field, including a spot light with `shadow_far`, a kinematic capsule collider and a nested child), and a standalone material (with and without an explicit id);
- two file-level material tests: id derived from the file name on save/load, and `material_id_from_path` stem handling.

## Interactions

- `serde`/`ron` — deserialization and pretty serialization for both scenes and standalone materials.
- `nucleus` — `setup_scene_from_file` maps the document into `memoria` materials, `scaena` nodes/lights and `physica` collider descriptors, applies the environment shadow fields to its `ShadowConfig`, and imports `model` nodes through `add_gltf`.
- `vigil` — serializes the runtime scene graph back into a `SceneDocument` (including `mesh.cast_shadows` and light fields) and saves it with `save_file`; single materials go out through `save_material_file` into `assets/materials/`, creating that directory if needed. The save path is lossy by design: colliders, expanded glTF imports and texture paths do not survive, and saved materials carry scalar factors only.

## Constraints

- `#![forbid(unsafe_code)]`; the only I/O is `read_to_string` in the two `*_file` parsers and `fs::write` in the two savers.
- The field list of `StandaloneMaterial` mirrors `MaterialDef` by hand: both `From` impls and `with_id` build full struct literals, so adding or renaming a field in either struct is a compile error until all three are updated (renaming alone is not enough to keep them in sync semantically).
- Material `transmission` is carried through to `memoria` but approximated with alpha blending by the renderer.
- `MaterialDef.shader` is a pipeline name resolved by `lumen` against the compiled Slang shaders in `assets/spv`. `lumen` registers `pbr` and `unlit` (each with `_blend`, `_double` and `_blend_double` variants selected from `alpha: blend` and `double_sided`) plus a single `skybox` pipeline. Any other name resolves to no pipeline and that node's draw is silently skipped — there is no fallback shader.
