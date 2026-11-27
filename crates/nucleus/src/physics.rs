//! Rapier integration: collider construction from scene data and the
//! fixed-timestep writeback into the scene graph.

use anyhow::Result;
use basis::{Mat4, Vec3};
use physica::{BodyDesc, BodyKind, Physics, Shape};
use scaena::Scene;
use tabula;

use crate::Engine;
use crate::uniforms::PhysicsBody;

impl Engine {
  pub(crate) fn build_physics(
    &mut self,
    nodes: &[(usize, tabula::ColliderDef)],
    gravity: Vec3,
  ) -> Result<()> {
    // Force global transforms to be current before sampling them.
    self.scene.update(0.0);

    let mut physics = Physics::new(gravity);
    let mut bodies = Vec::with_capacity(nodes.len());

    for (entity_index, collider) in nodes {
      let Some(entity) = self.scene.entity(*entity_index) else {
        continue;
      };
      let kind = match collider.body.unwrap_or(tabula::BodyKindDef::Dynamic) {
        tabula::BodyKindDef::Static => BodyKind::Static,
        tabula::BodyKindDef::Kinematic => BodyKind::Kinematic,
        tabula::BodyKindDef::Dynamic => BodyKind::Dynamic,
      };
      let (scale, rotation, position) = entity.global_transform.to_scale_rotation_translation();
      let scale = scale.abs();

      let shape = match collider.shape.unwrap_or(tabula::ShapeKindDef::Box) {
        tabula::ShapeKindDef::Ball | tabula::ShapeKindDef::Sphere => Shape::Ball {
          radius: collider.radius.unwrap_or_else(|| scale.max_element() * 0.5),
        },
        tabula::ShapeKindDef::Capsule => {
          let radius = collider
            .radius
            .unwrap_or_else(|| scale.x.min(scale.z) * 0.5);
          let height = collider.height.unwrap_or(scale.y);
          Shape::Capsule {
            radius,
            half_height: (height * 0.5 - radius).max(0.01),
          }
        }
        tabula::ShapeKindDef::Cylinder => {
          let radius = collider
            .radius
            .unwrap_or_else(|| scale.x.min(scale.z) * 0.5);
          Shape::Cylinder {
            half_height: collider.height.unwrap_or(scale.y) * 0.5,
            radius,
          }
        }
        tabula::ShapeKindDef::Box => Shape::Box {
          half_extents: collider
            .size
            .map(|size| Vec3::from_array(size).abs() * 0.5)
            .unwrap_or(scale * 0.5),
        },
      };

      let desc = BodyDesc {
        kind,
        shape,
        position,
        rotation,
        friction: collider.friction.unwrap_or(0.7),
        restitution: collider.restitution.unwrap_or(0.1),
        gravity_scale: collider.gravity_scale.unwrap_or(1.0),
        linear_damping: collider.linear_damping.unwrap_or(0.0),
        angular_damping: collider.angular_damping.unwrap_or(0.05),
        ccd: collider.ccd.unwrap_or(false),
      };

      bodies.push(PhysicsBody {
        entity: *entity_index,
        handle: physics.add_body(&desc),
        dynamic: kind == BodyKind::Dynamic,
      });
    }

    eprintln!(
      "physics: {} bodies ({} colliders), gravity {:?}",
      physics.body_count(),
      physics.collider_count(),
      gravity
    );
    self.physics = Some(physics);
    self.physics_bodies = bodies;
    Ok(())
  }
}

pub(crate) fn step_physics(
  physics: &mut Option<Physics>,
  bodies: &[PhysicsBody],
  scene: &mut Scene,
  frame_time: f32,
  frame: u64,
) {
  let Some(physics) = physics.as_mut() else {
    return;
  };
  if physics.step(frame_time) == 0 {
    return;
  }

  for body in bodies {
    if !body.dynamic {
      continue;
    }
    let Some(state) = physics.body_state(body.handle) else {
      continue;
    };
    if frame % 120 == 0 {
      eprintln!(
        "body {:?} pos {:?} rot {:?}",
        body.entity, state.position, state.rotation
      );
    }

    let parent_global = scene
      .entity(body.entity)
      .and_then(|entity| entity.parent)
      .and_then(|parent| scene.entity(parent))
      .map(|parent| parent.global_transform)
      .unwrap_or(Mat4::IDENTITY);
    let world = Mat4::from_rotation_translation(state.rotation, state.position);
    let local = parent_global.inverse() * world;
    let (_, rotation, translation) = local.to_scale_rotation_translation();

    if let Some(entity) = scene.entity_mut(body.entity) {
      entity.transform.position = translation;
      entity.transform.set_rotation_quat(rotation);
      // Physics owns these bodies; any authored angular velocity would fight
      // the solver every frame.
      entity.transform.angular_velocity = Vec3::ZERO;
    }
  }

  // Refresh children of moved bodies before rendering.
  scene.update(0.0);
}
