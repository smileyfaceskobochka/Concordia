# tabula

`crates/tabula/src/lib.rs` (646 lines) — the Concordia scene format parser. It is a pure parser that turns text scenes into a small IR, with no GPU or scene-graph knowledge; `nucleus` bridges the IR to `memoria`/`scaena`.

## The `.cscn` v4 format

Version 4 is node-oriented for authoring and component-oriented for runtime data. A scene declares nested nodes (the tree used by the editor, serialization and relative transforms); each node carries component blocks (`transform`, `mesh`, `model`, `collider`, `light`) that become ECS components when the engine loads it.

```text
cscn 4

scene "Cornell Box" {
  exposure = 1.0
}

material "white" {
  albedo = [0.73, 0.73, 0.73]
  roughness = 0.85
}

node "Root" {
  node "Floor" {
    transform {
      position = [0, -0.05, 0]
      scale = [5.1, 0.1, 5.1]
    }
    mesh {
      primitive = "cube"
      material = "white"
    }
    collider {
      body = static
    }
  }

  node "Light" {
    transform { position = [0, 4.86, 0.75] }
    light {
      kind = point
      color = [1, 0.95, 0.88]
      intensity = 35
    }
  }
}
```

Syntax facts:

- The file must start with the `cscn 4` header (`FORMAT_VERSION = 4`).
- Blocks are `kind "Name" { ... }`; node children nest directly, so the hierarchy is visible in the file (no `parent="Path"` strings like v3).
- Values are numbers, booleans (`true`/`false`), quoted strings with `\n` `\t` `\"` `\\` escapes, bare strings (`shader = pbr`, `body = static`), and bracketed vectors of 2–4 floats (`[x, y, z]`, `[r, g, b, a]`).
- `#` and `//` start comments; quoting is respected, so `"A#B"` stays a name.
- `key = value` lines are only valid inside a block.

## IR types

```rust
pub enum Value { Float(f32), Int(i64), Bool(bool), Str(String), Vector(Vec<f32>) }

/// Unordered bag of properties with typed accessors.
pub struct Props { /* values: HashMap<String, Value> */ }
impl Props {
  pub fn get(&self, key) -> Option<&Value>;
  pub fn insert(&mut self, key, value);
  pub fn str(&self, key) -> Option<&str>;
  pub fn f32(&self, key) -> Option<f32>;      // Int accepted as f32
  pub fn bool(&self, key) -> Option<bool>;
  pub fn vec3(&self, key) -> Option<Vec3>;    // Vector with >= 3 components
  pub fn color(&self, key) -> Option<[f32; 4]>; // 3 or 4 components
  pub fn vec3_or_color(&self, key) -> Option<Vec3>;
}

pub struct Resource { pub id: String, pub props: Props }  // material / mesh block
pub struct Component { pub kind: String, pub props: Props }
pub struct SceneNode { pub name, pub props, pub components: Vec<Component>, pub children: Vec<SceneNode> }

pub struct SceneDocument {
  pub format: u32,
  pub name: String,
  pub scene: Props,        // exposure, background, ...
  pub camera: Props,       // position, target, up, fov, near, far
  pub environment: Props,  // skybox, lighting, ibl, gravity
  pub materials: Vec<Resource>,
  pub meshes: Vec<Resource>,
  pub nodes: Vec<SceneNode>,
}

pub fn parse_str(source: &str) -> Result<SceneDocument>;
pub fn parse_file(path: impl AsRef<Path>) -> Result<SceneDocument>;
```

`SceneDocument::material(id)` / `mesh(id)` look up resources by name. Unknown top-level blocks and unknown component kinds are skipped with a warning rather than failing the parse; a scene with no `node` blocks is an error.

## Parser structure

- A single pass over lines with a stack of `Section { kind, name, props, children }`; a `}` pops and attaches to the parent or the root list.
- `build_document` maps top-level sections (`scene`, `camera`, `environment`, `material`, `mesh`, `node`); `build_node` recursively converts nested nodes and the five known component kinds.
- Block names must be quoted strings; property keys must be ASCII identifiers.

## Semantics consumed by `nucleus`

- `scene`: `exposure`, `background`.
- `environment`: `skybox` (display-only skybox node), `lighting` (whether the HDRI contributes diffuse/specular light — false means zero ambient, zero IBL), `ibl` (specular IBL scale), `gravity`.
- `camera`: `position`, `target`, `up`, `fov`, `near`, `far`.
- `material` resources: `shader`, `albedo` (colour), texture paths `albedo_map` / `normal_map` / `metallic_roughness_map` / `ao_map` / `emissive_map`, `roughness`, `metallic`, `emissive` (colour), `emissive_power`, `normal_scale`, `transmission`, `clearcoat`, `clearcoat_roughness`, `double_sided`, `alpha` (`opaque|mask|blend`), `alpha_cutoff`.
- `mesh` resources: `primitive` (`cube`).
- Node component blocks: `transform` (`position`, `rotation` in degrees, `scale`, `angular_velocity`), `mesh` (`primitive`, `material`), `model` (`path` → glTF import under the node), `light` (`kind = point`, `color`, `intensity`), `collider` (`body = static|dynamic|kinematic`, `shape = box|sphere|capsule|cylinder`, `size`/`radius`/`height`, `friction`, `restitution`, `gravity_scale`, `linear_damping`, `angular_damping`, `ccd`).

## Tests

Six unit tests in `crates/tabula/src/lib.rs:493-646`: value/component parsing, quoted `#` handling, missing header, unclosed blocks, out-of-block properties — and one that parses **both shipped scenes** (`assets/scenes/cornell_box.cscn`, `cornell_physics.cscn`), asserting exactly one positive point light each, so the format and the assets cannot drift apart silently.

## Interactions

- `basis` — `Vec3` in `Props::vec3`.
- `nucleus` — `setup_scene_from_file` maps the IR into materials (`memoria`), nodes (`scaena`) and colliders (`physica`).

## Constraints

- `#![forbid(unsafe_code)]`; no I/O beyond `parse_file`'s `read_to_string`.
