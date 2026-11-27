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
  /// The configured near plane (positive distance).
  pub fn near(&self) -> f32 {
    self.near
  }

  /// The configured far plane (positive distance).
  pub fn far(&self) -> f32 {
    self.far
  }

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

#[cfg(test)]
mod tests {
  use super::*;
  use basis::Vec4;

  const TOLERANCE: f32 = 1e-4;

  fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
      (actual - expected).abs() < TOLERANCE,
      "{what}: {actual} vs {expected}"
    );
  }

  #[test]
  fn default_camera_looks_down_negative_z() {
    let camera = Camera::new();
    let front = camera.front();
    assert!(front.x.abs() < TOLERANCE);
    assert!(front.y.abs() < TOLERANCE);
    assert!((front.z + 1.0).abs() < TOLERANCE);
  }

  #[test]
  fn look_at_points_front_at_the_target() {
    let mut camera = Camera::new();
    camera.look_at(Vec3::new(0.0, 0.0, 2.0), Vec3::ZERO, Vec3::Y);
    assert_close(camera.front().z, -1.0, "front z");

    // 45 degrees up and 90 degrees yaw: yaw = atan2(1, 0) = 90 degrees.
    let mut camera = Camera::new();
    camera.look_at(Vec3::new(0.0, 0.0, 2.0), Vec3::new(0.0, 1.0, 3.0), Vec3::Y);
    let front = camera.front();
    assert_close(front.x, 0.0, "front x");
    assert_close(front.y, 45f32.to_radians().sin(), "front y");
    assert_close(front.z, 45f32.to_radians().sin(), "front z");
  }

  #[test]
  fn view_rotation_is_orthonormal() {
    let mut camera = Camera::new();
    camera.look_at(Vec3::new(3.0, 4.0, 5.0), Vec3::ZERO, Vec3::Y);
    let view = camera.view();

    // The 3x3 rotation part of the view matrix is built from the
    // right/up/front basis, so its rows must be unit length and orthogonal.
    let columns = [
      Vec3::new(view.x_axis.x, view.x_axis.y, view.x_axis.z),
      Vec3::new(view.y_axis.x, view.y_axis.y, view.y_axis.z),
      Vec3::new(view.z_axis.x, view.z_axis.y, view.z_axis.z),
    ];
    for row in 0..3 {
      let axis = Vec3::new(columns[0][row], columns[1][row], columns[2][row]);
      assert_close(axis.length(), 1.0, "row length");
      for column in (row + 1)..3 {
        let other = Vec3::new(columns[0][column], columns[1][column], columns[2][column]);
        assert!(
          axis.dot(other).abs() < TOLERANCE,
          "rows {row}/{column} not orthogonal"
        );
      }
    }
  }

  #[test]
  fn view_matrix_maps_eye_to_origin() {
    let mut camera = Camera::new();
    let eye = Vec3::new(2.0, -3.0, 7.0);
    camera.look_at(eye, Vec3::new(-5.0, 1.0, 2.0), Vec3::Y);

    let mapped = camera.view() * Vec4::new(eye.x, eye.y, eye.z, 1.0);
    assert!(mapped.x.abs() < TOLERANCE);
    assert!(mapped.y.abs() < TOLERANCE);
    assert!(mapped.z.abs() < TOLERANCE);
    assert_close(mapped.w, 1.0, "w");
  }

  #[test]
  fn process_mouse_rotates_yaw_by_the_sensitivity() {
    let mut camera = Camera::new();
    camera.process_mouse(Vec2::new(100.0, 0.0));

    // yaw: -90 + 100 * 0.1 = -80 degrees, pitch unchanged.
    let yaw = -80f32.to_radians();
    let front = camera.front();
    assert_close(front.x, yaw.cos(), "front x");
    assert_close(front.y, 0.0, "front y");
    assert_close(front.z, yaw.sin(), "front z");
  }

  #[test]
  fn process_mouse_clamps_pitch_to_89_degrees() {
    let mut camera = Camera::new();
    // Positive dy pitches up: 0 - (-10000 * 0.1) clamps to +89 degrees.
    camera.process_mouse(Vec2::new(0.0, -10_000.0));
    assert_close(camera.front().y, 89f32.to_radians().sin(), "pitch up");

    // Negative dy pitches down: 89 - 1000 clamps to -89 degrees.
    camera.process_mouse(Vec2::new(0.0, 10_000.0));
    assert_close(camera.front().y, -89f32.to_radians().sin(), "pitch down");
  }

  #[test]
  fn process_keyboard_moves_along_front_and_world_up() {
    let mut camera = Camera::new();
    camera.process_keyboard(true, false, false, false, true, false, 1.0);

    // move_speed 5: forward along -Z and one unit up.
    let position = camera.position();
    assert!(position.x.abs() < TOLERANCE);
    assert_close(position.y, 5.0, "position y");
    assert_close(position.z, -3.0, "position z");
  }

  #[test]
  fn look_at_stores_the_eye_position() {
    let mut camera = Camera::new();
    let eye = Vec3::new(1.0, 2.0, 3.0);
    camera.look_at(eye, Vec3::ZERO, Vec3::Y);
    assert_eq!(camera.position(), eye);
  }

  #[test]
  fn set_perspective_stores_all_projection_parameters() {
    let mut camera = Camera::new();
    camera.set_perspective(60.0, 2.0, 0.5, 50.0);
    assert_eq!(camera.aspect(), 2.0);

    let projection = camera.projection();
    let f = 1.0 / (60f32.to_radians() * 0.5).tan();
    // Vulkan flip: the y scale is negated relative to the OpenGL convention.
    assert_close(projection.y_axis.y, -f, "fov");
    assert_close(projection.x_axis.x, f / 2.0, "aspect");
    assert_close(
      projection.z_axis.z,
      (50.0 + 0.5) / (0.5 - 50.0),
      "near/far depth",
    );
    assert_close(
      projection.w_axis.z,
      (2.0 * 50.0 * 0.5) / (0.5 - 50.0),
      "near/far offset",
    );

    // Aspect handling: doubling the aspect halves the x scale.
    camera.set_perspective(60.0, 1.0, 0.5, 50.0);
    let square = camera.projection();
    assert_close(square.x_axis.x, f, "square aspect");
    assert_eq!(camera.aspect(), 1.0);
  }
}
