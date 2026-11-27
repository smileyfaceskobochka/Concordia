# scaena

`crates/scaena/src/lib.rs` (834 lines) — the scene: an authoring node tree on top of a `hecs` runtime world. The crate depends only on `basis` (math), `glam`, `hecs` and `memoria`; it knows nothing about Vulkan, `nucleus` or `physica`.

## Purpose

The engine deliberately keeps two layers:

- **Nodes** (`Entity`) are the authoring and spatial layer: a parent/children tree with local transforms, names, visibility and render/light resources. Level editing, serialization and relative transforms happen here. There are few of them and they are allowed to be "heavy".
- **`hecs` entities** are the execution layer: every node mirrors itself into an ECS entity carrying flat components. Systems (transform propagation, render extraction, future particles/AI) query flat component storage.

Nodes remain the source of truth for local state. `Scene::update` pushes node data into the ECS, propagates world matrices there and copies the results back for the inspector.

## Authoring layer

```rust
pub struct Transform {
  pub position: Vec3,
  pub rotation: Vec3,           // (pitch, yaw, roll) radians, EulerRot::YXZ
  pub scale: Vec3,
  pub angular_velocity: Vec3,   // radians/second; zeroed on physics bodies
}

pub enum LightKind { Directional, Point, Spot }

pub struct Light {
  pub kind: LightKind,
  pub color: Vec3,
  pub intensity: f32,
  pub range: f32,              // point/spot cutoff; 0.0 = no cutoff
  pub inner_degrees: f32,      // spot inner half-angle (fully lit)
  pub outer_degrees: f32,      // spot outer half-angle (falloff to zero)
  pub cast_shadows: bool,
  pub shadow_far: f32,         // point/spot shadow far plane; 0.0 = engine default
}

/// A single authoring node.
pub struct Entity {
  pub name: String,
  pub transform: Transform,
  pub parent: Option<usize>,
  pub children: Vec<usize>,
  pub global_transform: Mat4,
  pub visible: bool,           // hides the node and its descendants
  pub mesh: Option<Rc<MeshAsset>>,
  pub material: Option<Rc<RefCell<Material>>>,
  pub cast_shadows: bool,      // whether the mesh casts shadows at all
  pub light: Option<PointLight>,
}
```

`Transform::default` is zero position/rotation, unit scale, zero angular velocity. Rotation is stored as three Euler angles so the inspector can show three familiar axes: `rotation_quat()` builds a quaternion with `EulerRot::YXZ` (yaw, pitch, roll), `set_rotation_quat()` writes it back, and `local_matrix()` composes `scale * rotation * translation`.

`Light` has three constructors — `Light::point(color, intensity)`, `Light::spot(color, intensity, inner_degrees, outer_degrees, range)` and `Light::directional(color, intensity)`. All three default to `cast_shadows: true`, `shadow_far: 0.0`, and `range`/cone fields only set where they apply.

`pub type PointLight = Light;` is a compatibility alias from the point-light-only era; the ECS component is still inserted and queried under that name (`hecs` component identity is the type, and `Light` and `PointLight` are the same type).

Spot and directional lights aim along the node's local `-Z`, so rotating the node rotates the light.

## ECS runtime components

```rust
pub struct NodeLink(pub usize);              // back-link to the authoring node
pub struct LocalTransform(pub Transform);
pub struct GlobalTransform(pub Mat4);
pub struct EcsParent(pub Option<hecs::Entity>);
pub struct EcsChildren(pub Vec<hecs::Entity>);
pub struct Renderable;                       // marker: extract as a draw
```

`Renderable` is inserted only when the node has **both** a mesh and a material, and removed when either disappears. The mesh and material themselves stay on the authoring node: they are `Rc`/`RefCell` and not `Send + Sync`, which `hecs` components must be. Moving stable resource IDs into the ECS is the planned next step once the renderer has a GPU resource table.

There are no collider components in this crate. Colliders are authored in `tabula`, collected by `nucleus` and executed by `physica`; `scaena` only exposes the node tree and its transforms.

## `Scene`

```rust
pub struct Scene {
  entities: Vec<Entity>,
  links: Vec<Option<hecs::Entity>>,   // node index -> ECS entity, parallel to entities
  pub ecs: hecs::World,

  pub global_light_dir: Vec3,         // default (-0.5, -1.0, -0.2)
  pub global_light_color: Vec3,       // default Vec3::ONE
  pub animations: Vec<AnimationClip>,
  pub animation: AnimationPlayer,
}
```

Key methods:

- `add_entity(name, parent) -> usize` — creates the node, links it under `parent` **only when `parent < index`** (otherwise the node becomes a root), and spawns its ECS mirror immediately via `spawn_ecs`, which pushes the new entity into the parent's `EcsChildren`.
- `ecs_entity(index) -> Option<hecs::Entity>` — the ECS entity backing a node.
- `entities()` / `entities_mut()` / `entity(index)` / `entity_mut(index)` / `len()` / `is_empty()` / `is_visible(index)`.
- `add_animation(clip) -> usize` / `play_animation(index)` / `active_animation() -> Option<&AnimationClip>`.
- `primary_point_light() -> Option<(Vec3, PointLight)>` — the first ECS entity that has a light component, with its world position. Despite the name it does not filter on `LightKind::Point`; it exists for the inspector, while the renderer walks every light component itself.
- `update(delta_time)` — the per-frame sync pipeline (below).
- `clear()` — drops nodes, links, the ECS world, animations and resets the player.

There is no `remove_entity`; scenes are built additively and torn down with `clear()`.

### `Scene::update` (`lib.rs:442-453`)

1. `advance_animation` — `time += delta_time * speed`; if `looping` and duration > 0 the time wraps with `rem_euclid(duration)`, otherwise it clamps to `[0, duration]` and sets `playing = false` at the end. A paused player returns without touching time.
2. Integrate `angular_velocity` into every node's Euler rotation (`rotation += angular_velocity * delta_time`).
3. `apply_animation` — samples the active clip per channel (`keyframe_pair` finds the bracketing keys with `partition_point`; a `step` channel holds the first key; otherwise translation/scale lerp and rotations slerp through `set_rotation_quat`). This runs after step 2, so an active clip overwrites the integrated spin on the channels it drives.
4. `sync_components` — writes `LocalTransform`, toggles `Renderable`, inserts or removes the light component.
5. `propagate_transforms` — finds the roots from the node tree, then recurses over the ECS hierarchy (`EcsChildren`, cloned per level to satisfy borrows), writing `GlobalTransform = parent_global * local_matrix()`.
6. `read_back_transforms` — copies `GlobalTransform` back onto the nodes so the inspector and physics see current values.

Visibility is deliberately **not** mirrored into the ECS: `sync_components` never looks at `visible`. `Scene::is_visible(index)` walks the node chain (an out-of-range index counts as hidden), and render extraction (`nucleus`) filters `Renderable` entities through it.

## Animation types

```rust
pub enum AnimationPath { Translation, Rotation, Scale }
pub enum AnimationValues {
  Translations(Vec<Vec3>),
  Rotations(Vec<Quat>),
  Scales(Vec<Vec3>),
}
pub struct AnimationChannel {
  pub node: usize,
  pub path: AnimationPath,
  pub times: Vec<f32>,
  pub values: AnimationValues,
  pub step: bool,
}
pub struct AnimationClip { pub name: String, pub duration: f32, pub channels: Vec<AnimationChannel> }
pub struct AnimationPlayer {
  pub clip: Option<usize>,   // default None
  pub time: f32,             // default 0.0
  pub speed: f32,            // default 1.0
  pub playing: bool,         // default true
  pub looping: bool,         // default true
}
```

Clips arrive from glTF imports (`nucleus::add_gltf`, which maps glTF node indices onto freshly created scene node indices) and are registered with `add_animation`; the first imported clip is auto-played when no clip is active yet. A channel whose `times` is empty is skipped, and a channel targeting a missing node is ignored. `play_animation` only changes state when the index exists, and always restarts at time 0.

## Tests

Nine unit tests in `crates/scaena/src/lib.rs`:

- transform math (`local_matrix` translation column and scale, `rotation_quat` vs `EulerRot::YXZ`, `set_rotation_quat` round trip including the (pitch, yaw, roll) field layout);
- `Light::point`/`spot`/`directional` set kind, cone/range fields and the documented `cast_shadows`/`shadow_far`/`range` defaults;
- `add_entity` index/parent/children wiring plus the bogus-parent fallback;
- `is_visible` respecting ancestors, own flag and out-of-range indices;
- `update` propagating world transforms through a two-level hierarchy;
- animation sampling: midpoint lerp, end clamp + stop, start boundary, and a `step` channel holding its first key.

## Interactions

- `memoria` — `MeshAsset` and `Material`, held by nodes as `Rc`/`Rc<RefCell<..>>`.
- `nucleus` — builds scenes through `add_entity`, imports glTF (`add_gltf`), registers clips, and extracts draws with `query::<(EcsEntity, &GlobalTransform, &Renderable, &NodeLink)>()`; light uniforms come from `query::<(&GlobalTransform, &Light)>()`.
- `vigil` — edits nodes, transforms, materials and lights through `entity_mut`, and serializes the tree back to a `tabula` document.
- `physica` integration lives in `nucleus` (`step_physics`): physics writes poses into node local transforms, zeroes authored angular velocity on dynamic bodies, then calls `scene.update(0.0)`.

## Constraints

- `#![forbid(unsafe_code)]`; `hecs` is pure Rust, so the two-layer design keeps the workspace-wide forbid intact.
- Rendering caps light handling outside this crate: `nucleus` packs at most `MAX_LIGHTS = 64` lights per frame and shadows at most four directional cascades plus two spot and two point shadow maps, so extra authored lights still exist in the scene but are not all drawn/shadowed.
- Propagation is recursive over cloned `EcsChildren` snapshots; fine at current scene sizes.
