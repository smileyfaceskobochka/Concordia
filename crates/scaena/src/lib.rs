//! `scaena` — the scene: authoring nodes on top of a `hecs` runtime.
//!
//! The engine deliberately keeps two layers:
//!
//! * **Nodes** are the authoring and spatial layer.  They are a traditional
//!   parent/children tree with local transforms, names and render/light
//!   components.  Level editing, serialization and relative transforms all
//!   happen here.  There are few of them and they are allowed to be "heavy".
//! * **`hecs` entities** are the execution layer.  Every node mirrors itself
//!   into an ECS entity carrying `LocalTransform`, `GlobalTransform`,
//!   `Renderable`, `PointLight` and hierarchy links.  Systems (transform
//!   propagation, render extraction, later particles/AI) operate on flat
//!   component storage.
//!
//! Nodes remain the source of truth for local transforms and authoring data.
//! [`Scene::update`] syncs them into the ECS, propagates world matrices there
//! and copies the results back for the inspector.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use basis::{EulerRot, Mat4, Quat, Vec3};
use hecs::World;
use memoria::{Material, MeshAsset};

/// Re-exported so the engine can talk about runtime entities without another
/// direct `hecs` dependency.
pub type EcsEntity = hecs::Entity;

/// Local transform plus the angular velocity used by the demo scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
  pub position: Vec3,
  pub rotation: Vec3,
  pub scale: Vec3,
  pub angular_velocity: Vec3,
}

impl Default for Transform {
  fn default() -> Self {
    Self {
      position: Vec3::ZERO,
      rotation: Vec3::ZERO,
      scale: Vec3::ONE,
      angular_velocity: Vec3::ZERO,
    }
  }
}

impl Transform {
  /// The rotation as a quaternion.  `rotation` itself stores
  /// `(pitch, yaw, roll)` so the inspector can show three familiar axes.
  pub fn rotation_quat(&self) -> Quat {
    Quat::from_euler(
      EulerRot::YXZ,
      self.rotation.y,
      self.rotation.x,
      self.rotation.z,
    )
  }

  pub fn set_rotation_quat(&mut self, rotation: Quat) {
    let (yaw, pitch, roll) = rotation.to_euler(EulerRot::YXZ);
    self.rotation = Vec3::new(pitch, yaw, roll);
  }

  pub fn local_matrix(&self) -> Mat4 {
    Mat4::from_scale_rotation_translation(self.scale, self.rotation_quat(), self.position)
  }
}

/// Punctual light kinds supported by the forward light array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
  /// Shines along the node's local `-Z`; no position falloff.
  Directional,
  /// Omnidirectional, inverse-square falloff.
  Point,
  /// Cone cut out of a point light along the node's local `-Z`.
  Spot,
}

/// A light authored on a node and executed as an ECS component.  The renderer
/// packs all of a scene's lights into one storage-buffer array each frame, so
/// a scene may carry any number of these (capped by `MAX_LIGHTS` in
/// `nucleus`).
///
/// Spot and directional lights aim along the node's local `-Z`; rotating the
/// node rotates the light, matching Godot's `SpotLight3D`/`DirectionalLight3D`.
#[derive(Clone, Copy, Debug)]
pub struct Light {
  pub kind: LightKind,
  pub color: Vec3,
  pub intensity: f32,
  /// Distance falloff cutoff for point/spot lights; `0.0` = no cutoff.
  pub range: f32,
  /// Spot inner cone half-angle in degrees (fully lit).
  pub inner_degrees: f32,
  /// Spot outer cone half-angle in degrees (falloff to zero).
  pub outer_degrees: f32,
}

impl Light {
  pub fn point(color: Vec3, intensity: f32) -> Self {
    Self {
      kind: LightKind::Point,
      color,
      intensity,
      range: 0.0,
      inner_degrees: 0.0,
      outer_degrees: 0.0,
    }
  }

  pub fn spot(color: Vec3, intensity: f32, inner_degrees: f32, outer_degrees: f32, range: f32) -> Self {
    Self {
      kind: LightKind::Spot,
      color,
      intensity,
      range,
      inner_degrees,
      outer_degrees,
    }
  }

  pub fn directional(color: Vec3, intensity: f32) -> Self {
    Self {
      kind: LightKind::Directional,
      color,
      intensity,
      range: 0.0,
      inner_degrees: 0.0,
      outer_degrees: 0.0,
    }
  }
}

/// Backwards-compatible alias for the point-light era.
pub type PointLight = Light;

/// The property an animation channel drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationPath {
  Translation,
  Rotation,
  Scale,
}

/// Sampled keyframe data for one animation channel.
pub enum AnimationValues {
  Translations(Vec<Vec3>),
  Rotations(Vec<Quat>),
  Scales(Vec<Vec3>),
}

/// An animation channel bound to a scene node.
pub struct AnimationChannel {
  pub node: usize,
  pub path: AnimationPath,
  pub times: Vec<f32>,
  pub values: AnimationValues,
  pub step: bool,
}

/// A complete animation clip.
pub struct AnimationClip {
  pub name: String,
  pub duration: f32,
  pub channels: Vec<AnimationChannel>,
}

/// Playback state for the scene's active clip.
pub struct AnimationPlayer {
  pub clip: Option<usize>,
  pub time: f32,
  pub speed: f32,
  pub playing: bool,
  pub looping: bool,
}

impl Default for AnimationPlayer {
  fn default() -> Self {
    Self {
      clip: None,
      time: 0.0,
      speed: 1.0,
      playing: true,
      looping: true,
    }
  }
}

/// A single authoring node.
pub struct Entity {
  pub name: String,
  pub transform: Transform,

  pub parent: Option<usize>,
  pub children: Vec<usize>,
  pub global_transform: Mat4,

  /// Hides the actor and its descendants without removing anything.
  pub visible: bool,

  pub mesh: Option<Rc<MeshAsset>>,
  pub material: Option<Rc<RefCell<Material>>>,

  /// Optional light executed by the ECS layer.
  pub light: Option<PointLight>,
}

// ---------------------------------------------------------------------------
// ECS runtime components
// ---------------------------------------------------------------------------

/// Back-link from an ECS entity to its authoring node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeLink(pub usize);

/// Local transform mirrored from the node layer into the execution layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalTransform(pub Transform);

/// World-space transform produced by the ECS transform-propagation system.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalTransform(pub Mat4);

/// Parent ECS entity, or `None` for a root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcsParent(pub Option<hecs::Entity>);

/// Child ECS entities, kept in sync with the node hierarchy.
#[derive(Clone, Debug, Default)]
pub struct EcsChildren(pub Vec<hecs::Entity>);

/// Marker for nodes that should be extracted as a draw.
///
/// The mesh and material stay on the authoring node for now; GPU resources are
/// not `Send + Sync`, while `hecs` components are.  Moving stable resource IDs
/// into this component is the next step when the renderer gets a resource
/// table.
#[derive(Clone, Copy, Debug, Default)]
pub struct Renderable;

/// The scene graph plus its ECS execution world.
pub struct Scene {
  entities: Vec<Entity>,
  /// Node index -> ECS entity.  Kept parallel to `entities`.
  links: Vec<Option<hecs::Entity>>,
  /// Flat runtime storage for systems and render extraction.
  pub ecs: World,

  pub global_light_dir: Vec3,
  pub global_light_color: Vec3,
  pub animations: Vec<AnimationClip>,
  pub animation: AnimationPlayer,
}

impl Default for Scene {
  fn default() -> Self {
    Self {
      entities: Vec::new(),
      links: Vec::new(),
      ecs: World::new(),
      global_light_dir: Vec3::new(-0.5, -1.0, -0.2),
      global_light_color: Vec3::ONE,
      animations: Vec::new(),
      animation: AnimationPlayer::default(),
    }
  }
}

impl Scene {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn add_entity(&mut self, name: impl Into<String>, parent: Option<usize>) -> usize {
    let index = self.entities.len();
    let mut entity = Entity {
      name: name.into(),
      transform: Transform::default(),
      parent,
      children: Vec::new(),
      global_transform: Mat4::IDENTITY,
      visible: true,
      mesh: None,
      material: None,
      light: None,
    };

    if let Some(parent) = parent
      && parent < index
    {
      self.entities[parent].children.push(index);
    } else {
      entity.parent = None;
    }

    self.entities.push(entity);
    self.spawn_ecs(index);
    index
  }

  fn spawn_ecs(&mut self, index: usize) {
    let parent = self.entities[index]
      .parent
      .and_then(|parent| self.links.get(parent).copied().flatten());
    let entity = self.ecs.spawn((
      NodeLink(index),
      LocalTransform(self.entities[index].transform),
      GlobalTransform(self.entities[index].global_transform),
      EcsParent(parent),
      EcsChildren::default(),
    ));

    if let Some(parent) = parent
      && let Ok(mut children) = self.ecs.get::<&mut EcsChildren>(parent)
    {
      children.0.push(entity);
    }

    if index < self.links.len() {
      self.links[index] = Some(entity);
    } else {
      self.links.push(Some(entity));
    }
  }

  pub fn clear(&mut self) {
    self.entities.clear();
    self.links.clear();
    self.ecs.clear();
    self.animations.clear();
    self.animation = AnimationPlayer::default();
  }

  /// The ECS entity backing a node, if it still exists.
  pub fn ecs_entity(&self, index: usize) -> Option<hecs::Entity> {
    self.links.get(index).copied().flatten()
  }

  /// Register a clip and return its index.
  pub fn add_animation(&mut self, clip: AnimationClip) -> usize {
    let index = self.animations.len();
    self.animations.push(clip);
    index
  }

  /// Make `index` the active clip and restart it.
  pub fn play_animation(&mut self, index: usize) {
    if index < self.animations.len() {
      self.animation.clip = Some(index);
      self.animation.time = 0.0;
      self.animation.playing = true;
    }
  }

  pub fn active_animation(&self) -> Option<&AnimationClip> {
    self
      .animation
      .clip
      .and_then(|index| self.animations.get(index))
  }

  pub fn entities(&self) -> &[Entity] {
    &self.entities
  }

  pub fn entities_mut(&mut self) -> &mut [Entity] {
    &mut self.entities
  }

  pub fn entity(&self, index: usize) -> Option<&Entity> {
    self.entities.get(index)
  }

  pub fn entity_mut(&mut self, index: usize) -> Option<&mut Entity> {
    self.entities.get_mut(index)
  }

  pub fn len(&self) -> usize {
    self.entities.len()
  }

  /// `true` when neither the actor nor any of its ancestors is hidden.
  pub fn is_visible(&self, index: usize) -> bool {
    let mut current = Some(index);
    while let Some(index) = current {
      let Some(entity) = self.entities.get(index) else {
        return false;
      };
      if !entity.visible {
        return false;
      }
      current = entity.parent;
    }
    true
  }

  pub fn is_empty(&self) -> bool {
    self.entities.is_empty()
  }

  /// The first point light authored in the scene, with its world position.
  ///
  /// Kept for the inspector; the renderer itself walks every `Light`
  /// component when building the per-frame light array.
  pub fn primary_point_light(&self) -> Option<(Vec3, PointLight)> {
    let mut lights = self.ecs.query::<(&GlobalTransform, &PointLight)>();
    lights
      .iter()
      .next()
      .map(|(global, light)| (global.0.w_axis.truncate(), *light))
  }

  /// Advance rotations, sample the active animation, propagate world matrices
  /// through the ECS layer, then copy the results back to the nodes.
  pub fn update(&mut self, delta_time: f32) {
    self.advance_animation(delta_time);

    for entity in &mut self.entities {
      entity.transform.rotation += entity.transform.angular_velocity * delta_time;
    }

    self.apply_animation();
    self.sync_components();
    self.propagate_transforms();
    self.read_back_transforms();
  }

  /// Push node authoring data into ECS components.
  fn sync_components(&mut self) {
    for (index, node) in self.entities.iter().enumerate() {
      let Some(ecs) = self.links[index] else {
        continue;
      };
      let _ = self.ecs.insert_one(ecs, LocalTransform(node.transform));

      if node.mesh.is_some() && node.material.is_some() {
        let _ = self.ecs.insert_one(ecs, Renderable);
      } else {
        let _ = self.ecs.remove_one::<Renderable>(ecs);
      }

      if let Some(light) = node.light {
        let _ = self.ecs.insert_one(ecs, light);
      } else {
        let _ = self.ecs.remove_one::<PointLight>(ecs);
      }
    }
  }

  /// Flat, cache-friendly world-matrix propagation over the ECS hierarchy.
  fn propagate_transforms(&mut self) {
    let roots: Vec<hecs::Entity> = self
      .entities
      .iter()
      .enumerate()
      .filter(|(_, entity)| entity.parent.is_none())
      .filter_map(|(index, _)| self.links[index])
      .collect();

    for root in roots {
      self.propagate_node(root, Mat4::IDENTITY);
    }
  }

  fn propagate_node(&mut self, entity: hecs::Entity, parent_global: Mat4) {
    let local = self
      .ecs
      .get::<&LocalTransform>(entity)
      .map(|transform| transform.0.local_matrix())
      .unwrap_or(Mat4::IDENTITY);
    let global = parent_global * local;

    if let Ok(mut transform) = self.ecs.get::<&mut GlobalTransform>(entity) {
      transform.0 = global;
    }

    let children = self
      .ecs
      .get::<&EcsChildren>(entity)
      .map(|children| children.0.clone())
      .unwrap_or_default();
    for child in children {
      self.propagate_node(child, global);
    }
  }

  fn read_back_transforms(&mut self) {
    for (index, node) in self.entities.iter_mut().enumerate() {
      let Some(ecs) = self.links[index] else {
        continue;
      };
      if let Ok(global) = self.ecs.get::<&GlobalTransform>(ecs) {
        node.global_transform = global.0;
      }
    }
  }

  fn advance_animation(&mut self, delta_time: f32) {
    let Some(clip) = self
      .animation
      .clip
      .and_then(|index| self.animations.get(index))
    else {
      return;
    };
    let duration = clip.duration.max(0.0);

    if !self.animation.playing {
      return;
    }

    self.animation.time += delta_time * self.animation.speed;

    if self.animation.looping && duration > 0.0 {
      self.animation.time = self.animation.time.rem_euclid(duration);
    } else {
      self.animation.time = self.animation.time.clamp(0.0, duration);
      if self.animation.time >= duration {
        self.animation.playing = false;
      }
    }
  }

  fn apply_animation(&mut self) {
    let Some(index) = self.animation.clip else {
      return;
    };
    let Some(clip) = self.animations.get(index) else {
      return;
    };
    let time = self.animation.time;
    let entities = &mut self.entities;

    for channel in &clip.channels {
      let Some(entity) = entities.get_mut(channel.node) else {
        continue;
      };
      if channel.times.is_empty() {
        continue;
      }

      let (first, second, blend) = keyframe_pair(&channel.times, time, channel.step);
      match &channel.values {
        AnimationValues::Translations(values) => {
          if let (Some(a), Some(b)) = (values.get(first), values.get(second)) {
            entity.transform.position = a.lerp(*b, blend);
          }
        }
        AnimationValues::Rotations(values) => {
          if let (Some(a), Some(b)) = (values.get(first), values.get(second)) {
            entity.transform.set_rotation_quat(a.slerp(*b, blend));
          }
        }
        AnimationValues::Scales(values) => {
          if let (Some(a), Some(b)) = (values.get(first), values.get(second)) {
            entity.transform.scale = a.lerp(*b, blend);
          }
        }
      }
    }
  }
}

/// Find the two keyframes around `time` and the interpolation factor between
/// them.  `step` interpolation keeps the first keyframe's value.
fn keyframe_pair(times: &[f32], time: f32, step: bool) -> (usize, usize, f32) {
  let last = times.len() - 1;
  if time <= times[0] {
    return (0, 0, 0.0);
  }
  if time >= times[last] {
    return (last, last, 0.0);
  }

  let next = times.partition_point(|&key| key <= time);
  let first = next.saturating_sub(1);
  let second = next.min(last);
  if step {
    return (first, first, 0.0);
  }

  let span = times[second] - times[first];
  let blend = if span > f32::EPSILON {
    ((time - times[first]) / span).clamp(0.0, 1.0)
  } else {
    0.0
  };
  (first, second, blend)
}
