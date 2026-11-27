//! `lumen` — graphics pipelines and the shader registry.
//!
//! Shaders are embedded at compile time from `assets/shaders/compiled`, so the
//! binary never needs a shader compiler or a copy of the asset tree to render.
//! The three pipelines mirror the original engine: `pbr`, `unlit` and `skybox`.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use anyhow::Result;
use forma::Vertex;
use machina::{Context, DescriptorSetLayout, Pipeline, PipelineConfig, VertexLayout, vk};

const VERT: &[u8] = include_bytes!("../../../assets/spv/forward.vertex.spv");
const FRAG: &[u8] = include_bytes!("../../../assets/spv/forward.fragment.spv");
const UNLIT_FRAG: &[u8] = include_bytes!("../../../assets/spv/unlit.fragment.spv");
const SKYBOX_VERT: &[u8] = include_bytes!("../../../assets/spv/sky.vertex.spv");
const SKYBOX_FRAG: &[u8] = include_bytes!("../../../assets/spv/sky.fragment.spv");
const COMPOSITE_VERT: &[u8] = include_bytes!("../../../assets/spv/fullscreen.vertex.spv");
const COMPOSITE_FRAG: &[u8] = include_bytes!("../../../assets/spv/tonemap.fragment.spv");
const UI_COMPOSITE_FRAG: &[u8] = include_bytes!("../../../assets/spv/ui_composite.fragment.spv");
const SHADOW_VERT: &[u8] = include_bytes!("../../../assets/spv/shadow.vertex.spv");
const SHADOW_FRAG: &[u8] = include_bytes!("../../../assets/spv/shadow.fragment.spv");

/// A position-only vertex layout for the depth-only shadow pipeline.
pub const SHADOW_VERTEX_LAYOUT: fn() -> VertexLayout = || VertexLayout {
  binding: vk::VertexInputBindingDescription {
    binding: 0,
    stride: std::mem::size_of::<Vertex>() as u32,
    input_rate: vk::VertexInputRate::VERTEX,
  },
  attributes: vec![vk::VertexInputAttributeDescription {
    location: 0,
    binding: 0,
    format: vk::Format::R32G32B32_SFLOAT,
    offset: 0,
  }],
};

/// Map from material shader name to a compiled pipeline.
pub struct ShaderRegistry {
  pipelines: HashMap<String, Pipeline>,
  composite: Pipeline,
  ui_composite: Pipeline,
  /// Depth-only pipeline for every shadow pass (directional/point/spot).
  shadow: Pipeline,
}

impl ShaderRegistry {
  /// Build the scene pipelines against the offscreen HDR formats, the shadow
  /// pipeline against the depth-only shadow format, and the composite
  /// pipeline against the swapchain's colour format.  With dynamic rendering
  /// pipelines declare attachment formats instead of render passes.
  pub fn new(
    context: &Context,
    global_layout: &DescriptorSetLayout,
    bindless_layout: &DescriptorSetLayout,
    composite_layout: &DescriptorSetLayout,
    swapchain_format: vk::Format,
  ) -> Result<Self> {
    let vertex_layout = Vertex::layout();
    let scene_layouts = [global_layout, bindless_layout];

    // Matches `PushConstants` in `core/types.slang` and `nucleus::uniforms::PushConstants`.
    const MATERIAL_PUSH_SIZE: u32 = 160;

    // The offscreen scene target: linear HDR colour + one single-channel
    // shadow-visibility history attachment per shadowed light (CSM, spot
    // slots, point slots — temporal PCSS accumulation; see
    // `core/frame.slang` bindings 10/11 and `shadows.slang`).
    let scene_color_formats = [
      vk::Format::R16G16B16A16_SFLOAT,
      vk::Format::R16_SFLOAT,
      vk::Format::R16_SFLOAT,
      vk::Format::R16_SFLOAT,
      vk::Format::R16_SFLOAT,
      vk::Format::R16_SFLOAT,
    ];
    let scene_depth_format = Some(vk::Format::D32_SFLOAT);

    let build =
      |fragment_spirv: &'static [u8], blend: bool, double_sided: bool| -> Result<Pipeline> {
        Pipeline::new(
          context.gpu_arc(),
          &PipelineConfig {
            vertex_spirv: VERT,
            fragment_spirv,
            vertex_layout: &vertex_layout,
            descriptor_set_layouts: &scene_layouts,
            push_constant_size: MATERIAL_PUSH_SIZE,
            color_formats: &scene_color_formats,
            depth_format: scene_depth_format,
            depth_test: true,
            // Transparent objects test against the opaque depth buffer but do not
            // write to it, so overlapping panes still blend.
            depth_write: !blend,
            depth_compare: vk::CompareOp::LESS,
            cull_mode: if double_sided {
              vk::CullModeFlags::NONE
            } else {
              vk::CullModeFlags::BACK
            },
            // Blended surfaces composite the HDR colour but overwrite the
            // history attachments: they blend their own temporal terms in
            // the shader (see the forward pass).
            blend: &[blend, false, false, false, false, false],
          },
        )
      };

    let mut pipelines = HashMap::new();
    for (name, fragment) in [("pbr", FRAG), ("unlit", UNLIT_FRAG)] {
      pipelines.insert(name.to_string(), build(fragment, false, false)?);
      pipelines.insert(format!("{name}_blend"), build(fragment, true, false)?);
      pipelines.insert(format!("{name}_double"), build(fragment, false, true)?);
      pipelines.insert(format!("{name}_blend_double"), build(fragment, true, true)?);
    }

    let skybox = Pipeline::new(
      context.gpu_arc(),
      &PipelineConfig {
        vertex_spirv: SKYBOX_VERT,
        fragment_spirv: SKYBOX_FRAG,
        vertex_layout: &vertex_layout,
        descriptor_set_layouts: &scene_layouts,
        push_constant_size: MATERIAL_PUSH_SIZE,
        color_formats: &scene_color_formats,
        depth_format: scene_depth_format,
        depth_test: true,
        depth_write: false,
        depth_compare: vk::CompareOp::ALWAYS,
        cull_mode: vk::CullModeFlags::NONE,
        // The skybox writes only the colour attachment; the history
        // attachments keep their load-op clear (1.0 = fully lit).
        blend: &[false, false, false, false, false, false],
      },
    )?;
    pipelines.insert("skybox".to_string(), skybox);

    let fullscreen_layout = VertexLayout {
      binding: vk::VertexInputBindingDescription {
        binding: 0,
        stride: 0,
        input_rate: vk::VertexInputRate::VERTEX,
      },
      attributes: Vec::new(),
    };
    let composite = Pipeline::new(
      context.gpu_arc(),
      &PipelineConfig {
        vertex_spirv: COMPOSITE_VERT,
        fragment_spirv: COMPOSITE_FRAG,
        vertex_layout: &fullscreen_layout,
        descriptor_set_layouts: &[global_layout, composite_layout],
        push_constant_size: 0,
        color_formats: std::slice::from_ref(&swapchain_format),
        depth_format: None,
        depth_test: false,
        depth_write: false,
        depth_compare: vk::CompareOp::ALWAYS,
        cull_mode: vk::CullModeFlags::NONE,
        blend: &[false],
      },
    )?;

    // UI layer: premultiplied blend of the overlay target over the swapchain.
    let ui_composite = Pipeline::new(
      context.gpu_arc(),
      &PipelineConfig {
        vertex_spirv: COMPOSITE_VERT,
        fragment_spirv: UI_COMPOSITE_FRAG,
        vertex_layout: &fullscreen_layout,
        descriptor_set_layouts: &[composite_layout],
        push_constant_size: 0,
        color_formats: std::slice::from_ref(&swapchain_format),
        depth_format: None,
        depth_test: false,
        depth_write: false,
        depth_compare: vk::CompareOp::ALWAYS,
        cull_mode: vk::CullModeFlags::NONE,
        blend: &[true],
      },
    )?;

    // Shadow pipeline: depth-only, no descriptor sets (light-view-projection
    // rides in push constants), no culling so shadow casters are complete.
    let shadow = Pipeline::new(
      context.gpu_arc(),
      &PipelineConfig {
        vertex_spirv: SHADOW_VERT,
        fragment_spirv: SHADOW_FRAG,
        vertex_layout: &SHADOW_VERTEX_LAYOUT(),
        descriptor_set_layouts: &[],
        push_constant_size: std::mem::size_of::<[[f32; 4]; 5]>() as u32,
        color_formats: &[],
        depth_format: Some(vk::Format::D32_SFLOAT),
        depth_test: true,
        depth_write: true,
        // Window depth grows with distance, so closer geometry wins with LESS.
        depth_compare: vk::CompareOp::LESS,
        cull_mode: vk::CullModeFlags::NONE,
        blend: &[],
      },
    )?;

    Ok(Self {
      pipelines,
      composite,
      ui_composite,
      shadow,
    })
  }

  pub fn composite(&self) -> &Pipeline {
    &self.composite
  }

  pub fn ui_composite(&self) -> &Pipeline {
    &self.ui_composite
  }

  /// The depth-only shadow pipeline, created against every `ShadowTarget`'s
  /// render pass (they are all built identically, hence compatible).
  pub fn shadow(&self) -> &Pipeline {
    &self.shadow
  }

  pub fn get(&self, name: &str) -> Option<&Pipeline> {
    self.pipelines.get(name)
  }

  /// Pick the pipeline variant for a material's render state.  Falls back to
  /// the base shader when a variant is not registered (for example skybox).
  pub fn get_variant(&self, name: &str, blend: bool, double_sided: bool) -> Option<&Pipeline> {
    let key = variant_key(name, blend, double_sided);
    self
      .pipelines
      .get(&key)
      .or_else(|| self.pipelines.get(name))
  }
}

pub fn variant_key(name: &str, blend: bool, double_sided: bool) -> String {
  match (blend, double_sided) {
    (false, false) => name.to_string(),
    (true, false) => format!("{name}_blend"),
    (false, true) => format!("{name}_double"),
    (true, true) => format!("{name}_blend_double"),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::collections::BTreeSet;

  #[test]
  fn variant_key_encodes_blend_and_double_sided() {
    assert_eq!(variant_key("pbr", false, false), "pbr");
    assert_eq!(variant_key("pbr", true, false), "pbr_blend");
    assert_eq!(variant_key("pbr", false, true), "pbr_double");
    assert_eq!(variant_key("pbr", true, true), "pbr_blend_double");
    assert_eq!(variant_key("unlit", true, true), "unlit_blend_double");
  }

  #[test]
  fn variant_key_is_deterministic_and_prefix_preserving() {
    for name in ["pbr", "unlit", "skybox", "custom_material"] {
      assert_eq!(variant_key(name, false, false), name);
      for blend in [false, true] {
        for double_sided in [false, true] {
          let key = variant_key(name, blend, double_sided);
          assert!(key.starts_with(name), "{key} must start with {name}");
        }
      }
    }
  }

  #[test]
  fn variant_keys_match_the_registered_pipeline_names() {
    // The registry builds exactly these keys in `ShaderRegistry::new`;
    // the naming logic must never drift away from them.
    let expected: BTreeSet<String> = ["pbr", "unlit"]
      .into_iter()
      .flat_map(|name| {
        [
          variant_key(name, false, false),
          variant_key(name, true, false),
          variant_key(name, false, true),
          variant_key(name, true, true),
        ]
      })
      .chain(["skybox".to_string()])
      .collect();

    let registered: BTreeSet<String> = [
      "pbr",
      "pbr_blend",
      "pbr_double",
      "pbr_blend_double",
      "unlit",
      "unlit_blend",
      "unlit_double",
      "unlit_blend_double",
      "skybox",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    assert_eq!(expected, registered);
  }
}
