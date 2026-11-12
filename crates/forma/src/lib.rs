//! `forma` — vertex and mesh data.
//!
//! Mirrors the original `Forma::Vertex` / `Forma::Mesh` pair.  The graphics
//! representation lives in [`machina`], but vertex layout information is
//! produced here so that every pipeline agrees on the attribute order.

#![forbid(unsafe_code)]

use std::mem::{offset_of, size_of};

use basis::{Vec2, Vec3};
use bytemuck::{Pod, Zeroable};
use machina::vk;

/// A single vertex as consumed by every pipeline.
///
/// The field order matters: it is the exact memory layout declared by
/// `Vertex::getAttributeDescriptions()` in the original engine.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vertex {
  pub position: [f32; 3],
  pub color: [f32; 3],
  pub normal: [f32; 3],
  pub tex_coord: [f32; 2],
  pub tangent: [f32; 4],
}

impl Vertex {
  pub fn new(position: Vec3, normal: Vec3, tex_coord: Vec2) -> Self {
    Self {
      position: position.to_array(),
      color: [1.0; 3],
      normal: normal.to_array(),
      tex_coord: tex_coord.to_array(),
      tangent: [1.0, 0.0, 0.0, 1.0],
    }
  }

  /// Vulkan vertex input description shared by all pipelines.
  pub fn layout() -> machina::VertexLayout {
    machina::VertexLayout {
      binding: vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(size_of::<Self>() as u32)
        .input_rate(vk::VertexInputRate::VERTEX),
      attributes: vec![
        vk::VertexInputAttributeDescription::default()
          .binding(0)
          .location(0)
          .format(vk::Format::R32G32B32_SFLOAT)
          .offset(offset_of!(Self, position) as u32),
        vk::VertexInputAttributeDescription::default()
          .binding(0)
          .location(1)
          .format(vk::Format::R32G32B32_SFLOAT)
          .offset(offset_of!(Self, color) as u32),
        vk::VertexInputAttributeDescription::default()
          .binding(0)
          .location(2)
          .format(vk::Format::R32G32B32_SFLOAT)
          .offset(offset_of!(Self, normal) as u32),
        vk::VertexInputAttributeDescription::default()
          .binding(0)
          .location(3)
          .format(vk::Format::R32G32_SFLOAT)
          .offset(offset_of!(Self, tex_coord) as u32),
        vk::VertexInputAttributeDescription::default()
          .binding(0)
          .location(4)
          .format(vk::Format::R32G32B32A32_SFLOAT)
          .offset(offset_of!(Self, tangent) as u32),
      ],
    }
  }
}

/// CPU-side mesh data, ready to be uploaded by `memoria`.
#[derive(Clone, Debug, Default)]
pub struct MeshData {
  pub vertices: Vec<Vertex>,
  pub indices: Vec<u32>,
}

impl MeshData {
  /// The procedural cube that replaces the old `cube.obj` asset.
  pub fn cube() -> Self {
    let v = |pos: [f32; 3], normal: [f32; 3], uv: [f32; 2], tangent: [f32; 4]| Vertex {
      position: pos,
      color: [1.0, 1.0, 1.0],
      normal,
      tex_coord: uv,
      tangent,
    };

    let vertices = vec![
      // Front (+Z)
      v(
        [-0.5, -0.5, 0.5],
        [0.0, 0.0, 1.0],
        [0.0, 0.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, -0.5, 0.5],
        [0.0, 0.0, 1.0],
        [1.0, 0.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, 0.5, 0.5],
        [0.0, 0.0, 1.0],
        [1.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [-0.5, 0.5, 0.5],
        [0.0, 0.0, 1.0],
        [0.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      // Back (-Z)
      v(
        [-0.5, -0.5, -0.5],
        [0.0, 0.0, -1.0],
        [1.0, 0.0],
        [-1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, -0.5, -0.5],
        [0.0, 0.0, -1.0],
        [0.0, 0.0],
        [-1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, 0.5, -0.5],
        [0.0, 0.0, -1.0],
        [0.0, 1.0],
        [-1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [-0.5, 0.5, -0.5],
        [0.0, 0.0, -1.0],
        [1.0, 1.0],
        [-1.0, 0.0, 0.0, 1.0],
      ),
      // Bottom (-Y)
      v(
        [-0.5, -0.5, -0.5],
        [0.0, -1.0, 0.0],
        [0.0, 0.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, -0.5, -0.5],
        [0.0, -1.0, 0.0],
        [1.0, 0.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, -0.5, 0.5],
        [0.0, -1.0, 0.0],
        [1.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [-0.5, -0.5, 0.5],
        [0.0, -1.0, 0.0],
        [0.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      // Top (+Y)
      v(
        [-0.5, 0.5, -0.5],
        [0.0, 1.0, 0.0],
        [0.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, 0.5, -0.5],
        [0.0, 1.0, 0.0],
        [1.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [0.5, 0.5, 0.5],
        [0.0, 1.0, 0.0],
        [1.0, 0.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      v(
        [-0.5, 0.5, 0.5],
        [0.0, 1.0, 0.0],
        [0.0, 0.0],
        [1.0, 0.0, 0.0, 1.0],
      ),
      // Left (-X)
      v(
        [-0.5, -0.5, -0.5],
        [-1.0, 0.0, 0.0],
        [0.0, 0.0],
        [0.0, 0.0, 1.0, 1.0],
      ),
      v(
        [-0.5, -0.5, 0.5],
        [-1.0, 0.0, 0.0],
        [1.0, 0.0],
        [0.0, 0.0, 1.0, 1.0],
      ),
      v(
        [-0.5, 0.5, 0.5],
        [-1.0, 0.0, 0.0],
        [1.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
      ),
      v(
        [-0.5, 0.5, -0.5],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
      ),
      // Right (+X)
      v(
        [0.5, -0.5, -0.5],
        [1.0, 0.0, 0.0],
        [1.0, 0.0],
        [0.0, 0.0, -1.0, 1.0],
      ),
      v(
        [0.5, -0.5, 0.5],
        [1.0, 0.0, 0.0],
        [0.0, 0.0],
        [0.0, 0.0, -1.0, 1.0],
      ),
      v(
        [0.5, 0.5, 0.5],
        [1.0, 0.0, 0.0],
        [0.0, 1.0],
        [0.0, 0.0, -1.0, 1.0],
      ),
      v(
        [0.5, 0.5, -0.5],
        [1.0, 0.0, 0.0],
        [1.0, 1.0],
        [0.0, 0.0, -1.0, 1.0],
      ),
    ];

    let indices = vec![
      0, 1, 2, 2, 3, 0, // Front
      4, 7, 6, 6, 5, 4, // Back
      8, 9, 10, 10, 11, 8, // Bottom
      12, 15, 14, 14, 13, 12, // Top
      16, 17, 18, 18, 19, 16, // Left
      20, 23, 22, 22, 21, 20, // Right
    ];

    Self { vertices, indices }
  }
}
