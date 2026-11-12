# vista

`crates/vista/src/lib.rs` (146 lines) — the first-person camera. A direct port of the original `Vista::Camera`: yaw/pitch Euler angles in degrees, a right-handed view matrix, and a Vulkan-flipped projection.

## Purpose

- Own the view/projection state shared by every pipeline.
- Move with keyboard and mouse input during viewing mode.

## Key type

```rust
pub struct Camera {
  // private: eye, front, up, right, world_up, yaw, pitch,
  //          fov, aspect, near, far
  pub move_speed: f32,        // default 5.0
  pub mouse_sensitivity: f32, // default 0.1
}
```

## Methods

| Method | Notes |
| --- | --- |
| `new()` | Default: eye `(0, 0, 2)`, yaw `-90°`, pitch `0°`, fov `45°`, near `0.1`, far `100`. |
| `set_perspective(fov_deg, aspect, near, far)` | Replaced on window resize by `nucleus`. |
| `look_at(eye, target, up)` | Derives `front`, and converts to `pitch = asin(front.y)`, `yaw = atan2(front.z, front.x)`. |
| `process_keyboard(forward, backward, left, right, up, down, delta_time)` | WASD + Space/Shift style movement along `front`/`right`/`world_up` at `move_speed * dt`. |
| `process_mouse(delta: Vec2)` | Yaw += x, pitch −= y (clamped ±89°), scaled by `mouse_sensitivity`. |
| `view()` | `glam::camera::rh::view::look_at_mat4(eye, eye + front, up)` — right-handed. |
| `projection()` | `glam::camera::rh::proj::opengl::perspective(...)` with **`proj.y_axis.y *= -1.0`** applied. |
| `position()`, `front()`, `aspect()` | Accessors used by the UBO upload and the stats overlay. |

## Notable design decisions

- **Flipped-Y projection:** Vulkan's clip space has Y pointing down while GLM/OpenGL has it pointing up, so `projection()` negates the Y axis of the perspective matrix (`crates/vista/src/lib.rs:128-133`). Without this every image would be mirrored vertically.
- The camera is right-handed (`glam` `rh` camera module), and yaw/pitch are kept in degrees for easy editing in the inspector and scene files.
- Basis vectors are recomputed with `basis::safe_normalize` after every yaw/pitch change, so degenerate pitch clamping never produces zero-length axes.

## Interactions

- `basis` — math types and `safe_normalize`.
- `nucleus` — owns the camera, feeds `process_keyboard`/`process_mouse` from `petra::Input` during captured mode, and uploads `view()`/`projection()` into `GlobalUniforms`.
- `vigil` — shows position/front in the stats window and edits `move_speed`/`mouse_sensitivity` through `DebugStats` mutable references.
