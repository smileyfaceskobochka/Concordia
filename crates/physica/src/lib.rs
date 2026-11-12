//! `physica` — rigid-body physics for Concordia.
//!
//! A thin, safe wrapper around [Rapier](https://rapier.rs).  The engine keeps
//! owning the scene graph; this crate only knows bodies, colliders and a fixed
//! timestep, so it has no dependency on `scaena` or the renderer.
//!
//! Units are metres and seconds, matching the rest of the engine.  Rotations
//! cross the boundary as `glam` quaternions and are converted to Rapier's
//! `nalgebra` types inside this crate.

#![forbid(unsafe_code)]

use basis::{Quat, Vec3};
use rapier3d::math::Pose;
use rapier3d::prelude::*;

/// Physics runs at a fixed rate regardless of the display refresh rate.
pub const FIXED_DT: f32 = 1.0 / 120.0;

/// A handle to a rigid body.  Valid until the body is removed.
pub type BodyHandle = RigidBodyHandle;

/// How a body is driven.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
  /// Never moves on its own; used for floors, walls and props.
  Static,
  /// Fully simulated.
  Dynamic,
  /// Moved by the game loop, pushes dynamic bodies out of the way.
  Kinematic,
}

/// A collision primitive in local space.
#[derive(Clone, Copy, Debug)]
pub enum Shape {
  /// Half extents, not full size.
  Box {
    half_extents: Vec3,
  },
  Ball {
    radius: f32,
  },
  /// Capsule along the local Y axis.  `half_height` excludes the caps.
  Capsule {
    half_height: f32,
    radius: f32,
  },
  /// Cylinder along the local Y axis.
  Cylinder {
    half_height: f32,
    radius: f32,
  },
}

impl Shape {
  fn collider(self) -> ColliderBuilder {
    match self {
      Shape::Box { half_extents } => {
        ColliderBuilder::cuboid(half_extents.x, half_extents.y, half_extents.z)
      }
      Shape::Ball { radius } => ColliderBuilder::ball(radius),
      Shape::Capsule {
        half_height,
        radius,
      } => ColliderBuilder::capsule_y(half_height, radius),
      Shape::Cylinder {
        half_height,
        radius,
      } => ColliderBuilder::cylinder(half_height, radius),
    }
  }
}

/// Everything needed to create a body and its single collider.
#[derive(Clone, Copy, Debug)]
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
  /// Continuous collision detection; worth enabling for small, fast bodies.
  pub ccd: bool,
}

impl Default for BodyDesc {
  fn default() -> Self {
    Self {
      kind: BodyKind::Dynamic,
      shape: Shape::Box {
        half_extents: Vec3::splat(0.5),
      },
      position: Vec3::ZERO,
      rotation: Quat::IDENTITY,
      friction: 0.7,
      restitution: 0.1,
      gravity_scale: 1.0,
      linear_damping: 0.0,
      angular_damping: 0.0,
      ccd: false,
    }
  }
}

/// A body's world-space pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyState {
  pub position: Vec3,
  pub rotation: Quat,
}

/// The physics world plus the accumulator that keeps its timestep fixed.
pub struct Physics {
  world: PhysicsWorld,
  fixed_dt: f32,
  accumulator: f32,
  max_steps: u32,
}

impl Physics {
  pub fn new(gravity: Vec3) -> Self {
    let mut world = PhysicsWorld::new();
    world.gravity = vector(gravity);
    world.integration_parameters.dt = FIXED_DT;
    Self {
      world,
      fixed_dt: FIXED_DT,
      accumulator: 0.0,
      max_steps: 4,
    }
  }

  pub fn gravity(&self) -> Vec3 {
    let gravity = self.world.gravity;
    Vec3::new(gravity.x, gravity.y, gravity.z)
  }

  pub fn set_gravity(&mut self, gravity: Vec3) {
    self.world.gravity = vector(gravity);
  }

  /// Create a body and its collider.  The returned handle stays valid until
  /// [`remove_body`](Self::remove_body).
  pub fn add_body(&mut self, desc: &BodyDesc) -> RigidBodyHandle {
    let mut builder = match desc.kind {
      BodyKind::Static => RigidBodyBuilder::fixed(),
      BodyKind::Dynamic => RigidBodyBuilder::dynamic(),
      BodyKind::Kinematic => RigidBodyBuilder::kinematic_position_based(),
    };
    builder = builder
      .pose(pose(desc.position, desc.rotation))
      .gravity_scale(desc.gravity_scale)
      .linear_damping(desc.linear_damping)
      .angular_damping(desc.angular_damping)
      .ccd_enabled(desc.ccd);

    let collider = desc
      .shape
      .collider()
      .friction(desc.friction)
      .restitution(desc.restitution);

    self.world.insert(builder, collider).0
  }

  pub fn remove_body(&mut self, handle: RigidBodyHandle) {
    self.world.remove_body(handle);
  }

  pub fn body_state(&self, handle: RigidBodyHandle) -> Option<BodyState> {
    let body = self.world.bodies.get(handle)?;
    let translation = body.translation();
    let rotation = body.rotation();
    Some(BodyState {
      position: Vec3::new(translation.x, translation.y, translation.z),
      rotation: quat(rotation),
    })
  }

  /// Teleport a body and wake it up.
  pub fn set_body_state(&mut self, handle: RigidBodyHandle, state: BodyState) {
    if let Some(body) = self.world.bodies.get_mut(handle) {
      body.set_position(pose(state.position, state.rotation), true);
    }
  }

  /// Drive a kinematic body towards a new pose; the move happens on the next
  /// fixed step so contacts are still resolved.
  pub fn set_kinematic_target(&mut self, handle: RigidBodyHandle, state: BodyState) {
    if let Some(body) = self.world.bodies.get_mut(handle) {
      body.set_next_kinematic_position(pose(state.position, state.rotation));
    }
  }

  /// Advance the simulation, consuming `delta_time` in fixed steps.
  ///
  /// Returns how many steps were taken.  Time beyond [`max_steps`] is dropped
  /// to avoid a spiral of death after a long stall.
  pub fn step(&mut self, delta_time: f32) -> usize {
    let delta_time = delta_time.clamp(0.0, 0.25);
    self.accumulator += delta_time;

    let mut steps = 0;
    while self.accumulator >= self.fixed_dt && steps < self.max_steps as usize {
      self.world.step();
      self.accumulator -= self.fixed_dt;
      steps += 1;
    }

    if steps == self.max_steps as usize {
      self.accumulator = 0.0;
    }
    steps
  }

  pub fn body_count(&self) -> usize {
    self.world.bodies.len()
  }

  pub fn collider_count(&self) -> usize {
    self.world.colliders.len()
  }
}

impl Default for Physics {
  fn default() -> Self {
    Self::new(Vec3::new(0.0, -9.81, 0.0))
  }
}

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

fn pose(position: Vec3, rotation_value: Quat) -> Pose {
  Pose::from_parts(vector(position), rotation(rotation_value))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ground() -> BodyDesc {
    BodyDesc {
      kind: BodyKind::Static,
      shape: Shape::Box {
        half_extents: Vec3::new(5.0, 0.5, 5.0),
      },
      position: Vec3::new(0.0, -0.5, 0.0),
      ..BodyDesc::default()
    }
  }

  #[test]
  fn box_falls_and_settles_on_the_ground() {
    let mut physics = Physics::default();
    physics.add_body(&ground());
    let body = physics.add_body(&BodyDesc {
      position: Vec3::new(0.0, 4.0, 0.0),
      ..BodyDesc::default()
    });

    for _ in 0..600 {
      physics.step(FIXED_DT);
    }

    let state = physics.body_state(body).expect("body must exist");
    // A unit cube resting on a ground whose top is at y = 0.
    assert!(
      (state.position.y - 0.5).abs() < 0.05,
      "cube settled at y = {}",
      state.position.y
    );
  }

  #[test]
  fn accumulator_runs_fixed_steps() {
    let mut physics = Physics::default();
    assert_eq!(physics.step(FIXED_DT * 0.5), 0);
    assert_eq!(physics.step(FIXED_DT * 0.6), 1);
  }

  #[test]
  fn rotation_round_trips() {
    let quaternion = Quat::from_rotation_y(0.7);
    let converted = quat(&rotation(quaternion));
    assert!((converted.dot(quaternion).abs() - 1.0).abs() < 1e-5);
  }
}
