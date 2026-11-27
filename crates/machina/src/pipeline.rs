use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use ash::vk;

use crate::{DescriptorSetLayout, Gpu};

/// Vertex input configuration for a graphics pipeline.
#[derive(Clone, Debug)]
pub struct VertexLayout {
  pub binding: vk::VertexInputBindingDescription,
  pub attributes: Vec<vk::VertexInputAttributeDescription>,
}

/// Everything needed to build a graphics pipeline.
pub struct PipelineConfig<'a> {
  pub vertex_spirv: &'a [u8],
  pub fragment_spirv: &'a [u8],
  pub vertex_layout: &'a VertexLayout,
  pub descriptor_set_layouts: &'a [&'a DescriptorSetLayout],
  pub push_constant_size: u32,
  /// Colour attachment formats the pipeline will render into (dynamic
  /// rendering).  An empty slice means a depth-only pipeline.
  pub color_formats: &'a [vk::Format],
  /// Depth attachment format, when the pipeline renders depth.
  pub depth_format: Option<vk::Format>,
  pub depth_test: bool,
  pub depth_write: bool,
  pub depth_compare: vk::CompareOp,
  pub cull_mode: vk::CullModeFlags,
  /// Enable straight-alpha blending for transparent materials.  One flag per
  /// colour attachment (e.g. `[true, false]` blends the HDR colour but lets
  /// the second attachment — the shadow history — overwrite).
  pub blend: &'a [bool],
}

/// A graphics pipeline and its layout.
pub struct Pipeline {
  gpu: Arc<Gpu>,
  raw: vk::Pipeline,
  layout: vk::PipelineLayout,
}

impl Pipeline {
  pub fn new(gpu: Arc<Gpu>, config: &PipelineConfig<'_>) -> Result<Self> {
    let vert = create_shader_module(&gpu, config.vertex_spirv, "vertex")?;
    let frag = create_shader_module(&gpu, config.fragment_spirv, "fragment")?;

    let stages = [
      vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::VERTEX)
        .module(vert)
        .name(c"main"),
      vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::FRAGMENT)
        .module(frag)
        .name(c"main"),
    ];

    let bindings = [config.vertex_layout.binding];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
      .vertex_binding_descriptions(&bindings)
      .vertex_attribute_descriptions(&config.vertex_layout.attributes);

    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
      .topology(vk::PrimitiveTopology::TRIANGLE_LIST)
      .primitive_restart_enable(false);

    let viewport_state = vk::PipelineViewportStateCreateInfo::default()
      .viewport_count(1)
      .scissor_count(1);

    let raster = vk::PipelineRasterizationStateCreateInfo::default()
      .depth_clamp_enable(false)
      .rasterizer_discard_enable(false)
      .polygon_mode(vk::PolygonMode::FILL)
      .line_width(1.0)
      .cull_mode(config.cull_mode)
      .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
      .depth_bias_enable(false);

    let multisample = vk::PipelineMultisampleStateCreateInfo::default()
      .rasterization_samples(vk::SampleCountFlags::TYPE_1);

    let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
      .depth_test_enable(config.depth_test)
      .depth_write_enable(config.depth_write)
      .depth_compare_op(config.depth_compare)
      .depth_bounds_test_enable(false)
      .stencil_test_enable(false);

    let blend_attachment = |blend: bool| {
      let mut state = vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(
          vk::ColorComponentFlags::R
            | vk::ColorComponentFlags::G
            | vk::ColorComponentFlags::B
            | vk::ColorComponentFlags::A,
        )
        .blend_enable(blend);
      if blend {
        // Premultiplied alpha: the fragment shader outputs colour already
        // multiplied by its coverage, except for transmitted materials where
        // the surface reflection is added at full strength.
        state = state
          .src_color_blend_factor(vk::BlendFactor::ONE)
          .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
          .color_blend_op(vk::BlendOp::ADD)
          .src_alpha_blend_factor(vk::BlendFactor::ONE)
          .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
          .alpha_blend_op(vk::BlendOp::ADD);
      }
      state
    };

    let blend_states: Vec<vk::PipelineColorBlendAttachmentState> = config
      .color_formats
      .iter()
      .enumerate()
      .map(|(index, _)| {
        blend_attachment(
          config
            .blend
            .get(index)
            .or_else(|| config.blend.first())
            .copied()
            .unwrap_or(false),
        )
      })
      .collect();

    let color_blend = vk::PipelineColorBlendStateCreateInfo::default()
      .logic_op_enable(false)
      .attachments(&blend_states);

    let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic_state =
      vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

    let set_layouts: Vec<vk::DescriptorSetLayout> = config
      .descriptor_set_layouts
      .iter()
      .map(|layout| layout.raw())
      .collect();

    let push_range = vk::PushConstantRange::default()
      .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
      .offset(0)
      .size(config.push_constant_size);

    let mut layout_info = vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts);
    if config.push_constant_size > 0 {
      layout_info = layout_info.push_constant_ranges(std::slice::from_ref(&push_range));
    }

    let layout = unsafe { gpu.device().create_pipeline_layout(&layout_info, None) }
      .context("failed to create pipeline layout")?;

    // Dynamic rendering: pipelines declare their attachment formats instead
    // of binding to a render pass.
    let mut rendering_info =
      vk::PipelineRenderingCreateInfo::default().color_attachment_formats(config.color_formats);
    if let Some(depth_format) = config.depth_format {
      rendering_info = rendering_info.depth_attachment_format(depth_format);
    }

    let pipeline_info = vk::GraphicsPipelineCreateInfo::default()
      .stages(&stages)
      .vertex_input_state(&vertex_input)
      .input_assembly_state(&input_assembly)
      .viewport_state(&viewport_state)
      .rasterization_state(&raster)
      .multisample_state(&multisample)
      .depth_stencil_state(&depth_stencil)
      .color_blend_state(&color_blend)
      .dynamic_state(&dynamic_state)
      .layout(layout)
      .push_next(&mut rendering_info);

    let pipelines = unsafe {
      gpu.device().create_graphics_pipelines(
        vk::PipelineCache::null(),
        std::slice::from_ref(&pipeline_info),
        None,
      )
    }
    .map_err(|(_, err)| anyhow::anyhow!("failed to create graphics pipeline: {err:?}"))?;

    unsafe {
      gpu.device().destroy_shader_module(vert, None);
      gpu.device().destroy_shader_module(frag, None);
    }

    Ok(Self {
      gpu,
      raw: pipelines[0],
      layout,
    })
  }

  pub fn raw(&self) -> vk::Pipeline {
    self.raw
  }

  pub fn layout(&self) -> vk::PipelineLayout {
    self.layout
  }
}

impl Drop for Pipeline {
  fn drop(&mut self) {
    unsafe {
      self.gpu.device().destroy_pipeline(self.raw, None);
      self.gpu.device().destroy_pipeline_layout(self.layout, None);
    }
  }
}

fn create_shader_module(gpu: &Gpu, bytes: &[u8], label: &str) -> Result<vk::ShaderModule> {
  if bytes.is_empty() || bytes.len() % 4 != 0 {
    bail!(
      "{label} shader is not valid SPIR-V (length {})",
      bytes.len()
    );
  }

  let mut words = vec![0u32; bytes.len() / 4];
  for (word, chunk) in words.iter_mut().zip(bytes.chunks_exact(4)) {
    *word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
  }

  let info = vk::ShaderModuleCreateInfo::default().code(&words);
  unsafe { gpu.device().create_shader_module(&info, None) }
    .with_context(|| format!("failed to create {label} shader module"))
}
