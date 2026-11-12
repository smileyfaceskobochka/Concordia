# physica

`crates/physica/src/lib.rs` (304 lines) — rigid-body physics for Concordia: a thin, safe wrapper around [Rapier](https://rapier.rs) 0.36. The engine keeps owning the scene graph; this crate only knows bodies, colliders and a fixed timestep, and has no dependency on `scaena` or the renderer.

## Purpose

- Own a Rapier `PhysicsWorld`, the gravity, and the fixed-timestep accumulator.
- Expose a small, engine-flavoured API: describe a body, step, read/write poses.
- Guarantee no `nalgebra`/Rapier math types leak into the engine.

## Constants and key types

```rust
/// Physics runs at a fixed rate regardless of the display refresh rate.
pub const FIXED_DT: f32 = 1.0 / 120.0;

/// A handle to a rigid body. Valid until the body is removed.
pub type BodyHandle = RigidBodyHandle;

pub enum BodyKind { Static, Dynamic, Kinematic }

/// A collision primitive in local space.
pub enum Shape {
  Box { half_extents: Vec3 },      // half extents, not full size
  Ball { radius: f32 },
  Capsule { half_height: f32, radius: f32 }, // along local Y; half_height excludes caps
  Cylinder { half_height: f32, radius: f32 },
}

pub struct BodyDesc {
  pub kind: BodyKind,
  pub shape: Shape,
  pub position: Vec3,
  pub rotation: Quat,
  pub friction: f32,          // default 0.7
  pub restitution: f32,       // default 0.1
  pub gravity_scale: f32,     // default 1.0
  pub linear_damping: f32,    // default 0.0
  pub angular_damping: f32,   // default 0.0
  pub ccd: bool,              // continuous collision detection
}

pub struct BodyState { pub position: Vec3, pub rotation: Quat }
```

## `Physics`

```rust
pub struct Physics { /* world: PhysicsWorld, fixed_dt, accumulator, max_steps: u32 */ }

impl Physics {
  pub fn new(gravity: Vec3) -> Self;                    // default gravity (0, -9.81, 0)
  pub fn gravity(&self) -> Vec3;
  pub fn set_gravity(&mut self, gravity: Vec3);
  pub fn add_body(&mut self, desc: &BodyDesc) -> BodyHandle;
  pub fn remove_body(&mut self, handle: BodyHandle);
  pub fn body_state(&self, handle: BodyHandle) -> Option<BodyState>;
  /// Teleport a body and wake it up.
  pub fn set_body_state(&mut self, handle: BodyHandle, state: BodyState);
  /// Drive a kinematic body towards a pose on the next fixed step.
  pub fn set_kinematic_target(&mut self, handle: BodyHandle, state: BodyState);
  /// Advance the simulation, consuming `delta_time` in fixed steps.
  pub fn step(&mut self, delta_time: f32) -> usize;     // returns steps taken
  pub fn body_count(&self) -> usize;
  pub fn collider_count(&self) -> usize;
}
```

### Fixed timestep (`step`, `crates/physica/src/lib.rs:204-219`)

- `delta_time` is clamped to `[0, 0.25]`, added to the accumulator, and consumed in `FIXED_DT` (1/120 s) increments.
- Catch-up is capped at `max_steps = 4`; hitting the cap zeroes the accumulator, so a long stall cannot become a spiral of death.
- A frame may therefore run zero or several world steps — `nucleus` only writes poses back when at least one step ran.

## The glam version split

`basis` re-exports `glam` 0.34, while Rapier links its own math stack. Quaternions therefore cross the boundary **by components** rather than relying on type identity:

```rust
// crates/physica/src/lib.rs:240-248
fn rotation(value: Quat) -> Rotation {
  // `basis` and Rapier may link different `glam` releases, so convert through
  // components instead of relying on type identity.
  Rotation::from_xyzw(value.x, value.y, value.z, value.w)
}

fn quat(value: &Rotation) -> Quat {
  Quat::from_xyzw(value.x, value.y, value.z, value.w)
}
```

No `nalgebra` types ever escape the crate. A unit test (`rotation_round_trips`) verifies the round trip.

## Tests

- `box_falls_and_settles_on_the_ground` — a unit cube dropped from y = 4 settles on a ground box (600 fixed steps, y ≈ 0.5 ± 0.05).
- `accumulator_runs_fixed_steps` — 0.5 × dt runs 0 steps, 0.6 × dt runs 1.
- `rotation_round_trips` — quaternion conversion.

## Interactions

- `basis` — `Vec3`/`Quat`.
- `nucleus` — creates `Physics` for scenes containing `collider` blocks (`build_physics`), calls `step(frame_time)` per frame via `step_physics`, converts world poses back to local transforms against the parent's current matrix, and zeroes authored `angular_velocity` on dynamic bodies (physics owns them; any authored spin would fight the solver every frame). Kinematic support (`set_kinematic_target`) is the API for future moving platforms.
- `tabula` — `collider` component properties map onto `BodyDesc` (body kind, shape, friction, restitution, damping, ccd).

## Constraints

- `#![forbid(unsafe_code)]` — Rapier is pure Rust, so the physics engine and the renderer can both be blamed in the same language.
- Units are metres and seconds, matching the rest of the engine.
