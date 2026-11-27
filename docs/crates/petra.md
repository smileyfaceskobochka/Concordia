# petra

`crates/petra/src/lib.rs` (212 lines) — windowing and input. The original engine used SDL3; this crate provides the same small surface area on top of `winit` 0.30 (0.30.13 in the workspace manifest), with `glam` for the mouse-delta type and no other dependencies.

## Purpose

- Create the main engine window.
- Accumulate per-frame keyboard and mouse state from raw window/device events.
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
#[derive(Default)]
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

`create_window` builds `WindowAttributes::default()` with the given title and a `LogicalSize` inner size, and panics with `failed to create window` if the platform refuses. `Input::default()` is the empty state: no keys held, no keys pressed, zero delta, not captured.

The crate re-exports the whole `winit` crate (`pub use winit;`), so consumers such as `nucleus` and `vigil` need no direct `winit` dependency and can name `petra::winit::event::WindowEvent` and friends.

## Behaviour

- **Keyboard**: only `WindowEvent::KeyboardInput` events whose `physical_key` is `PhysicalKey::Code` and whose `repeat` flag is `false` are recorded. `Pressed` inserts the code into both `held` and `pressed`; `Released` removes it from `held` only. Nothing is ignored because of capture state, so UI shortcuts can be read while viewing mode is active.
- **Mouse motion**: `DeviceEvent::MouseMotion` deltas accumulate into `mouse_delta` only while `captured` is true; uncaptured motion is dropped entirely.
- **Entering viewing mode**: a `WindowEvent::MouseInput` with `ElementState::Pressed` reaching `Input` while `captured` is false sets `captured = true`. The button is not inspected, so left, right or middle all work. Releasing does not leave capture mode, and pressing again while captured is a no-op.
- **Leaving viewing mode**: `set_capture(window, false)`. `Escape` is handled by `nucleus`, not by this crate.
- **`set_capture`**: stores the flag, then locks the cursor (`CursorGrabMode::Locked`, falling back to `Confined` if the platform rejects it) and hides it; releasing restores `CursorGrabMode::None` and shows the cursor. The flag is updated even if every platform call fails.
- **`end_frame`**: clears `pressed` and zeroes `mouse_delta`. `held` and `captured` survive the frame boundary by design.

## Tests

Four unit tests at the bottom of `crates/petra/src/lib.rs`:

- `mouse_press_enters_capture_mode_and_release_keeps_it` — press enters capture, release keeps it, pressing again is a no-op.
- `mouse_delta_accumulates_only_while_captured` — deltas are dropped before capture and summed after it.
- `end_frame_resets_the_mouse_delta_but_keeps_capture`.
- `a_fresh_input_reports_no_delta_and_no_capture`.

The keyboard path is untested: `winit` 0.30 cannot construct a synthetic `WindowEvent::KeyboardInput` (its `KeyEvent` carries a private `platform_specific` field and exposes no constructor), so the tests exercise only the mouse and capture paths. The test module notes this explicitly.

## Interactions

- `nucleus` drives the event loop (`ApplicationHandler`) and owns the single `petra::Input`:
  - `window_event` → `Engine::on_window_event`, which first offers the event to `vigil::Overlay`; only events the overlay did not consume are forwarded to `input.on_window_event`. A click that does reach `Input` therefore enters capture mode, while an overlay-handled click does not.
  - `Escape` while captured is intercepted before that forwarding: `set_capture(window, false)` runs and the event returns early.
  - `device_event` forwards every event to `input.on_device_event`.
  - `draw_frame` only moves the camera (WASD/Space/Shift plus `mouse_delta`) while `is_captured()`, lets the overlay flip a `capture_mouse` checkbox, applies any change with `set_capture`, and calls `input.end_frame()` before returning.
- `vigil` consumes `petra::winit` events through `egui-winit` first, which is what produces the "consumed" answer above.

## Constraints

- `#![forbid(unsafe_code)]`; all window/platform unsafe lives inside `winit` itself.
- One window per `Input` instance is assumed — `set_capture` needs the window passed in, and the crate keeps no window reference.
- Input is poll-based per frame: consumers must call `end_frame` exactly once at the end of a frame or `pressed`/`mouse_delta` will keep accumulating.
