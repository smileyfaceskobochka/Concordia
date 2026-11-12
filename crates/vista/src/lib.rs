//! `vista` — the first person camera.
//!
//! A direct port of `Vista::Camera`: yaw/pitch Euler angles in degrees, a
//! right-handed view matrix and a Vulkan-flipped projection.

#![forbid(unsafe_code)]

use basis::{Mat4, Vec2, Vec3};
use glam::camera::rh::{proj::opengl, view};

#[derive(Clone, Debug)]
pub struct Camera {
  eye: Vec3,
  front: Vec3,
  up: Vec3,
  right: Vec3,
  world_up: Vec3,

  yaw: f32,
  pitch: f32,

  fov: f32,
  aspect: f32,
  near: f32,
  far: f32,

  pub move_speed: f32,
  pub mouse_sensitivity: f32,
}

impl Default for Camera {
  fn default() -> Self {
    Self {
      eye: Vec3::new(0.0, 0.0, 2.0),
      front: Vec3::new(0.0, 0.0, -1.0),
      up: Vec3::Y,
      right: Vec3::X,
      world_up: Vec3::Y,
      yaw: -90.0,
      pitch: 0.0,
      fov: 45.0,
      aspect: 1.0,
      near: 0.1,
      far: 100.0,
      move_speed: 5.0,
      mouse_sensitivity: 0.1,
    }
  }
}

impl Camera {
  pub fn new() -> Self {
    let mut camera = Self::default();
    camera.update_vectors();
    camera
  }

  pub fn set_perspective(&mut self, fov_deg: f32, aspect: f32, near: f32, far: f32) {
    self.fov = fov_deg;
    self.aspect = aspect;
    self.near = near;
    self.far = far;
  }

  pub fn look_at(&mut self, eye: Vec3, target: Vec3, up: Vec3) {
    self.eye = eye;
    self.front = basis::safe_normalize(target - eye);
    self.world_up = up;
    self.pitch = self.front.y.asin().to_degrees();
    self.yaw = self.front.z.atan2(self.front.x).to_degrees();
    self.update_vectors();
  }

  pub fn process_keyboard(
    &mut self,
    forward: bool,
    backward: bool,
    left: bool,
    right: bool,
    up: bool,
    down: bool,
    delta_time: f32,
  ) {
    let velocity = self.move_speed * delta_time;
    if forward {
      self.eye += self.front * velocity;
    }
    if backward {
      self.eye -= self.front * velocity;
    }
    if left {
      self.eye -= self.right * velocity;
    }
    if right {
      self.eye += self.right * velocity;
    }
    if up {
      self.eye += self.world_up * velocity;
    }
    if down {
      self.eye -= self.world_up * velocity;
    }
  }

  pub fn process_mouse(&mut self, delta: Vec2) {
    self.yaw += delta.x * self.mouse_sensitivity;
    self.pitch -= delta.y * self.mouse_sensitivity;
    self.pitch = self.pitch.clamp(-89.0, 89.0);
    self.update_vectors();
  }

  fn update_vectors(&mut self) {
    let (sin_yaw, cos_yaw) = self.yaw.to_radians().sin_cos();
    let (sin_pitch, cos_pitch) = self.pitch.to_radians().sin_cos();
    self.front = basis::safe_normalize(Vec3::new(
      cos_yaw * cos_pitch,
      sin_pitch,
      sin_yaw * cos_pitch,
    ));
    self.right = basis::safe_normalize(self.front.cross(self.world_up));
    self.up = basis::safe_normalize(self.right.cross(self.front));
  }

  pub fn view(&self) -> Mat4 {
    view::look_at_mat4(self.eye, self.eye + self.front, self.up)
  }

  pub fn projection(&self) -> Mat4 {
    let mut proj = opengl::perspective(self.fov.to_radians(), self.aspect, self.near, self.far);
    // Vulkan's clip space has Y pointing down, GLM has it pointing up.
    proj.y_axis.y *= -1.0;
    proj
  }

  pub fn position(&self) -> Vec3 {
    self.eye
  }

  pub fn front(&self) -> Vec3 {
    self.front
  }

  pub fn aspect(&self) -> f32 {
    self.aspect
  }
}
