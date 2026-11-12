//! `petra` — windowing and input.
//!
//! The original engine used SDL3.  This crate provides the same small surface
//! area on top of winit: a window factory, accumulated input state, and a
//! first-person mouse capture mode.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use glam::Vec2;
use winit::{
  dpi::LogicalSize,
  event::{DeviceEvent, ElementState, KeyEvent, WindowEvent},
  keyboard::{KeyCode, PhysicalKey},
  window::{CursorGrabMode, Window},
};

pub use winit;

/// Create the main engine window.
pub fn create_window(
  event_loop: &winit::event_loop::ActiveEventLoop,
  title: &str,
  width: f64,
  height: f64,
) -> winit::window::Window {
  event_loop
    .create_window(
      winit::window::WindowAttributes::default()
        .with_title(title)
        .with_inner_size(LogicalSize::new(width, height)),
    )
    .expect("failed to create window")
}

/// Accumulated per-frame keyboard and mouse state.
#[derive(Default)]
pub struct Input {
  held: HashSet<KeyCode>,
  pressed: HashSet<KeyCode>,
  mouse_delta: Vec2,
  captured: bool,
}

impl Input {
  pub fn on_window_event(&mut self, event: &WindowEvent) {
    if let WindowEvent::KeyboardInput {
      event:
        KeyEvent {
          physical_key: PhysicalKey::Code(code),
          state,
          repeat: false,
          ..
        },
      ..
    } = event
    {
      match state {
        ElementState::Pressed => {
          self.held.insert(*code);
          self.pressed.insert(*code);
        }
        ElementState::Released => {
          self.held.remove(code);
        }
      }
    }

    if let WindowEvent::MouseInput {
      state: ElementState::Pressed,
      ..
    } = event
      && !self.captured
    {
      // Clicking the viewport is the natural way into viewing mode in the
      // Rust port; the egui overlay can still intercept its own clicks.
      self.captured = true;
    }
  }

  pub fn on_device_event(&mut self, event: &DeviceEvent) {
    if let DeviceEvent::MouseMotion { delta } = event
      && self.captured
    {
      self.mouse_delta.x += delta.0 as f32;
      self.mouse_delta.y += delta.1 as f32;
    }
  }

  pub fn held(&self, key: KeyCode) -> bool {
    self.held.contains(&key)
  }

  pub fn pressed(&self, key: KeyCode) -> bool {
    self.pressed.contains(&key)
  }

  pub fn mouse_delta(&self) -> Vec2 {
    self.mouse_delta
  }

  pub fn is_captured(&self) -> bool {
    self.captured
  }

  /// Enter or leave first-person viewing mode.
  pub fn set_capture(&mut self, window: &Window, captured: bool) {
    self.captured = captured;
    if captured {
      if window.set_cursor_grab(CursorGrabMode::Locked).is_err() {
        let _ = window.set_cursor_grab(CursorGrabMode::Confined);
      }
      window.set_cursor_visible(false);
    } else {
      let _ = window.set_cursor_grab(CursorGrabMode::None);
      window.set_cursor_visible(true);
    }
  }

  /// Call once at the end of every frame.
  pub fn end_frame(&mut self) {
    self.pressed.clear();
    self.mouse_delta = Vec2::ZERO;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use winit::event::{DeviceId, ElementState, MouseButton};

  // NOTE: synthetic `WindowEvent::KeyboardInput` events cannot be built in
  // winit 0.30 (the `KeyEvent` struct carries a private
  // `platform_specific` field and exposes no constructor), so the
  // press/held/release transitions are exercised against the mouse path
  // and the capture flag, which only need constructible events.

  fn mouse_press() -> WindowEvent {
    WindowEvent::MouseInput {
      device_id: DeviceId::dummy(),
      state: ElementState::Pressed,
      button: MouseButton::Left,
    }
  }

  fn mouse_release() -> WindowEvent {
    WindowEvent::MouseInput {
      device_id: DeviceId::dummy(),
      state: ElementState::Released,
      button: MouseButton::Left,
    }
  }

  fn mouse_motion(x: f64, y: f64) -> DeviceEvent {
    DeviceEvent::MouseMotion { delta: (x, y) }
  }

  #[test]
  fn mouse_press_enters_capture_mode_and_release_keeps_it() {
    let mut input = Input::default();
    assert!(!input.is_captured());

    // Clicking the viewport enters capture mode without needing a Window.
    input.on_window_event(&mouse_press());
    assert!(input.is_captured());

    // Releasing the button does not leave capture mode.
    input.on_window_event(&mouse_release());
    assert!(input.is_captured());

    // Pressing again while captured is a no-op.
    input.on_window_event(&mouse_press());
    assert!(input.is_captured());
  }

  #[test]
  fn mouse_delta_accumulates_only_while_captured() {
    let mut input = Input::default();

    // Uncaptured: raw mouse motion never accumulates.
    input.on_device_event(&mouse_motion(1.5, -2.5));
    assert_eq!(input.mouse_delta(), Vec2::ZERO);

    input.on_window_event(&mouse_press());

    // Captured: deltas accumulate across device events.
    input.on_device_event(&mouse_motion(1.0, 2.0));
    input.on_device_event(&mouse_motion(0.25, -1.0));
    let delta = input.mouse_delta();
    assert!((delta.x - 1.25).abs() < 1e-6, "x = {}", delta.x);
    assert!((delta.y - 1.0).abs() < 1e-6, "y = {}", delta.y);
  }

  #[test]
  fn end_frame_resets_the_mouse_delta_but_keeps_capture() {
    let mut input = Input::default();
    input.on_window_event(&mouse_press());
    input.on_device_event(&mouse_motion(3.0, 4.0));

    input.end_frame();
    assert_eq!(input.mouse_delta(), Vec2::ZERO);
    assert!(input.is_captured(), "capture mode survives the frame");
  }

  #[test]
  fn a_fresh_input_reports_no_delta_and_no_capture() {
    let input = Input::default();
    assert_eq!(input.mouse_delta(), Vec2::ZERO);
    assert!(!input.is_captured());
  }
}
