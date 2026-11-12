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

const VERT: &[u8] = include_bytes!("../../../assets/shaders/compiled/slang/vert.spv");
const FRAG: &[u8] = include_bytes!("../../../assets/shaders/compiled/slang/frag.spv");
const UNLIT_FRAG: &[u8] = include_bytes!("../../../assets/shaders/compiled/slang/unlit_frag.spv");
const SKYBOX_VERT: &[u8] = include_bytes!("../../../assets/shaders/compiled/slang/skybox_vert.spv");
const SKYBOX_FRAG: &[u8] = include_bytes!("../../../assets/shaders/compiled/slang/skybox_frag.spv");
const COMPOSITE_VERT: &[u8] =
  include_bytes!("../../../assets/shaders/compiled/slang/composite_vert.spv");
const COMPOSITE_FRAG: &[u8] =
  include_bytes!("../../../assets/shaders/compiled/slang/composite_frag.spv");

/// Map from material shader name to a compiled pipeline.
pub struct ShaderRegistry {
  pipelines: HashMap<String, Pipeline>,
  composite: Pipeline,
}

impl ShaderRegistry {
  /// Build the scene pipelines against `scene_render_pass` (the offscreen HDR
  /// target) and the composite pipeline against the swapchain render pass.
  pub fn new(
    context: &Context,
    scene_render_pass: vk::RenderPass,
    global_layout: &DescriptorSetLayout,
    material_layout: &DescriptorSetLayout,
    composite_layout: &DescriptorSetLayout,
  ) -> Result<Self> {
    let vertex_layout = Vertex::layout();
    let scene_layouts = [global_layout, material_layout];

    let build =
      |fragment_spirv: &'static [u8], blend: bool, double_sided: bool| -> Result<Pipeline> {
        Pipeline::new(
          context.gpu_arc(),
          scene_render_pass,
          &PipelineConfig {
            vertex_spirv: VERT,
            fragment_spirv,
            vertex_layout: &vertex_layout,
            descriptor_set_layouts: &scene_layouts,
            push_constant_size: 128,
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
            blend,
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
      scene_render_pass,
      &PipelineConfig {
        vertex_spirv: SKYBOX_VERT,
        fragment_spirv: SKYBOX_FRAG,
        vertex_layout: &vertex_layout,
        descriptor_set_layouts: &scene_layouts,
        push_constant_size: 128,
        depth_test: true,
        depth_write: false,
        depth_compare: vk::CompareOp::ALWAYS,
        cull_mode: vk::CullModeFlags::NONE,
        blend: false,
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
    let composite = context.create_pipeline(&PipelineConfig {
      vertex_spirv: COMPOSITE_VERT,
      fragment_spirv: COMPOSITE_FRAG,
      vertex_layout: &fullscreen_layout,
      descriptor_set_layouts: &[global_layout, composite_layout],
      push_constant_size: 0,
      depth_test: false,
      depth_write: false,
      depth_compare: vk::CompareOp::ALWAYS,
      cull_mode: vk::CullModeFlags::NONE,
      blend: false,
    })?;

    Ok(Self {
      pipelines,
      composite,
    })
  }

  pub fn composite(&self) -> &Pipeline {
    &self.composite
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
