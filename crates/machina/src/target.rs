//! Offscreen render targets.
//!
//! `RenderTarget` owns a colour image, an optional depth buffer, the render pass
//! that writes them and the framebuffer that binds them together.  Keeping the
//! render pass alive across resizes means pipelines created against it stay
//! valid; only the attachments are recreated.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use ash::vk;

use crate::{Gpu, Image, ImageDesc, ImageView, ImageViewDesc};

/// A single-colour-attachment (plus optional depth) offscreen target.
pub struct RenderTarget {
  gpu: Arc<Gpu>,
  color: Image,
  color_view: ImageView,
  depth: Option<Image>,
  depth_view: Option<ImageView>,
  render_pass: vk::RenderPass,
  framebuffer: vk::Framebuffer,
  extent: vk::Extent2D,
  format: vk::Format,
  depth_format: Option<vk::Format>,
}

impl RenderTarget {
  pub fn new(
    gpu: &Arc<Gpu>,
    width: u32,
    height: u32,
    format: vk::Format,
    depth_format: Option<vk::Format>,
  ) -> Result<Self> {
    let extent = vk::Extent2D {
      width: width.max(1),
      height: height.max(1),
    };
    let render_pass = create_render_pass(gpu, format, depth_format)?;
    let (color, color_view) = create_color_attachment(gpu, extent, format)?;
    let (depth, depth_view) = match depth_format {
      Some(depth_format) => {
        let image = gpu.create_image(&ImageDesc::new(
          extent.width,
          extent.height,
          depth_format,
          vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        ))?;
        let view = gpu.create_image_view(&ImageViewDesc::depth(&image))?;
        (Some(image), Some(view))
      }
      None => (None, None),
    };
    let framebuffer =
      create_framebuffer(gpu, render_pass, extent, &color_view, depth_view.as_ref())?;

    Ok(Self {
      gpu: gpu.clone(),
      color,
      color_view,
      depth,
      depth_view,
      render_pass,
      framebuffer,
      extent,
      format,
      depth_format,
    })
  }

  /// Recreate the attachments if the requested size differs.
  pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
    let extent = vk::Extent2D {
      width: width.max(1),
      height: height.max(1),
    };
    if extent == self.extent {
      return Ok(());
    }

    unsafe {
      self
        .gpu
        .device()
        .destroy_framebuffer(self.framebuffer, None)
    };
    self.framebuffer = vk::Framebuffer::null();
    self.depth_view = None;
    self.depth = None;

    let (color, color_view) = create_color_attachment(&self.gpu, extent, self.format)?;
    self.color = color;
    self.color_view = color_view;

    self.depth = match self.depth_format {
      Some(format) => {
        let image = self.gpu.create_image(&ImageDesc::new(
          extent.width,
          extent.height,
          format,
          vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        ))?;
        self.depth_view = Some(self.gpu.create_image_view(&ImageViewDesc::depth(&image))?);
        Some(image)
      }
      None => None,
    };

    self.framebuffer = create_framebuffer(
      &self.gpu,
      self.render_pass,
      extent,
      &self.color_view,
      self.depth_view.as_ref(),
    )?;
    self.extent = extent;
    Ok(())
  }

  pub fn render_pass(&self) -> vk::RenderPass {
    self.render_pass
  }

  pub fn framebuffer(&self) -> vk::Framebuffer {
    self.framebuffer
  }

  pub fn color_view(&self) -> &ImageView {
    &self.color_view
  }

  pub fn extent(&self) -> vk::Extent2D {
    self.extent
  }

  pub fn format(&self) -> vk::Format {
    self.format
  }
}

impl Drop for RenderTarget {
  fn drop(&mut self) {
    unsafe {
      if self.framebuffer != vk::Framebuffer::null() {
        self
          .gpu
          .device()
          .destroy_framebuffer(self.framebuffer, None);
      }
      if self.render_pass != vk::RenderPass::null() {
        self
          .gpu
          .device()
          .destroy_render_pass(self.render_pass, None);
      }
    }
    // Images and views are RAII handles and are dropped after this body.
  }
}

fn create_color_attachment(
  gpu: &Arc<Gpu>,
  extent: vk::Extent2D,
  format: vk::Format,
) -> Result<(Image, ImageView)> {
  let image = gpu.create_image(&ImageDesc::new(
    extent.width,
    extent.height,
    format,
    vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
  ))?;
  let view = gpu.create_image_view(&ImageViewDesc::new(&image))?;
  Ok((image, view))
}

fn create_framebuffer(
  gpu: &Arc<Gpu>,
  render_pass: vk::RenderPass,
  extent: vk::Extent2D,
  color_view: &ImageView,
  depth_view: Option<&ImageView>,
) -> Result<vk::Framebuffer> {
  let attachments: Vec<vk::ImageView> = match depth_view {
    Some(depth) => vec![color_view.raw(), depth.raw()],
    None => vec![color_view.raw()],
  };
  let info = vk::FramebufferCreateInfo::default()
    .render_pass(render_pass)
    .attachments(&attachments)
    .width(extent.width)
    .height(extent.height)
    .layers(1);
  unsafe { gpu.device().create_framebuffer(&info, None) }.context("failed to create framebuffer")
}

fn create_render_pass(
  gpu: &Arc<Gpu>,
  format: vk::Format,
  depth_format: Option<vk::Format>,
) -> Result<vk::RenderPass> {
  let color = vk::AttachmentDescription::default()
    .format(format)
    .samples(vk::SampleCountFlags::TYPE_1)
    .load_op(vk::AttachmentLoadOp::CLEAR)
    .store_op(vk::AttachmentStoreOp::STORE)
    .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
    .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
    .initial_layout(vk::ImageLayout::UNDEFINED)
    .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);

  let color_ref = vk::AttachmentReference::default()
    .attachment(0)
    .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);

  let (attachments, depth_ref) = match depth_format {
    Some(depth_format) => {
      let depth = vk::AttachmentDescription::default()
        .format(depth_format)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
        .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
      let depth_ref = vk::AttachmentReference::default()
        .attachment(1)
        .layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
      (vec![color, depth], Some(depth_ref))
    }
    None => (vec![color], None),
  };

  let mut subpass = vk::SubpassDescription::default()
    .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
    .color_attachments(std::slice::from_ref(&color_ref));
  if let Some(depth) = depth_ref.as_ref() {
    subpass = subpass.depth_stencil_attachment(depth);
  }

  let dependency = vk::SubpassDependency::default()
    .src_subpass(vk::SUBPASS_EXTERNAL)
    .dst_subpass(0)
    .src_stage_mask(
      vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
        | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
    )
    .dst_stage_mask(
      vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
        | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
    )
    .src_access_mask(vk::AccessFlags::empty())
    .dst_access_mask(
      vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
    );

  // Make the colour attachment visible to the composite pass that samples it.
  let read_dependency = vk::SubpassDependency::default()
    .src_subpass(0)
    .dst_subpass(vk::SUBPASS_EXTERNAL)
    .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
    .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
    .dst_access_mask(vk::AccessFlags::SHADER_READ);

  let dependencies = [dependency, read_dependency];
  let info = vk::RenderPassCreateInfo::default()
    .attachments(&attachments)
    .subpasses(std::slice::from_ref(&subpass))
    .dependencies(&dependencies);

  unsafe { gpu.device().create_render_pass(&info, None) }.context("failed to create render pass")
}
