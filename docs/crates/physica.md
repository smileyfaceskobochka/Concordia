# physica

`crates/physica/src/lib.rs` (304 lines) — rigid-body physics for Concordia: a thin, safe wrapper around [Rapier](https://rapier.rs) 3D (`rapier3d` 0.36.1, pinned in the workspace manifest). The engine keeps owning the scene graph; this crate only knows bodies, colliders and a fixed timestep, and has no dependency on `scaena`, `tabula` or the renderer.

## Purpose

- Own a Rapier `PhysicsWorld`, its gravity, and the fixed-timestep accumulator.
- Expose a small, engine-flavoured API: describe a body, step the world, read/write poses.
- Keep `nalgebra`/Rapier math types inside the crate: everything entering and leaving uses `basis::{Vec3, Quat}` (glam), except the body handle type, which is Rapier's `RigidBodyHandle` behind an alias.

Units are metres and seconds, matching the rest of the engine.

## Constants and key types

```rust
/// Physics runs at a fixed rate regardless of the display refresh rate.
pub const FIXED_DT: f32 = 1.0 / 120.0;

/// A handle to a rigid body.  Valid until the body is removed.
pub type BodyHandle = RigidBodyHandle;

pub enum BodyKind {
  Static,      // never moves on its own: floors, walls, props
  Dynamic,     // fully simulated
  Kinematic,   // moved by the game loop, pushes dynamic bodies
}

/// A collision primitive in local space.
pub enum Shape {
  Box { half_extents: Vec3 },                 // half extents, not full size
  Ball { radius: f32 },
  Capsule { half_height: f32, radius: f32 },  // along local Y; half_height excludes caps
  Cylinder { half_height: f32, radius: f32 }, // along local Y
}

pub struct BodyDesc {
  pub kind: BodyKind,
  pub shape: Shape,
  pub position: Vec3,
  pub rotation: Quat,
  pub friction: f32,
  pub restitution: f32,
  pub gravity_scale: f32,
  pub linear_damping: f32,
  pub angular_damping: f32,
  pub ccd: bool,              // continuous collision detection
}

pub struct BodyState { pub position: Vec3, pub rotation: Quat }
```

`BodyDesc::default()` is a dynamic 1×1×1 box at the origin with identity rotation, friction `0.7`, restitution `0.1`, `gravity_scale` `1.0`, zero linear and angular damping and `ccd: false`. These are the crate's own defaults; the engine passes explicit values built from scene data (see Interactions).

`Shape` maps directly onto Rapier builders: `ColliderBuilder::cuboid`, `::ball`, `::capsule_y` and `::cylinder`. A body always gets exactly one collider, created with the descriptor's friction and restitution.

## `Physics`

```rust
pub struct Physics { /* world: PhysicsWorld, fixed_dt, accumulator, max_steps: u32 */ }

impl Physics {
  pub fn new(gravity: Vec3) -> Self;                    // sets world gravity and dt = FIXED_DT
  pub fn gravity(&self) -> Vec3;
  pub fn set_gravity(&mut self, gravity: Vec3);
  pub fn add_body(&mut self, desc: &BodyDesc) -> RigidBodyHandle;
  pub fn remove_body(&mut self, handle: RigidBodyHandle);
  pub fn body_state(&self, handle: RigidBodyHandle) -> Option<BodyState>;
  /// Teleport a body and wake it up.
  pub fn set_body_state(&mut self, handle: RigidBodyHandle, state: BodyState);
  /// Drive a kinematic body towards a pose on the next fixed step.
  pub fn set_kinematic_target(&mut self, handle: RigidBodyHandle, state: BodyState);
  /// Advance the simulation, consuming `delta_time` in fixed steps.
  pub fn step(&mut self, delta_time: f32) -> usize;     // returns the number of steps taken
  pub fn body_count(&self) -> usize;
  pub fn collider_count(&self) -> usize;
}
```

- `new` stores `max_steps = 4` and a zeroed accumulator.
- `add_body` picks `RigidBodyBuilder::fixed` / `::dynamic` / `::kinematic_position_based` from `kind`, then applies the pose, gravity scale, both damping values and `ccd_enabled`.
- `body_state` returns `None` for a stale/removed handle; `set_body_state` and `set_kinematic_target` silently do nothing in that case.
- `set_kinematic_target` uses `set_next_kinematic_position`, so a kinematic body reaches the target on the next `step` instead of teleporting through contacts.
- `Default for Physics` is `new(Vec3::new(0.0, -9.81, 0.0))`.
- `remove_body`, `set_body_state`, `set_kinematic_target`, `set_gravity` and `gravity` are currently unused by `nucleus`; they exist for future moving platforms, teleports and runtime tuning.

### Fixed timestep (`step`, `crates/physica/src/lib.rs:204-219`)

- `delta_time` is clamped to `[0, 0.25]` and added to the accumulator.
- Whole `FIXED_DT` (1/120 s) increments are consumed, at most `max_steps = 4` per call.
- Hitting the cap zeroes the accumulator, so a long stall cannot become a spiral of death. With the 4-step cap a single call simulates at most 1/30 s.
- A frame may therefore run zero or several world steps; `nucleus` only writes poses back when at least one step ran.

## The math boundary

The public API is `basis` types, but Rapier links its own math stack, so values are converted component-wise rather than relying on type identity:

```rust
// crates/physica/src/lib.rs:236-252
fn vector(value: Vec3) -> Vector {
  Vector::new(value.x, value.y, value.z)
}

fn rotation(value: Quat) -> Rotation {
  // `basis` and Rapier may link different `glam` releases, so convert through
  // components instead of relying on type identity.
  Rotation::from_xyzw(value.x, value.y, value.z, value.w)
}

fn quat(value: &Rotation) -> Quat {
  Quat::from_xyzw(value.x, value.y, value.z, value.w)
}

fn pose(position: Vec3, rotation: Quat) -> Pose {
  Pose::from_parts(vector(position), rotation(rotation))
}
```

`nalgebra` types never appear in the crate's signatures. `RigidBodyHandle` is the one Rapier type that escapes, through the `BodyHandle` alias, and it is an opaque index — not a math type. A unit test (`rotation_round_trips`) verifies the quaternion conversion.

## Tests

Three unit tests at the bottom of `crates/physica/src/lib.rs`:

- `box_falls_and_settles_on_the_ground` — a default unit cube dropped from y = 4 onto a static box whose top sits at y = 0 settles at y ≈ 0.5 ± 0.05 after 600 fixed steps.
- `accumulator_runs_fixed_steps` — `0.5 × FIXED_DT` runs 0 steps, then `0.6 × FIXED_DT` runs 1.
- `rotation_round_trips` — glam → Rapier → glam quaternion conversion.

## Interactions

- `basis` — `Vec3`/`Quat` in every signature.
- `nucleus` — `build_physics` creates one body per node that carries a `tabula::ColliderDef`, taking the world pose from the node's `global_transform` (after `scene.update(0.0)` refreshes it) and filling `BodyDesc` with scene fallbacks: friction `0.7`, restitution `0.1`, gravity scale `1.0`, linear damping `0.0`, **angular damping `0.05`**, CCD `false`. Shapes are derived from the node's world scale unless `size`/`radius`/`height` override them (box: `size * 0.5` or `scale * 0.5`; ball: `max(scale) * 0.5`; capsule: radius `min(scale.x, scale.z) * 0.5`, half height `max(height * 0.5 - radius, 0.01)`; cylinder: half height `height * 0.5`).
- `nucleus::step_physics` calls `step(frame_time)`, returns immediately when it reports 0 steps, and then writes back **dynamic bodies only** — static and kinematic nodes keep their authored transforms. For each dynamic body it rebuilds the pose as a world matrix, converts to local space with the parent's inverse `global_transform`, writes `transform.position` and `transform.rotation` (via `set_rotation_quat`), and zeroes `transform.angular_velocity` because the solver owns the orientation. It finishes with `scene.update(0.0)` so children follow before rendering.
- `tabula` — `ColliderDef` fields (`body`, `shape`, `friction`, `restitution`, `gravity_scale`, damping, `ccd`, `size`, `radius`, `height`) map onto `BodyDesc`/`Shape` in `nucleus`, not here; this crate never sees a scene document.

## Constraints

- `#![forbid(unsafe_code)]` — Rapier is pure Rust, so the physics engine and the renderer can both be blamed in the same language.
- One body and one collider per authored collider node; no compound shapes, joints, sensors, character controllers or collision-event API are exposed yet.
- The accumulator is per-`Physics` instance; the crate has no global state and no threads.
