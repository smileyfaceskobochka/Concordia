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

#[cfg(test)]
mod tests {
  use super::*;
  use machina::vk;

  fn format_components(format: vk::Format) -> u32 {
    match format {
      vk::Format::R32_SFLOAT => 1,
      vk::Format::R32G32_SFLOAT => 2,
      vk::Format::R32G32B32_SFLOAT => 3,
      vk::Format::R32G32B32A32_SFLOAT => 4,
      _ => panic!("unexpected format {format:?}"),
    }
  }

  #[test]
  fn vertex_layout_binds_the_whole_vertex_on_binding_zero() {
    let layout = Vertex::layout();
    assert_eq!(layout.binding.binding, 0);
    assert_eq!(layout.binding.stride, size_of::<Vertex>() as u32);
    assert_eq!(layout.binding.input_rate, vk::VertexInputRate::VERTEX);
  }

  #[test]
  fn vertex_layout_attributes_are_dense_and_tight_packed() {
    let layout = Vertex::layout();
    let formats = [
      vk::Format::R32G32B32_SFLOAT, // position
      vk::Format::R32G32B32_SFLOAT, // color
      vk::Format::R32G32B32_SFLOAT, // normal
      vk::Format::R32G32_SFLOAT,    // tex_coord
      vk::Format::R32G32B32A32_SFLOAT, // tangent
    ];
    assert_eq!(layout.attributes.len(), formats.len());

    let mut offset = 0;
    for (index, attribute) in layout.attributes.iter().enumerate() {
      assert_eq!(attribute.binding, 0);
      assert_eq!(attribute.location, index as u32);
      assert_eq!(attribute.format, formats[index]);
      assert_eq!(attribute.offset, offset);
      offset += format_components(formats[index]) * 4;
    }

    // The packed attributes must exactly fill the vertex.
    assert_eq!(offset, size_of::<Vertex>() as u32);
  }

  #[test]
  fn cube_has_24_vertices_and_36_indices() {
    let mesh = MeshData::cube();
    assert_eq!(mesh.vertices.len(), 24);
    assert_eq!(mesh.indices.len(), 36);
    // Every index references an existing vertex.
    assert!(mesh.indices.iter().all(|&index| index < 24));
  }

  #[test]
  fn cube_positions_stay_within_the_unit_cube() {
    let mesh = MeshData::cube();
    for vertex in &mesh.vertices {
      for component in vertex.position {
        assert!(
          (-0.5..=0.5).contains(&component),
          "position {} out of range",
          component
        );
      }
    }
  }

  #[test]
  fn cube_normals_are_unit_length_and_faces_have_distinct_corners() {
    let mesh = MeshData::cube();

    // Faces are authored as 6 consecutive blocks of 4 corners sharing a normal.
    for face in mesh.vertices.chunks_exact(4) {
      let normal = Vec3::from_array(face[0].normal);
      assert!((normal.length() - 1.0).abs() < 1e-6);

      for vertex in face {
        assert_eq!(vertex.normal, face[0].normal, "face normals must agree");
      }

      for i in 0..4 {
        for j in (i + 1)..4 {
          assert_ne!(
            face[i].position,
            face[j].position,
            "face corners must be distinct"
          );
        }
      }
    }
  }

  #[test]
  fn cube_tangents_are_unit_length_and_perpendicular_to_normals() {
    let mesh = MeshData::cube();
    for vertex in &mesh.vertices {
      let tangent = Vec3::from_array([vertex.tangent[0], vertex.tangent[1], vertex.tangent[2]]);
      let normal = Vec3::from_array(vertex.normal);
      assert!(
        (tangent.length() - 1.0).abs() < 1e-6,
        "tangent {tangent:?} not unit"
      );
      assert!(
        tangent.dot(normal).abs() < 1e-6,
        "tangent not perpendicular to normal"
      );
    }
  }
}
