//! Offscreen render targets.
//!
//! With dynamic rendering (Vulkan 1.3) there are no render passes or
//! framebuffers: `RenderTarget` and `ShadowTarget` own their attachment
//! images and views, and the frame loop binds the views directly to
//! `vkCmdBeginRendering` after transitioning them into attachment layouts.

use std::sync::Arc;

use anyhow::Result;
use ash::vk;

use crate::{Gpu, Image, ImageDesc, ImageView, ImageViewDesc};

/// A single-colour-attachment (plus optional depth) offscreen target.
pub struct RenderTarget {
  gpu: Arc<Gpu>,
  color: Image,
  color_view: ImageView,
  depth: Option<Image>,
  depth_view: Option<ImageView>,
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

    Ok(Self {
      gpu: gpu.clone(),
      color,
      color_view,
      depth,
      depth_view,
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

    self.extent = extent;
    Ok(())
  }

  pub fn color_view(&self) -> &ImageView {
    &self.color_view
  }

  pub fn depth_view(&self) -> Option<&ImageView> {
    self.depth_view.as_ref()
  }

  pub fn extent(&self) -> vk::Extent2D {
    self.extent
  }

  pub fn format(&self) -> vk::Format {
    self.format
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

/// A depth-only shadow-map target with `layers` array layers.
///
/// The image is moved to `DEPTH_ATTACHMENT_OPTIMAL` once at creation; the
/// frame loop then toggles between attachment and `DEPTH_READ_ONLY` layouts
/// with explicit `synchronization2` barriers (recorded in
/// `nucleus::draw_frame`), because the sampling scene pass and the shadow
/// passes share one command buffer per frame.  Each layer is rendered
/// through its per-layer 2D view bound to `vkCmdBeginRendering`.
pub struct ShadowTarget {
  gpu: Arc<Gpu>,
  image: Image,
  layer_views: Vec<ImageView>,
  extent: vk::Extent2D,
  format: vk::Format,
}

impl ShadowTarget {
  /// The raw depth image, for frame-loop layout barriers.
  pub fn image(&self) -> vk::Image {
    self.image.raw()
  }

  pub fn new(
    gpu: &Arc<Gpu>,
    width: u32,
    height: u32,
    layers: u32,
    format: vk::Format,
    cube_compatible: bool,
  ) -> Result<Self> {
    let extent = vk::Extent2D {
      width: width.max(1),
      height: height.max(1),
    };

    let mut desc = ImageDesc::new(
      extent.width,
      extent.height,
      format,
      vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
    );
    if cube_compatible {
      desc.flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
    }
    desc.layers = layers.max(1);
    let image = gpu.create_image(&desc)?;
    gpu.transition_image_layout(
      &image,
      vk::ImageLayout::UNDEFINED,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
      desc.layers,
      1,
    )?;

    let mut layer_views = Vec::with_capacity(desc.layers as usize);
    for layer in 0..desc.layers {
      let view = gpu.create_image_view(&ImageViewDesc {
        image: image.raw(),
        view_type: vk::ImageViewType::TYPE_2D,
        format,
        aspect: vk::ImageAspectFlags::DEPTH,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: layer,
        layer_count: 1,
      })?;
      layer_views.push(view);
    }

    Ok(Self {
      gpu: gpu.clone(),
      image,
      layer_views,
      extent,
      format,
    })
  }

  /// The per-layer 2D view bound as the depth attachment when rendering that
  /// layer's shadow map.
  pub fn layer_view(&self, layer: u32) -> Option<vk::ImageView> {
    self
      .layer_views
      .get(layer as usize)
      .map(|view| view.raw())
  }

  pub fn layer_count(&self) -> u32 {
    self.layer_views.len() as u32
  }

  pub fn extent(&self) -> vk::Extent2D {
    self.extent
  }

  pub fn format(&self) -> vk::Format {
    self.format
  }

  /// Full-image view over every layer, for array sampling (CSM / spot).
  pub fn sampled_view(&self) -> Result<ImageView> {
    self.gpu.create_image_view(&ImageViewDesc {
      image: self.image.raw(),
      view_type: vk::ImageViewType::TYPE_2D_ARRAY,
      format: self.format,
      aspect: vk::ImageAspectFlags::DEPTH,
      base_mip_level: 0,
      level_count: 1,
      base_array_layer: 0,
      layer_count: self.layer_views.len() as u32,
    })
  }

  /// Cube view over the six layers starting at `base_layer`.  The image must
  /// have been created with `CUBE_COMPATIBLE`.  Unused by the current point
  /// shadow path (which samples the 2D-array view with a manual face mapping).
  pub fn cube_view(&self, base_layer: u32) -> Result<ImageView> {
    self.gpu.create_image_view(&ImageViewDesc {
      image: self.image.raw(),
      view_type: vk::ImageViewType::CUBE,
      format: self.format,
      aspect: vk::ImageAspectFlags::DEPTH,
      base_mip_level: 0,
      level_count: 1,
      base_array_layer: base_layer,
      layer_count: 6,
    })
  }
}
