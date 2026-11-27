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

  /// A flat unit plane lying on the XZ axis and facing +Y.
  ///
  /// The four corners span `[-0.5, 0.5]` on X and Z, so a node scale of
  /// `(width, 1.0, depth)` produces a `width × depth` floor.
  pub fn plane() -> Self {
    let corners = [
      ([-0.5, 0.0, -0.5], [0.0, 0.0]),
      ([0.5, 0.0, -0.5], [1.0, 0.0]),
      ([0.5, 0.0, 0.5], [1.0, 1.0]),
      ([-0.5, 0.0, 0.5], [0.0, 1.0]),
    ];

    let vertices = corners
      .iter()
      .map(|&(position, tex_coord)| Vertex {
        position,
        color: [1.0, 1.0, 1.0],
        normal: [0.0, 1.0, 0.0],
        tex_coord,
        tangent: [1.0, 0.0, 0.0, 1.0],
      })
      .collect();

    Self {
      vertices,
      indices: vec![0, 3, 2, 2, 1, 0],
    }
  }

  /// A UV sphere of radius 0.5 centred on the origin.
  pub fn sphere() -> Self {
    const STACKS: usize = 16;
    const SLICES: usize = 32;
    Self::sphere_with(STACKS, SLICES)
  }

  fn sphere_with(stacks: usize, slices: usize) -> Self {
    // Rows run pole to pole (`stack` = latitude, `slice` = longitude).  Inner
    // rows duplicate the seam (`u` = 0 and `u` = 1); pole rows hold only
    // `slices` vertices because the pole has no meaningful `u`, so the seam
    // copy there would be an orphan no triangle ever references.
    assert!(
      stacks >= 2 && slices >= 2,
      "sphere needs at least 2 stacks and slices"
    );
    let stride = slices as u32 + 1;
    let mut vertices = Vec::with_capacity((stacks - 1) * (slices + 1) + 2 * slices);
    for stack in 0..=stacks {
      let is_pole = stack == 0 || stack == stacks;
      let phi = std::f32::consts::PI * stack as f32 / stacks as f32;
      let (sin_phi, cos_phi) = if stack == 0 {
        (0.0, 1.0)
      } else if stack == stacks {
        (0.0, -1.0)
      } else {
        phi.sin_cos()
      };
      let row_len = if is_pole { slices } else { slices + 1 };
      for slice in 0..row_len {
        let theta = std::f32::consts::TAU * slice as f32 / slices as f32;
        let (sin_theta, cos_theta) = if slice == 0 || slice == slices {
          (0.0, 1.0)
        } else {
          theta.sin_cos()
        };
        let normal = Vec3::new(sin_phi * cos_theta, cos_phi, sin_phi * sin_theta);
        vertices.push(vertex(
          (0.5 * normal).to_array(),
          normal.to_array(),
          [slice as f32 / slices as f32, stack as f32 / stacks as f32],
          [-sin_theta, 0.0, cos_theta, 1.0],
        ));
      }
    }

    // First vertex of each row: pole rows are shorter than inner rows, so
    // the uniform `stride` only applies between inner rows.
    let row_start = |stack: u32| {
      if stack == 0 {
        0
      } else {
        slices as u32 + (stack - 1) * stride
      }
    };

    let mut indices = Vec::with_capacity(stacks * slices * 6 - 2 * slices * 3);
    // The outer rows are poles: the north row collapses the quad's `a`/`b`
    // edge and the south row its `c`/`d` edge, so the zero-area triangle of
    // each pole quad is skipped.
    for stack in 0..stacks as u32 {
      for slice in 0..slices as u32 {
        let a = row_start(stack) + slice;
        let b = a + 1;
        let c = row_start(stack + 1) + slice;
        let d = c + 1;
        if stack == 0 {
          indices.extend([a, d, c]);
        } else if stack == stacks as u32 - 1 {
          indices.extend([a, b, c]);
        } else {
          indices.extend([a, b, d, a, d, c]);
        }
      }
    }

    Self { vertices, indices }
  }

  /// A capped cylinder of radius 0.5 and height 1.0 along the Y axis.
  pub fn cylinder() -> Self {
    const SLICES: usize = 32;

    let mut vertices = Vec::with_capacity(2 * (SLICES + 1) + 2 * SLICES + 2);

    // Side wall: top ring, then bottom ring, both sharing the horizontal
    // normal `(cos θ, 0, sin θ)`.
    for (row, y) in [0.5f32, -0.5].into_iter().enumerate() {
      for slice in 0..=SLICES {
        let theta = std::f32::consts::TAU * slice as f32 / SLICES as f32;
        let (sin_theta, cos_theta) = theta.sin_cos();
        vertices.push(vertex(
          [0.5 * cos_theta, y, 0.5 * sin_theta],
          [cos_theta, 0.0, sin_theta],
          [slice as f32 / SLICES as f32, row as f32],
          [-sin_theta, 0.0, cos_theta, 1.0],
        ));
      }
    }

    // Caps: a centre vertex plus one ring per cap, flat-shaded ±Y normals
    // with planar disc UVs.
    let top_ring = vertices.len();
    for (y, normal) in [(0.5f32, [0.0, 1.0, 0.0]), (-0.5, [0.0, -1.0, 0.0])] {
      for slice in 0..SLICES {
        let theta = std::f32::consts::TAU * slice as f32 / SLICES as f32;
        let (sin_theta, cos_theta) = theta.sin_cos();
        vertices.push(vertex(
          [0.5 * cos_theta, y, 0.5 * sin_theta],
          normal,
          [0.5 + 0.5 * cos_theta, 0.5 + 0.5 * sin_theta],
          [1.0, 0.0, 0.0, 1.0],
        ));
      }
    }
    let top_center = vertices.len() as u32;
    vertices.push(vertex(
      [0.0, 0.5, 0.0],
      [0.0, 1.0, 0.0],
      [0.5, 0.5],
      [1.0, 0.0, 0.0, 1.0],
    ));
    let bottom_center = top_center + 1;
    vertices.push(vertex(
      [0.0, -0.5, 0.0],
      [0.0, -1.0, 0.0],
      [0.5, 0.5],
      [1.0, 0.0, 0.0, 1.0],
    ));

    let stride = SLICES as u32 + 1;
    let mut indices = Vec::with_capacity(SLICES * 12);
    for slice in 0..SLICES as u32 {
      // Side wall quad between the two rings.
      let a = slice;
      let b = a + 1;
      let c = stride + slice;
      let d = c + 1;
      indices.extend([a, b, d, a, d, c]);

      let top = top_ring as u32 + slice;
      let bottom = top + SLICES as u32;
      // Top cap seen from +Y runs clockwise in θ; bottom cap the other way.
      // Cap rings have no seam duplicate, so the next index wraps around.
      let next = (slice + 1) % SLICES as u32;
      indices.extend([top_center, top_ring as u32 + next, top]);
      indices.extend([bottom_center, bottom, bottom - slice + next]);
    }

    Self { vertices, indices }
  }

  /// A capsule of total height 1.0 (hemisphere radius 0.375) along +Y.
  pub fn capsule() -> Self {
    const STACKS: usize = 8; // per hemisphere
    const SLICES: usize = 32;
    const RADIUS: f32 = 0.375;
    const HALF_CYLINDER: f32 = 0.5 - RADIUS;

    // Two hemisphere grids share their equator rings with the cylinder wall:
    // the sphere normal at φ = π/2 is exactly the cylinder side normal.
    // Pole rows hold only `SLICES` vertices (the pole has no meaningful `u`),
    // inner rows duplicate the seam.
    let stride = SLICES as u32 + 1;
    let mut vertices = Vec::with_capacity(2 * (STACKS * (SLICES + 1) + SLICES));
    for (phi_offset, y_offset) in [
      (0.0f32, HALF_CYLINDER),
      (std::f32::consts::FRAC_PI_2, -HALF_CYLINDER),
    ] {
      for stack in 0..=STACKS {
        let phi = phi_offset + std::f32::consts::FRAC_PI_2 * stack as f32 / STACKS as f32;
        let (sin_phi, cos_phi) = phi.sin_cos();
        // The first hemisphere starts at the north pole, the second ends at
        // the south pole; those rows skip the seam duplicate.
        let is_pole = (phi_offset == 0.0 && stack == 0) || (phi_offset != 0.0 && stack == STACKS);
        let row_len = if is_pole { SLICES } else { SLICES + 1 };
        for slice in 0..row_len {
          let theta = std::f32::consts::TAU * slice as f32 / SLICES as f32;
          let (sin_theta, cos_theta) = if slice == 0 || slice == SLICES {
            (0.0, 1.0)
          } else {
            theta.sin_cos()
          };
          let normal = Vec3::new(sin_phi * cos_theta, cos_phi, sin_phi * sin_theta);
          vertices.push(vertex(
            (Vec3::new(sin_phi * cos_theta, 0.0, sin_phi * sin_theta) * RADIUS
              + Vec3::Y * cos_phi * RADIUS
              + Vec3::Y * y_offset)
              .to_array(),
            normal.to_array(),
            [
              slice as f32 / SLICES as f32,
              stack as f32 / (4.0 * STACKS as f32) + if phi_offset == 0.0 { 0.0 } else { 0.75 },
            ],
            [-sin_theta, 0.0, cos_theta, 1.0],
          ));
        }
      }
    }

    let mut indices = Vec::with_capacity((2 * STACKS + 1) * SLICES * 6 - 2 * SLICES * 3);
    // Top hemisphere: row 0 is the north pole (collapse `a`/`b`); its last
    // row is the shared equator ring, a regular grid row.
    let top_row = |row: u32| {
      if row == 0 {
        0
      } else {
        SLICES as u32 + (row - 1) * stride
      }
    };
    for stack in 0..STACKS as u32 {
      for slice in 0..SLICES as u32 {
        let a = top_row(stack) + slice;
        let b = a + 1;
        let c = top_row(stack + 1) + slice;
        let d = c + 1;
        if stack == 0 {
          indices.extend([a, d, c]);
        } else {
          indices.extend([a, b, d, a, d, c]);
        }
      }
    }
    // Cylinder wall between the shared equator rings.
    let equator_top = top_row(STACKS as u32);
    let equator_bottom = equator_top + stride;
    for slice in 0..SLICES as u32 {
      push_quad_at(&mut indices, stride, equator_top, slice);
    }
    // Bottom hemisphere: row 0 is the shared equator ring; its last row is
    // the south pole (collapse `c`/`d`).
    for stack in 0..STACKS as u32 {
      for slice in 0..SLICES as u32 {
        let a = equator_bottom + stack * stride + slice;
        let b = a + 1;
        if stack == STACKS as u32 - 1 {
          // `c` sits in the south pole row; `d` would fall off the row.
          let c = equator_bottom + STACKS as u32 * stride + slice;
          indices.extend([a, b, c]);
        } else {
          let c = a + stride;
          let d = c + 1;
          indices.extend([a, b, d, a, d, c]);
        }
      }
    }

    Self { vertices, indices }
  }

  /// A cone with a base radius of 0.5 and a height of 1.0, apex at +Y.
  pub fn cone() -> Self {
    const SLICES: usize = 32;

    let mut vertices = Vec::with_capacity(3 * SLICES + 2);

    // Side wall: the apex appears once per slice column (so each triangle
    // owns a valid θ-dependent normal), then the base ring.  The apex row
    // holds only `SLICES` vertices (the apex has no meaningful `u`), the
    // base row duplicates the seam.  The slant normal for a cone of height
    // `h` and radius `r` is `(h cos θ, r, h sin θ)` normalised.
    for (row, (position, tex_v)) in [([0.0f32, 0.5, 0.0], 0.0f32), ([0.0, -0.5, 0.0], 1.0)]
      .into_iter()
      .enumerate()
    {
      let row_len = if row == 0 { SLICES } else { SLICES + 1 };
      for slice in 0..row_len {
        let theta = std::f32::consts::TAU * slice as f32 / SLICES as f32;
        let (sin_theta, cos_theta) = theta.sin_cos();
        let normal = Vec3::new(cos_theta, 0.5, sin_theta).normalize();
        vertices.push(vertex(
          if row == 0 {
            position
          } else {
            [0.5 * cos_theta, position[1], 0.5 * sin_theta]
          },
          normal.to_array(),
          [slice as f32 / SLICES as f32, tex_v],
          [-sin_theta, 0.0, cos_theta, 1.0],
        ));
      }
    }

    // Base cap.
    let base_ring = vertices.len();
    for slice in 0..SLICES {
      let theta = std::f32::consts::TAU * slice as f32 / SLICES as f32;
      let (sin_theta, cos_theta) = theta.sin_cos();
      vertices.push(vertex(
        [0.5 * cos_theta, -0.5, 0.5 * sin_theta],
        [0.0, -1.0, 0.0],
        [0.5 + 0.5 * cos_theta, 0.5 + 0.5 * sin_theta],
        [1.0, 0.0, 0.0, 1.0],
      ));
    }
    let base_center = vertices.len() as u32;
    vertices.push(vertex(
      [0.0, -0.5, 0.0],
      [0.0, -1.0, 0.0],
      [0.5, 0.5],
      [1.0, 0.0, 0.0, 1.0],
    ));

    let mut indices = Vec::with_capacity(SLICES * 6);
    for slice in 0..SLICES as u32 {
      // Side wall: the apex row collapses the quad's `a`/`b` edge, so only
      // the non-degenerate triangle is emitted.
      let a = slice;
      let c = SLICES as u32 + slice;
      let d = c + 1;
      indices.extend([a, d, c]);

      // Base cap seen from -Y.
      let ring = base_ring as u32;
      indices.extend([
        base_center,
        ring + slice,
        ring + (slice + 1) % SLICES as u32,
      ]);
    }

    Self { vertices, indices }
  }

  /// A torus with a major radius of 0.35 and a tube radius of 0.15, lying in
  /// the XZ plane (the hole faces ±Y).
  pub fn torus() -> Self {
    const MAJOR: f32 = 0.35;
    const MINOR: f32 = 0.15;
    const TUBE_STACKS: usize = 16;
    const RING_SLICES: usize = 32;

    let mut vertices = Vec::with_capacity((TUBE_STACKS + 1) * (RING_SLICES + 1));
    for stack in 0..=TUBE_STACKS {
      let v_angle = std::f32::consts::TAU * stack as f32 / TUBE_STACKS as f32;
      let (sin_v, cos_v) = v_angle.sin_cos();
      for slice in 0..=RING_SLICES {
        let u_angle = std::f32::consts::TAU * slice as f32 / RING_SLICES as f32;
        let (sin_u, cos_u) = u_angle.sin_cos();
        let normal = Vec3::new(cos_v * cos_u, sin_v, cos_v * sin_u);
        vertices.push(vertex(
          (Vec3::new(cos_u, 0.0, sin_u) * (MAJOR + MINOR * cos_v) + Vec3::Y * (MINOR * sin_v))
            .to_array(),
          normal.to_array(),
          [
            slice as f32 / RING_SLICES as f32,
            stack as f32 / TUBE_STACKS as f32,
          ],
          [-sin_u, 0.0, cos_u, 1.0],
        ));
      }
    }

    let stride = RING_SLICES as u32 + 1;
    let mut indices = Vec::with_capacity(TUBE_STACKS * RING_SLICES * 6);
    for stack in 0..TUBE_STACKS as u32 {
      for slice in 0..RING_SLICES as u32 {
        let a = stack * stride + slice;
        let b = a + 1;
        let c = a + stride;
        let d = c + 1;
        indices.extend([a, d, b, a, c, d]);
      }
    }

    Self { vertices, indices }
  }
}

/// Build one vertex with the standard white colour.
fn vertex(position: [f32; 3], normal: [f32; 3], tex_coord: [f32; 2], tangent: [f32; 4]) -> Vertex {
  Vertex {
    position,
    color: [1.0, 1.0, 1.0],
    normal,
    tex_coord,
    tangent,
  }
}

/// Same grid quad with an explicit vertex stride and base offset.
fn push_quad_at(indices: &mut Vec<u32>, stride: u32, offset: u32, slice: u32) {
  let a = offset + slice;
  let b = a + 1;
  let c = a + stride;
  let d = c + 1;
  indices.extend([a, b, d, a, d, c]);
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
      vk::Format::R32G32B32_SFLOAT,    // position
      vk::Format::R32G32B32_SFLOAT,    // color
      vk::Format::R32G32B32_SFLOAT,    // normal
      vk::Format::R32G32_SFLOAT,       // tex_coord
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
            face[i].position, face[j].position,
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

  /// Shared sanity checks for every primitive: indices in bounds, unit
  /// normals, and unit tangents perpendicular to their normals.
  fn assert_valid(mesh: &MeshData, context: &str) {
    assert!(
      mesh
        .indices
        .iter()
        .all(|&index| index < mesh.vertices.len() as u32),
      "{context}: index out of bounds"
    );
    for vertex in &mesh.vertices {
      let normal = Vec3::from_array(vertex.normal);
      assert!(
        (normal.length() - 1.0).abs() < 1e-5,
        "{context}: normal {normal:?} not unit"
      );
      let tangent = Vec3::from_array([vertex.tangent[0], vertex.tangent[1], vertex.tangent[2]]);
      assert!(
        (tangent.length() - 1.0).abs() < 1e-5,
        "{context}: tangent {tangent:?} not unit"
      );
      assert!(
        tangent.dot(normal).abs() < 1e-5,
        "{context}: tangent not perpendicular to normal"
      );
    }
  }

  #[test]
  fn plane_is_a_flat_facing_up_quad() {
    let mesh = MeshData::plane();
    assert_eq!(mesh.vertices.len(), 4);
    assert_eq!(mesh.indices.len(), 6);
    assert_valid(&mesh, "plane");
    for vertex in &mesh.vertices {
      assert_eq!(vertex.position[1], 0.0);
      assert_eq!(vertex.normal, [0.0, 1.0, 0.0]);
      for component in [vertex.position[0], vertex.position[2]] {
        assert!((-0.5..=0.5).contains(&component));
      }
    }
  }

  #[test]
  fn sphere_is_a_unit_radius_ball() {
    let mesh = MeshData::sphere();
    assert!(
      mesh
        .indices
        .iter()
        .all(|&index| index < mesh.vertices.len() as u32)
    );
    for vertex in &mesh.vertices {
      let position = Vec3::from_array(vertex.position);
      assert!(
        (position.length() - 0.5).abs() < 1e-5,
        "sphere radius {position:?} not 0.5"
      );
      // The outward normal equals the position direction.
      let normal = Vec3::from_array(vertex.normal);
      assert!(position.normalize().abs_diff_eq(normal, 1e-5));
    }
    assert_valid(&mesh, "sphere");
  }

  #[test]
  fn cylinder_has_flat_caps_and_a_vertical_wall() {
    let mesh = MeshData::cylinder();
    assert_valid(&mesh, "cylinder");
    for vertex in &mesh.vertices {
      let position = Vec3::from_array(vertex.position);
      let radial = Vec3::new(position.x, 0.0, position.z).length();
      assert!(
        (radial - 0.5).abs() < 1e-6 || radial < 1e-6,
        "cylinder radius {radial} outside [0, 0.5]"
      );
      assert!((-0.5..=0.5).contains(&position.y));
    }
    // Every vertex is either on the wall (horizontal normal) or on a cap
    // (vertical normal); nothing else may appear.
    for vertex in &mesh.vertices {
      let normal = Vec3::from_array(vertex.normal);
      assert!(
        normal.y.abs() < 1e-6 || normal.x.abs() < 1e-6 && normal.z.abs() < 1e-6,
        "cylinder normal {normal:?} neither wall nor cap"
      );
    }
  }

  #[test]
  fn capsule_spans_the_unit_height_with_round_caps() {
    let mesh = MeshData::capsule();
    assert_valid(&mesh, "capsule");
    for vertex in &mesh.vertices {
      let position = Vec3::from_array(vertex.position);
      assert!((-0.5..=0.5).contains(&position.y), "capsule y {position:?}");
      let normal = Vec3::from_array(vertex.normal);
      if position.y.abs() <= 0.125 {
        // Cylinder band: strictly horizontal radial normal.
        assert!(normal.y.abs() < 1e-5, "capsule band normal {normal:?}");
      } else {
        // Hemisphere normals point away from the centre of their own cap.
        let centre = Vec3::new(0.0, 0.125f32.copysign(position.y), 0.0);
        let direction = (position - centre).normalize();
        assert!(
          direction.abs_diff_eq(normal, 1e-4),
          "capsule normal {normal:?}"
        );
      }
    }
  }

  #[test]
  fn cone_has_an_apex_and_a_flat_base() {
    let mesh = MeshData::cone();
    assert_valid(&mesh, "cone");
    // The apex sits at +Y with base-ring vertices at y = -0.5.
    assert!(mesh.vertices.iter().any(|v| v.position == [0.0, 0.5, 0.0]));
    assert!(
      mesh
        .vertices
        .iter()
        .any(|v| v.position[1] == -0.5 && v.normal == [0.0, -1.0, 0.0])
    );
  }

  #[test]
  fn torus_hugs_its_major_circle() {
    let mesh = MeshData::torus();
    assert_valid(&mesh, "torus");
    const MAJOR: f32 = 0.35;
    const MINOR: f32 = 0.15;
    for vertex in &mesh.vertices {
      let position = Vec3::from_array(vertex.position);
      let ring = Vec3::new(position.x, 0.0, position.z).length();
      assert!(
        (ring - MAJOR).abs() <= MINOR + 1e-5,
        "torus ring radius {ring} outside [{}, {}]",
        MAJOR - MINOR,
        MAJOR + MINOR
      );
      assert!(position.y.abs() <= MINOR + 1e-5);
    }
  }

  // ------------------------------------------------------------------
  // Cross-primitive geometry battery.
  //
  // These are the checks that catch the NaN / degenerate-pole class of bug:
  // every generator must produce finite data, non-degenerate triangles,
  // consistently wound faces, and (for closed solids) a watertight hull.
  // ------------------------------------------------------------------

  fn primitives() -> Vec<(&'static str, MeshData)> {
    vec![
      ("cube", MeshData::cube()),
      ("plane", MeshData::plane()),
      ("sphere", MeshData::sphere()),
      ("cylinder", MeshData::cylinder()),
      ("capsule", MeshData::capsule()),
      ("cone", MeshData::cone()),
      ("torus", MeshData::torus()),
    ]
  }

  /// The solid primitives (everything except the open plane).
  fn closed_primitives() -> Vec<(&'static str, MeshData)> {
    primitives()
      .into_iter()
      .filter(|(name, _)| *name != "plane")
      .collect()
  }

  fn triangles<'a>(mesh: &'a MeshData) -> impl Iterator<Item = [&'a Vertex; 3]> + 'a {
    mesh.indices.chunks_exact(3).map(move |triangle| {
      [
        &mesh.vertices[triangle[0] as usize],
        &mesh.vertices[triangle[1] as usize],
        &mesh.vertices[triangle[2] as usize],
      ]
    })
  }

  fn assert_finite(value: [f32; 3], context: &str, field: &str) {
    assert!(
      value.iter().all(|component| component.is_finite()),
      "{context}: non-finite {field} {value:?}"
    );
  }

  #[test]
  fn every_primitive_is_free_of_nan_and_out_of_bounds_indices() {
    for (name, mesh) in primitives() {
      for vertex in &mesh.vertices {
        assert_finite(vertex.position, name, "position");
        assert_finite(vertex.normal, name, "normal");
        assert_finite(vertex.tangent[..3].try_into().unwrap(), name, "tangent");
        assert!(
          vertex.tex_coord.iter().all(|c| c.is_finite()),
          "{name}: non-finite tex_coord {:?}",
          vertex.tex_coord
        );
        assert!(
          vertex.tex_coord.iter().all(|c| (0.0..=1.0).contains(c)),
          "{name}: tex_coord {:?} outside [0, 1]",
          vertex.tex_coord
        );
        assert_eq!(vertex.color, [1.0, 1.0, 1.0], "{name}: unexpected color");
      }
      assert!(
        mesh
          .indices
          .iter()
          .all(|&index| index < mesh.vertices.len() as u32),
        "{name}: index out of bounds"
      );
      // No orphan vertices: every vertex must be reachable by an index.
      let mut referenced = vec![false; mesh.vertices.len()];
      for index in &mesh.indices {
        referenced[*index as usize] = true;
      }
      assert!(
        referenced.iter().all(|&used| used),
        "{name}: orphan vertices"
      );
    }
  }

  #[test]
  fn every_primitive_has_no_degenerate_triangles() {
    for (name, mesh) in primitives() {
      assert_no_degenerate(&mesh, name);
    }
  }

  #[test]
  fn every_primitive_windings_agree_with_vertex_normals() {
    // The geometric normal of each triangle must point the same way as the
    // vertex normals at its corners; a flipped winding shows up as a negative
    // dot product.
    for (name, mesh) in primitives() {
      assert_windings(&mesh, name);
    }
  }

  #[test]
  fn every_closed_primitive_is_watertight() {
    // Deduplicate vertices by quantized position (seam/pole/apex duplicates
    // share positions by construction) and require every directed edge to be
    // matched by exactly one opposite edge: the signature of a closed hull.
    for (name, mesh) in closed_primitives() {
      assert_watertight(&mesh, name);
    }
  }

  #[test]
  fn sphere_pole_rows_are_exact_and_the_seam_is_closed() {
    let stacks = 16;
    let slices = 32;
    let mesh = MeshData::sphere();
    // Pole rows hold `slices` vertices, inner rows `slices + 1`.
    assert_eq!(
      mesh.vertices.len(),
      (stacks - 1) * (slices + 1) + 2 * slices
    );
    assert_eq!(mesh.indices.len(), stacks * slices * 6 - 2 * slices * 3);

    let stride = slices + 1;
    let south_start = slices + (stacks - 1) * stride;
    for slice in 0..slices {
      let north = mesh.vertices[slice];
      let south = mesh.vertices[south_start + slice];
      assert_eq!(north.position, [0.0, 0.5, 0.0], "north pole {slice}");
      assert_eq!(north.normal, [0.0, 1.0, 0.0], "north pole {slice}");
      assert_eq!(south.position, [0.0, -0.5, 0.0], "south pole {slice}");
      assert_eq!(south.normal, [0.0, -1.0, 0.0], "south pole {slice}");
    }

    // Inner rows duplicate the seam: slice 0 and slice `slices` coincide.
    for stack in 1..stacks {
      let start = slices + (stack - 1) * stride;
      let first = mesh.vertices[start];
      let last = mesh.vertices[start + slices];
      assert_eq!(first.position, last.position, "seam row {stack}");
      assert_eq!(first.tex_coord[0], 0.0);
      assert_eq!(last.tex_coord[0], 1.0);
    }
  }

  #[test]
  fn sphere_grid_variants_pass_the_geometry_battery() {
    for (stacks, slices) in [(2usize, 3usize), (4, 7), (32, 64)] {
      let mesh = MeshData::sphere_with(stacks, slices);
      let context = format!("sphere({stacks}, {slices})");
      assert_no_degenerate(&mesh, &context);
      assert_watertight(&mesh, &context);
      assert_windings(&mesh, &context);
    }
  }

  // Shared battery steps, factored out so the parametrized sphere variants
  // can reuse them.
  fn assert_no_degenerate(mesh: &MeshData, context: &str) {
    for triangle in triangles(mesh) {
      let a = Vec3::from_array(triangle[0].position);
      let b = Vec3::from_array(triangle[1].position);
      let c = Vec3::from_array(triangle[2].position);
      let area = (b - a).cross(c - a).length();
      assert!(area > 1e-8, "{context}: degenerate triangle (area {area})");
    }
  }

  fn assert_windings(mesh: &MeshData, context: &str) {
    for triangle in triangles(mesh) {
      let a = Vec3::from_array(triangle[0].position);
      let b = Vec3::from_array(triangle[1].position);
      let c = Vec3::from_array(triangle[2].position);
      let geometric = (b - a).cross(c - a);
      for corner in triangle {
        let normal = Vec3::from_array(corner.normal);
        assert!(
          geometric.dot(normal) > 0.0,
          "{context}: winding disagrees with normal {normal:?}"
        );
      }
    }
  }

  fn assert_watertight(mesh: &MeshData, context: &str) {
    const QUANTUM: f32 = 8192.0;
    let key = |p: [f32; 3]| p.map(|c| (c * QUANTUM).round() as i64);
    let mut edges: std::collections::HashMap<([i64; 3], [i64; 3]), u32> =
      std::collections::HashMap::new();
    for triangle in triangles(mesh) {
      for [p, q] in [
        [triangle[0], triangle[1]],
        [triangle[1], triangle[2]],
        [triangle[2], triangle[0]],
      ] {
        let (a, b) = (key(p.position), key(q.position));
        if a == b {
          continue;
        }
        *edges.entry((a, b)).or_insert(0) += 1;
      }
    }
    assert!(!edges.is_empty(), "{context}: no edges");
    for (&(a, b), &count) in &edges {
      assert_eq!(count, 1, "{context}: duplicated edge {a:?}→{b:?}");
      assert!(
        edges.contains_key(&(b, a)),
        "{context}: edge {a:?}→{b:?} has no opposite twin"
      );
    }
  }
}
