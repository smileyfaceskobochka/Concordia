use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use ash::vk;

use crate::{Buffer, DescriptorSet, Gpu, Pipeline, TIMEOUT};

/// Result of acquiring a swapchain image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcquireStatus {
  Image(u32),
  Suboptimal(u32),
  OutOfDate,
}

/// A Vulkan command pool.
pub struct CommandPool {
  gpu: Arc<Gpu>,
  raw: vk::CommandPool,
}

impl CommandPool {
  pub fn new(gpu: Arc<Gpu>, flags: vk::CommandPoolCreateFlags) -> Result<Self> {
    let info = vk::CommandPoolCreateInfo::default()
      .queue_family_index(gpu.queue_family())
      .flags(flags);
    let raw = unsafe { gpu.device().create_command_pool(&info, None) }
      .context("failed to create command pool")?;
    Ok(Self { gpu, raw })
  }

  pub fn raw(&self) -> vk::CommandPool {
    self.raw
  }

  pub fn allocate(&self, count: u32) -> Result<Vec<CommandBuffer>> {
    let info = vk::CommandBufferAllocateInfo::default()
      .command_pool(self.raw)
      .level(vk::CommandBufferLevel::PRIMARY)
      .command_buffer_count(count);
    let raw = unsafe { self.gpu.device().allocate_command_buffers(&info) }
      .context("failed to allocate command buffers")?;
    Ok(
      raw
        .into_iter()
        .map(|raw| CommandBuffer::new(self.gpu.clone(), raw))
        .collect(),
    )
  }
}

impl Drop for CommandPool {
  fn drop(&mut self) {
    unsafe { self.gpu.device().destroy_command_pool(self.raw, None) };
  }
}

/// A primary command buffer allocated from a [`CommandPool`].
pub struct CommandBuffer {
  gpu: Arc<Gpu>,
  raw: vk::CommandBuffer,
}

impl CommandBuffer {
  pub fn raw(&self) -> vk::CommandBuffer {
    self.raw
  }

  pub fn reset(&self) -> Result<()> {
    unsafe {
      self
        .gpu
        .device()
        .reset_command_buffer(self.raw, vk::CommandBufferResetFlags::empty())
    }
    .context("failed to reset command buffer")
  }

  pub fn begin(&self, one_time_submit: bool) -> Result<()> {
    let flags = if one_time_submit {
      vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
    } else {
      vk::CommandBufferUsageFlags::empty()
    };
    let info = vk::CommandBufferBeginInfo::default().flags(flags);
    unsafe { self.gpu.device().begin_command_buffer(self.raw, &info) }
      .context("failed to begin command buffer")
  }

  pub fn end(&self) -> Result<()> {
    unsafe { self.gpu.device().end_command_buffer(self.raw) }
      .context("failed to end command buffer")
  }

  /// Begin dynamic rendering with one colour attachment (optionally depth).
  ///
  /// Replaces render passes entirely (Vulkan 1.3 `dynamic_rendering`): the
  /// caller transitions the attachment images into their attachment layouts
  /// with `image_barrier2` and back afterwards.
  pub fn begin_rendering(
    &self,
    color_view: Option<vk::ImageView>,
    color_clear: [f32; 4],
    depth_view: Option<vk::ImageView>,
    depth_clear: f32,
    extent: vk::Extent2D,
  ) {
    let color_attachments = color_view.map(|view| {
      vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
          color: vk::ClearColorValue { float32: color_clear },
        })
    });

    let depth_attachment = depth_view.map(|view| {
      vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
          depth_stencil: vk::ClearDepthStencilValue {
            depth: depth_clear,
            stencil: 0,
          },
        })
    });

    let mut rendering_info = vk::RenderingInfo::default()
      .render_area(vk::Rect2D {
        offset: vk::Offset2D { x: 0, y: 0 },
        extent,
      })
      .layer_count(1);
    if let Some(attachments) = color_attachments.as_ref() {
      rendering_info = rendering_info.color_attachments(std::slice::from_ref(attachments));
    }
    if let Some(attachment) = depth_attachment.as_ref() {
      rendering_info = rendering_info.depth_attachment(attachment);
    }

    unsafe {
      self.gpu.device().cmd_begin_rendering(self.raw, &rendering_info);
    }
  }

  pub fn end_rendering(&self) {
    unsafe { self.gpu.device().cmd_end_rendering(self.raw) };
  }

  /// Record one full-image layout barrier (synchronization2), used by the
  /// frame loop to toggle attachments between attachment, sampled and
  /// present layouts.
  #[allow(clippy::too_many_arguments)]
  pub fn image_barrier2(
    &self,
    image: vk::Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
    aspect: vk::ImageAspectFlags,
  ) {
    self.image_barrier2_layers(
      image,
      old_layout,
      new_layout,
      1,
      src_stage,
      src_access,
      dst_stage,
      dst_access,
      aspect,
    );
  }

  /// Multi-layer variant of [`Self::image_barrier2`] (shadow atlases).
  #[allow(clippy::too_many_arguments)]
  pub fn image_barrier2_layers(
    &self,
    image: vk::Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    layer_count: u32,
    src_stage: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
    aspect: vk::ImageAspectFlags,
  ) {
    let barrier = vk::ImageMemoryBarrier2::default()
      .old_layout(old_layout)
      .new_layout(new_layout)
      .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
      .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
      .image(image)
      .subresource_range(
        vk::ImageSubresourceRange::default()
          .aspect_mask(aspect)
          .base_mip_level(0)
          .level_count(1)
          .base_array_layer(0)
          .layer_count(layer_count),
      )
      .src_stage_mask(src_stage)
      .src_access_mask(src_access)
      .dst_stage_mask(dst_stage)
      .dst_access_mask(dst_access);
    let dependency = vk::DependencyInfo::default().image_memory_barriers(std::slice::from_ref(
      &barrier,
    ));
    unsafe {
      self
        .gpu
        .device()
        .cmd_pipeline_barrier2(self.raw, &dependency);
    }
  }

  pub fn set_viewport(&self, extent: vk::Extent2D) {
    let viewport = vk::Viewport {
      x: 0.0,
      y: 0.0,
      width: extent.width as f32,
      height: extent.height as f32,
      min_depth: 0.0,
      max_depth: 1.0,
    };
    unsafe {
      self
        .gpu
        .device()
        .cmd_set_viewport(self.raw, 0, std::slice::from_ref(&viewport));
    }
  }

  pub fn set_scissor(&self, extent: vk::Extent2D) {
    let scissor = vk::Rect2D {
      offset: vk::Offset2D { x: 0, y: 0 },
      extent,
    };
    unsafe {
      self
        .gpu
        .device()
        .cmd_set_scissor(self.raw, 0, std::slice::from_ref(&scissor));
    }
  }

  pub fn bind_pipeline(&self, pipeline: &Pipeline) {
    unsafe {
      self.gpu.device().cmd_bind_pipeline(
        self.raw,
        vk::PipelineBindPoint::GRAPHICS,
        pipeline.raw(),
      );
    }
  }

  pub fn bind_descriptor_sets(&self, pipeline: &Pipeline, first_set: u32, sets: &[&DescriptorSet]) {
    let raw: Vec<vk::DescriptorSet> = sets.iter().map(|set| set.raw()).collect();
    unsafe {
      self.gpu.device().cmd_bind_descriptor_sets(
        self.raw,
        vk::PipelineBindPoint::GRAPHICS,
        pipeline.layout(),
        first_set,
        &raw,
        &[],
      );
    }
  }

  pub fn push_constants(
    &self,
    pipeline: &Pipeline,
    stages: vk::ShaderStageFlags,
    offset: u32,
    data: &[u8],
  ) {
    unsafe {
      self
        .gpu
        .device()
        .cmd_push_constants(self.raw, pipeline.layout(), stages, offset, data);
    }
  }

  pub fn bind_vertex_buffer(&self, buffer: &Buffer) {
    unsafe {
      self
        .gpu
        .device()
        .cmd_bind_vertex_buffers(self.raw, 0, &[buffer.raw()], &[0]);
    }
  }

  pub fn bind_index_buffer(&self, buffer: &Buffer) {
    unsafe {
      self
        .gpu
        .device()
        .cmd_bind_index_buffer(self.raw, buffer.raw(), 0, vk::IndexType::UINT32);
    }
  }

  pub fn draw(&self, vertex_count: u32) {
    unsafe {
      self.gpu.device().cmd_draw(self.raw, vertex_count, 1, 0, 0);
    }
  }

  pub fn draw_indexed(&self, index_count: u32) {
    unsafe {
      self
        .gpu
        .device()
        .cmd_draw_indexed(self.raw, index_count, 1, 0, 0, 0);
    }
  }
}

// Kept in a separate field to avoid a second argument on every recording call.
impl CommandBuffer {
  pub(crate) fn new(gpu: Arc<Gpu>, raw: vk::CommandBuffer) -> Self {
    Self { gpu, raw }
  }
}

/// A binary semaphore.
pub struct Semaphore {
  gpu: Arc<Gpu>,
  raw: vk::Semaphore,
}

impl Semaphore {
  pub fn new(gpu: Arc<Gpu>) -> Result<Self> {
    let info = vk::SemaphoreCreateInfo::default();
    let raw = unsafe { gpu.device().create_semaphore(&info, None) }
      .context("failed to create semaphore")?;
    Ok(Self { gpu, raw })
  }

  pub fn raw(&self) -> vk::Semaphore {
    self.raw
  }
}

impl Drop for Semaphore {
  fn drop(&mut self) {
    unsafe { self.gpu.device().destroy_semaphore(self.raw, None) };
  }
}

/// A fence.
pub struct Fence {
  gpu: Arc<Gpu>,
  raw: vk::Fence,
}

impl Fence {
  pub fn new(gpu: Arc<Gpu>, signaled: bool) -> Result<Self> {
    let flags = if signaled {
      vk::FenceCreateFlags::SIGNALED
    } else {
      vk::FenceCreateFlags::empty()
    };
    let info = vk::FenceCreateInfo::default().flags(flags);
    let raw =
      unsafe { gpu.device().create_fence(&info, None) }.context("failed to create fence")?;
    Ok(Self { gpu, raw })
  }

  pub fn raw(&self) -> vk::Fence {
    self.raw
  }

  pub fn wait(&self) -> Result<()> {
    let fences = [self.raw];
    unsafe { self.gpu.device().wait_for_fences(&fences, true, TIMEOUT) }
      .context("failed to wait for fence")
  }

  pub fn wait_timeout(&self, timeout: u64) -> Result<bool> {
    let fences = [self.raw];
    match unsafe { self.gpu.device().wait_for_fences(&fences, true, timeout) } {
      Ok(()) => Ok(true),
      Err(vk::Result::TIMEOUT) => Ok(false),
      Err(err) => bail!("failed to wait for fence: {err:?}"),
    }
  }

  pub fn reset(&self) -> Result<()> {
    let fences = [self.raw];
    unsafe { self.gpu.device().reset_fences(&fences) }.context("failed to reset fence")
  }
}

impl Drop for Fence {
  fn drop(&mut self) {
    unsafe { self.gpu.device().destroy_fence(self.raw, None) };
  }
}

/// Per-frame synchronization primitives.
pub struct SyncObjects {
  pub(crate) image_available: Vec<Semaphore>,
  pub(crate) render_finished: Vec<Semaphore>,
  pub(crate) in_flight: Vec<Fence>,
}

impl SyncObjects {
  pub fn new(gpu: &Arc<Gpu>, frames: usize) -> Result<Self> {
    let mut image_available = Vec::with_capacity(frames);
    let mut render_finished = Vec::with_capacity(frames);
    let mut in_flight = Vec::with_capacity(frames);

    for _ in 0..frames {
      image_available.push(Semaphore::new(gpu.clone())?);
      render_finished.push(Semaphore::new(gpu.clone())?);
      in_flight.push(Fence::new(gpu.clone(), true)?);
    }

    Ok(Self {
      image_available,
      render_finished,
      in_flight,
    })
  }

  pub fn len(&self) -> usize {
    self.in_flight.len()
  }

  pub fn image_available(&self, frame: usize) -> Option<&Semaphore> {
    self.image_available.get(frame)
  }

  pub fn render_finished(&self, frame: usize) -> Option<&Semaphore> {
    self.render_finished.get(frame)
  }

  pub fn in_flight(&self, frame: usize) -> Option<&Fence> {
    self.in_flight.get(frame)
  }
}
