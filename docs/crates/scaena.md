# scaena

`crates/scaena/src/lib.rs` (543 lines) — the scene: authoring nodes on top of a `hecs` runtime. The engine deliberately keeps two layers:

- **Nodes** are the authoring and spatial layer: a traditional parent/children tree with local transforms, names, visibility and render/light resources. Level editing, serialization and relative transforms happen here. There are few of them and they are allowed to be "heavy".
- **`hecs` entities** are the execution layer: every node mirrors itself into an ECS entity carrying flat components. Systems (transform propagation, render extraction, later particles/AI) operate on flat component storage.

Nodes remain the source of truth for local state; `Scene::update` syncs them into the ECS, propagates world matrices there and copies the results back for the inspector.

## Authoring layer

```rust
pub struct Transform {
  pub position: Vec3,
  pub rotation: Vec3,           // (pitch, yaw, roll) radians, EulerRot::YXZ
  pub scale: Vec3,
  pub angular_velocity: Vec3,   // demo-scene spin; set to zero for physics bodies
}

pub struct PointLight { pub color: Vec3, pub intensity: f32 }

/// A single authoring node.
pub struct Entity {
  pub name: String,
  pub transform: Transform,
  pub parent: Option<usize>,
  pub children: Vec<usize>,
  pub global_transform: Mat4,
  pub visible: bool,                       // hides the node and descendants
  pub mesh: Option<Rc<MeshAsset>>,
  pub material: Option<Rc<RefCell<Material>>>,
  pub light: Option<PointLight>,
}
```

Rotation is stored as three Euler angles (rebuilt with `EulerRot::YXZ` via `rotation_quat()` / `set_rotation_quat()`) so the inspector can show three familiar axes; `local_matrix()` composes scale * rotation * translation.

## ECS runtime components

```rust
pub struct NodeLink(pub usize);                     // back-link to the authoring node
pub struct LocalTransform(pub Transform);
pub struct GlobalTransform(pub Mat4);
pub struct EcsParent(pub Option<hecs::Entity>);
pub struct EcsChildren(pub Vec<hecs::Entity>);
pub struct Renderable;                              // marker: extract as a draw
```

`Renderable` is inserted only when the node has both a mesh and a material. The mesh/material **stay on the authoring node** for now: they are `Rc`/`RefCell` and not `Send + Sync`, while `hecs` components must be. Moving stable resource IDs into this component is the planned next step once the renderer gets a GPU resource table (see README roadmap).

## `Scene`

```rust
pub struct Scene {
  entities: Vec<Entity>,
  links: Vec<Option<hecs::Entity>>,   // node index -> ECS entity, parallel to entities
  pub ecs: hecs::World,
  pub global_light_dir: Vec3,         // default (-0.5, -1.0, -0.2)
  pub global_light_color: Vec3,
  pub animations: Vec<AnimationClip>,
  pub animation: AnimationPlayer,
}
```

Key methods:

- `add_entity(name, parent) -> usize` — creates the node **and** spawns its ECS mirror immediately (`spawn_ecs` links the parent's `EcsChildren`).
- `ecs_entity(index)` — the ECS entity backing a node.
- `entities()` / `entity(index)` / `entity_mut(index)` / `is_visible(index)` (checks ancestors) / `len()`.
- `primary_point_light() -> Option<(Vec3, PointLight)>` — the first point light with its world position, from an ECS query. The forward renderer uploads one punctual light; the component model already supports more, so this is the growth point when the UBO becomes an array.
- `update(delta_time)` — the per-frame sync pipeline (see below).
- `clear()` — drops nodes, links, ECS world and animations.

### `Scene::update` (`lib.rs:369-380`)

1. `advance_animation` — advances the `AnimationPlayer` clock (loop via `rem_euclid`, or clamp + stop).
2. Apply `angular_velocity` to every node's rotation.
3. `apply_animation` — samples the active clip per channel (`keyframe_pair` finds the bracketing keyframes with `partition_point`; `step` interpolation holds the first key; otherwise lerp/slerp).
4. `sync_components` — pushes node data into the ECS (`LocalTransform`, `Renderable`, `PointLight`) and removes stale components.
5. `propagate_transforms` — depth-first world-matrix propagation over the ECS hierarchy (`EcsParent`/`EcsChildren`), writing `GlobalTransform`.
6. `read_back_transforms` — copies `GlobalTransform` back to the nodes so the inspector and physics see current values.

## Animation types

```rust
pub enum AnimationPath { Translation, Rotation, Scale }
pub enum AnimationValues { Translations(Vec<Vec3>), Rotations(Vec<Quat>), Scales(Vec<Vec3>) }
pub struct AnimationChannel { pub node: usize, pub path, pub times: Vec<f32>,
                              pub values: AnimationValues, pub step: bool }
pub struct AnimationClip { pub name: String, pub duration: f32, pub channels: Vec<AnimationChannel> }
pub struct AnimationPlayer { pub clip: Option<usize>, pub time: f32, pub speed: f32,
                             pub playing: bool, pub looping: bool }
```

Clips come from glTF imports (via `nucleus::add_gltf`, which re-maps glTF node indices to scene node indices) and are played through `add_animation` / `play_animation`.

## Interactions

- `memoria` — mesh/material resource types held by nodes.
- `hecs` — the ECS world (re-exported as `pub type EcsEntity = hecs::Entity`).
- `nucleus` — builds scenes, queries `ecs` for render extraction (`GlobalTransform + Renderable + NodeLink`), updates per frame.
- `vigil` — edits nodes/transforms/materials/lights directly through `Scene` accessors.
- `physica` integration lives in `nucleus` (`step_physics` writes body poses back into node local transforms, then calls `scene.update(0.0)`).

## Constraints

- `#![forbid(unsafe_code)]`. `hecs` is pure Rust and safe, so the two-layer design does not break the workspace-wide forbid.
- Propagation is recursive over `EcsChildren` snapshots (children are cloned per level to satisfy borrows); fine for current scene sizes.
