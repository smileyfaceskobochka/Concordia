# vista

`crates/vista/src/lib.rs` (308 lines) — the first-person camera. One public type, `Camera`, holding yaw/pitch Euler angles in degrees, the position and basis vectors, and the perspective parameters. It produces a right-handed view matrix and an OpenGL-convention perspective matrix with **Y negated** for Vulkan clip space. Dependencies: `basis` (which re-exports `glam` and the `Mat4`/`Vec2`/`Vec3` aliases) and `glam` directly for `glam::camera::rh`.

## Purpose

- Own all camera state (eye, front/up/right, yaw/pitch, fov/aspect/near/far).
- Derive view and projection matrices for the uniform buffer upload.
- Move and look around from keyboard/mouse input while viewing mode is captured.

## Public API

```rust
#[derive(Clone, Debug)]
pub struct Camera {
  // private: eye, front, up, right, world_up, yaw, pitch,
  //          fov, aspect, near, far
  pub move_speed: f32,        // default 5.0
  pub mouse_sensitivity: f32, // default 0.1
}

impl Default for Camera { /* see the defaults table */ }

impl Camera {
  pub fn new() -> Self;                                    // default + basis update
  pub fn near(&self) -> f32;                               // positive distance
  pub fn far(&self) -> f32;                                // positive distance
  pub fn set_perspective(&mut self, fov_deg: f32, aspect: f32, near: f32, far: f32);
  pub fn look_at(&mut self, eye: Vec3, target: Vec3, up: Vec3);
  pub fn process_keyboard(
    &mut self,
    forward: bool, backward: bool, left: bool, right: bool,
    up: bool, down: bool, delta_time: f32,
  );
  pub fn process_mouse(&mut self, delta: Vec2);
  pub fn view(&self) -> Mat4;
  pub fn projection(&self) -> Mat4;
  pub fn position(&self) -> Vec3;
  pub fn front(&self) -> Vec3;
  pub fn aspect(&self) -> f32;

  fn update_vectors(&mut self); // private
}
```

`Default` values: eye `(0, 0, 2)`, front `(0, 0, -1)`, up/world_up `Y`, right `X`, yaw `-90°`, pitch `0°`, fov `45°`, aspect `1.0`, near `0.1`, far `100`, `move_speed 5.0`, `mouse_sensitivity 0.1`. `new()` is `default()` followed by `update_vectors()`, so the basis is consistent before the first `set_perspective`.

`set_perspective` only stores the four values — there is no separate aspect setter, so a resize must call it with a freshly computed aspect ratio.

`look_at` is the only way to place the camera: it stores `eye`, sets `front = safe_normalize(target - eye)`, replaces `world_up` with `up`, then **derives the angles back** from the direction (`pitch = asin(front.y)`, `yaw = atan2(front.z, front.x)`, both in degrees) and rebuilds the basis. The passed `up` therefore controls roll, not the initial `up` vector; yaw/pitch remain the single source of truth after the call.

## Design

### Basis and angles

`update_vectors` reconstructs everything from yaw/pitch in degrees:

```rust
front = safe_normalize(vec3(cos yaw * cos pitch, sin pitch, sin yaw * cos pitch));
right = safe_normalize(front.cross(world_up));
up    = safe_normalize(right.cross(front));
```

So `front` is the primary quantity, `right` is `front × world_up`, and `up` closes the orthonormal frame. `process_mouse(delta)` does `yaw += delta.x * sensitivity`, `pitch -= delta.y * sensitivity` (positive `delta.y` looks down, since winit reports Y down), clamps pitch to `±89°`, and rebuilds the basis. `process_keyboard` translates by `move_speed * delta_time` along `front`/`right`, and along **world** up (`world_up`, not the pitched `up`) for the up/down pair.

### View matrix

`view()` is `glam::camera::rh::view::look_at_mat4(eye, eye + front, up)` — a right-handed look-at, i.e. the camera looks down its local `-Z`.

### Projection and the Vulkan Y flip

```rust
pub fn projection(&self) -> Mat4 {
  let mut proj = opengl::perspective(self.fov.to_radians(), self.aspect, self.near, self.far);
  // Vulkan's clip space has Y pointing down, GLM has it pointing up.
  proj.y_axis.y *= -1.0;
  proj
}
```

`glam`'s `rh::proj::opengl::perspective` documents its output as Y-up with **Z in `[-1, 1]`**; only the Y scale is negated here, so Vulkan screen space gets Y down while depth keeps the GL range. `glam` also ships a `vulkan` projection module, which this crate does not use.

### Edge cases

`basis::safe_normalize` returns `Vec3::ZERO` (not a fallback) for input shorter than `1e-10`, so degenerate input propagates instead of being repaired:

- `process_mouse` can never make `front` parallel to `world_up` because pitch is clamped at `±89°`, so the clamped path always yields a usable frame.
- `look_at` does **not** clamp: aiming straight up or down (e.g. `look_at(eye, eye + Y, Y)`) leaves `front ∥ world_up`, so `front × world_up` underflows, `right` and `up` become `Vec3::ZERO`, and the view matrix is singular. `target == eye` is harmless — the zero `front` degenerates to `yaw = pitch = 0`, which `update_vectors` turns into `+X`.

## Tests

Nine unit tests in `mod tests` (lines 158–308), tolerance `1e-4`:

- `default_camera_looks_down_negative_z` — a fresh camera looks along `-Z`.
- `look_at_points_front_at_the_target` — including a 45°-up, 90°-yaw case.
- `view_rotation_is_orthonormal` — the 3×3 part's rows are unit length and orthogonal.
- `view_matrix_maps_eye_to_origin` — `view * (eye, 1) == (0, 0, 0, 1)`.
- `process_mouse_rotates_yaw_by_the_sensitivity` — `+100 px` at sensitivity `0.1` moves yaw from `-90°` to `-80°`.
- `process_mouse_clamps_pitch_to_89_degrees` — both directions.
- `process_keyboard_moves_along_front_and_world_up` — forward plus up with `dt = 1.0` moves to `(0, 5, -3)`.
- `look_at_stores_the_eye_position`.
- `set_perspective_stores_all_projection_parameters` — asserts `proj.y_axis.y == -f`, `proj.x_axis.x == f / aspect` (and that doubling the aspect halves it), plus the near/far `z_axis.z` and `w_axis.z` terms.

## Usage

`nucleus` owns the single `Camera`:

- Startup (`renderer.rs`): `Camera::new()`, `look_at((0.2, 1.5, 6.5), (0.9, 1.0, 0.0), Y)`, then `set_perspective(camera_fov, width / height, camera_near, camera_far)` with engine defaults `45.0 / 0.1 / 100.0`.
- Scene load (`scene.rs`): the RON `camera` block overrides the pose (`position`/`target`/`up`, falling back to a fixed indoor view) and `fov`/`near`/`far` (defaults `45.0 / 0.1 / 100.0`), then `set_perspective` is re-applied with the current aspect.
- Resize: `set_perspective` is called again with the new swapchain aspect.
- Per frame, only while `Input::is_captured()`: `process_keyboard(KeyW, KeyS, KeyA, KeyD, Space, ShiftLeft|ShiftRight, frame_time)` and `process_mouse(input.mouse_delta())`.
- Uniform upload: `view()` and `projection()` go into the per-frame global UBO as `to_cols_array_2d()` (column-major, matching the shader's `-matrix-layout-column-major`); `near()`/`far()` feed the cascade split calculation.
- `vigil` shows `position()`/`front()` in the stats window and writes `move_speed` (0.1–50) and `mouse_sensitivity` (0.01–1.0) directly through its public fields.

## Interactions

- `basis` — `Mat4`/`Vec2`/`Vec3` aliases and `safe_normalize`.
- `glam` (`0.34`) — `camera::rh::view::look_at_mat4`, `camera::rh::proj::opengl::perspective`.
- `nucleus` — owns the camera, drives input, uploads the matrices, reads `near`/`far`.
- `vigil` — stats readouts and the two live sliders.

## Constraints

- `#![forbid(unsafe_code)]`; no dependencies beyond `basis` and `glam`.
- Angles are stored in **degrees** and only converted to radians inside `update_vectors`/`projection`; the inspector exposes them as degrees too.
- `aspect` defaults to `1.0` and is only ever set through `set_perspective`; forgetting to re-apply it on resize produces a stretched image.
- The camera has no collision, bounds, gravity or roll control: `process_keyboard` moves freely through geometry and `up` is always derived from `world_up`.
- Pitch is clamped only in `process_mouse`; `look_at` accepts any direction, including degenerate ones.
