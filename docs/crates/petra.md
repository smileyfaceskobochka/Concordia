# petra

`crates/petra/src/lib.rs` (126 lines) — windowing and input. The original engine used SDL3; this crate provides the same small surface area on top of `winit` 0.30.

## Purpose

- Create the main engine window.
- Accumulate per-frame keyboard and mouse state.
- Manage a first-person "viewing mode" with cursor capture.

## Public API

```rust
/// Create the main engine window.
pub fn create_window(
  event_loop: &winit::event_loop::ActiveEventLoop,
  title: &str,
  width: f64,
  height: f64,
) -> winit::window::Window;

/// Accumulated per-frame keyboard and mouse state.
pub struct Input {
  // private: held: HashSet<KeyCode>, pressed: HashSet<KeyCode>,
  //          mouse_delta: Vec2, captured: bool
}

impl Input {
  pub fn on_window_event(&mut self, event: &WindowEvent);
  pub fn on_device_event(&mut self, event: &DeviceEvent);
  pub fn held(&self, key: KeyCode) -> bool;      // continuous
  pub fn pressed(&self, key: KeyCode) -> bool;   // this frame only
  pub fn mouse_delta(&self) -> Vec2;
  pub fn is_captured(&self) -> bool;
  pub fn set_capture(&mut self, window: &Window, captured: bool);
  /// Call once at the end of every frame.
  pub fn end_frame(&mut self);
}
```

The crate also re-exports the whole `winit` crate (`pub use winit;`) so consumers such as `nucleus` and `vigil` need no direct `winit` dependency.

## Behaviour

- Keyboard events are only recorded for `PhysicalKey::Code` and non-repeat events.
- Mouse deltas come from `DeviceEvent::MouseMotion` and accumulate only while `captured` is true.
- **Clicking the viewport** is the natural way into viewing mode: a mouse press on the window sets `captured = true` (the egui overlay still intercepts its own clicks first, because `nucleus` forwards events to `vigil::Overlay` and only feeds unconsumed ones to `Input`). `Escape` leaves it — handled by `nucleus`.
- `set_capture` locks the cursor (`CursorGrabMode::Locked`, falling back to `Confined` on failure) and hides it; releasing restores both.
- `end_frame` clears `pressed` and zeroes `mouse_delta`; `nucleus` calls it at the end of `draw_frame`.

## Interactions

- `nucleus` drives the event loop (`ApplicationHandler`) and forwards events here.
- `vigil` consumes `petra::winit` events through `egui-winit` before input reaches the camera.

## Constraints

- `#![forbid(unsafe_code)]`. All window/platform unsafe lives inside `winit` itself.
