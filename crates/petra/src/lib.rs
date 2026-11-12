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
