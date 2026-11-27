use std::sync::{Arc, Mutex, Weak};

use anyhow::{Context as _, Result, bail};
use ash::{Device, Instance, vk};
use gpu_allocator::{
  MemoryLocation,
  vulkan::{
    Allocation, AllocationCreateDesc, AllocationScheme, Allocator as GpuAllocator,
    AllocatorCreateDesc,
  },
};

use crate::TIMEOUT;

/// Where an allocation should live.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryKind {
  GpuOnly,
  CpuToGpu,
  GpuToCpu,
}

impl MemoryKind {
  fn location(self) -> MemoryLocation {
    match self {
      Self::GpuOnly => MemoryLocation::GpuOnly,
      Self::CpuToGpu => MemoryLocation::CpuToGpu,
      Self::GpuToCpu => MemoryLocation::GpuToCpu,
    }
  }
}

/// A safe owner of the logical device, its queue, and the GPU allocator.
///
/// All GPU resource wrappers keep an `Arc<Gpu>` alive so allocations are always
/// released before the device itself.
pub struct Gpu {
  pub(crate) instance: Instance,
  pub(crate) device: Device,
  pub(crate) physical_device: vk::PhysicalDevice,
  pub(crate) queue: vk::Queue,
  pub(crate) queue_family: u32,
  pub(crate) allocator: Mutex<Option<GpuAllocator>>,
  pub(crate) upload_pool: vk::CommandPool,
  self_ref: Weak<Gpu>,
}

impl Gpu {
  pub(crate) fn new(
    instance: Instance,
    device: Device,
    physical_device: vk::PhysicalDevice,
    queue: vk::Queue,
    queue_family: u32,
  ) -> Result<Arc<Self>> {
    let allocator = GpuAllocator::new(&AllocatorCreateDesc {
      instance: instance.clone(),
      device: device.clone(),
      physical_device,
      debug_settings: Default::default(),
      buffer_device_address: false,
      allocation_sizes: Default::default(),
    })
    .context("failed to create gpu-allocator")?;

    let pool_info = vk::CommandPoolCreateInfo::default()
      .queue_family_index(queue_family)
      .flags(vk::CommandPoolCreateFlags::TRANSIENT);
    let upload_pool = unsafe { device.create_command_pool(&pool_info, None) }
      .context("failed to create upload command pool")?;

    Ok(Arc::new_cyclic(|self_ref| Self {
      instance,
      device,
      physical_device,
      queue,
      queue_family,
      allocator: Mutex::new(Some(allocator)),
      upload_pool,
      self_ref: self_ref.clone(),
    }))
  }

  pub fn device(&self) -> &Device {
    &self.device
  }

  pub fn instance(&self) -> &Instance {
    &self.instance
  }

  pub fn physical_device(&self) -> vk::PhysicalDevice {
    self.physical_device
  }

  pub fn queue(&self) -> vk::Queue {
    self.queue
  }

  pub fn queue_family(&self) -> u32 {
    self.queue_family
  }

  pub fn wait_idle(&self) -> Result<()> {
    unsafe { self.device.device_wait_idle() }.context("vkDeviceWaitIdle failed")?;
    Ok(())
  }

  /// Allocate a buffer and bind memory to it.
  pub fn create_buffer(
    &self,
    size: u64,
    usage: vk::BufferUsageFlags,
    kind: MemoryKind,
    name: &str,
  ) -> Result<Buffer> {
    if size == 0 {
      bail!("cannot create a zero-sized buffer ({name})");
    }

    let info = vk::BufferCreateInfo::default()
      .size(size)
      .usage(usage)
      .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let raw = unsafe { self.device.create_buffer(&info, None) }
      .with_context(|| format!("failed to create buffer {name}"))?;
    let requirements = unsafe { self.device.get_buffer_memory_requirements(raw) };

    let allocation = self
      .allocate(requirements, kind, true, name)
      .with_context(|| format!("failed to allocate memory for buffer {name}"))?;

    unsafe {
      self
        .device
        .bind_buffer_memory(raw, allocation.memory(), allocation.offset())
    }
    .with_context(|| format!("failed to bind memory for buffer {name}"))?;

    Ok(Buffer {
      gpu: self.arc(),
      raw,
      allocation: Some(allocation),
      size,
    })
  }

  /// Create a GPU buffer and upload `data` through a staging buffer.
  pub fn create_buffer_init(
    &self,
    data: &[u8],
    usage: vk::BufferUsageFlags,
    name: &str,
  ) -> Result<Buffer> {
    let size = data.len() as u64;
    let mut staging = self.create_buffer(
      size,
      vk::BufferUsageFlags::TRANSFER_SRC,
      MemoryKind::CpuToGpu,
      &format!("{name} staging"),
    )?;
    staging.write(data)?;

    let dst = self.create_buffer(
      size,
      usage | vk::BufferUsageFlags::TRANSFER_DST,
      MemoryKind::GpuOnly,
      name,
    )?;
    self.copy_buffer(&staging, &dst, size)?;
    Ok(dst)
  }

  /// Create a sampled image.
  pub fn create_image(&self, desc: &ImageDesc) -> Result<Image> {
    let info = vk::ImageCreateInfo::default()
      .image_type(vk::ImageType::TYPE_2D)
      .format(desc.format)
      .extent(vk::Extent3D {
        width: desc.width,
        height: desc.height,
        depth: 1,
      })
      .mip_levels(desc.mip_levels)
      .array_layers(desc.layers)
      .samples(vk::SampleCountFlags::TYPE_1)
      .tiling(desc.tiling)
      .usage(desc.usage)
      .sharing_mode(vk::SharingMode::EXCLUSIVE)
      .initial_layout(vk::ImageLayout::UNDEFINED)
      .flags(desc.flags);

    let raw = unsafe { self.device.create_image(&info, None) }.context("failed to create image")?;
    let requirements = unsafe { self.device.get_image_memory_requirements(raw) };
    let allocation = self
      .allocate(requirements, desc.memory, false, "image")
      .context("failed to allocate image memory")?;

    unsafe {
      self
        .device
        .bind_image_memory(raw, allocation.memory(), allocation.offset())
    }
    .context("failed to bind image memory")?;

    Ok(Image {
      gpu: self.arc(),
      raw,
      allocation: Some(allocation),
      format: desc.format,
      width: desc.width,
      height: desc.height,
      mip_levels: desc.mip_levels,
      layers: desc.layers,
    })
  }

  pub fn create_image_view(&self, desc: &ImageViewDesc) -> Result<ImageView> {
    let info = vk::ImageViewCreateInfo::default()
      .image(desc.image)
      .view_type(desc.view_type)
      .format(desc.format)
      .components(vk::ComponentMapping::default())
      .subresource_range(
        vk::ImageSubresourceRange::default()
          .aspect_mask(desc.aspect)
          .base_mip_level(desc.base_mip_level)
          .level_count(desc.level_count)
          .base_array_layer(desc.base_array_layer)
          .layer_count(desc.layer_count),
      );

    let raw = unsafe { self.device.create_image_view(&info, None) }
      .context("failed to create image view")?;
    Ok(ImageView {
      gpu: self.arc(),
      raw,
      image: desc.image,
    })
  }

  pub fn create_sampler(&self, desc: &SamplerDesc) -> Result<Sampler> {
    let info = vk::SamplerCreateInfo::default()
      .mag_filter(desc.mag_filter)
      .min_filter(desc.min_filter)
      .address_mode_u(desc.address_mode)
      .address_mode_v(desc.address_mode)
      .address_mode_w(desc.address_mode)
      .anisotropy_enable(desc.anisotropy_enable)
      .max_anisotropy(desc.max_anisotropy)
      .border_color(vk::BorderColor::INT_OPAQUE_BLACK)
      .unnormalized_coordinates(false)
      .compare_enable(false)
      .compare_op(vk::CompareOp::ALWAYS)
      .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
      .mip_lod_bias(0.0)
      .min_lod(0.0)
      .max_lod(desc.max_lod);

    let raw =
      unsafe { self.device.create_sampler(&info, None) }.context("failed to create sampler")?;
    Ok(Sampler {
      gpu: self.arc(),
      raw,
    })
  }

  fn arc(&self) -> Arc<Gpu> {
    self
      .self_ref
      .upgrade()
      .expect("Gpu wrapper outlived its owning Arc")
  }

  fn allocate(
    &self,
    requirements: vk::MemoryRequirements,
    kind: MemoryKind,
    linear: bool,
    name: &str,
  ) -> Result<Allocation> {
    let mut guard = self.allocator.lock().expect("gpu allocator mutex poisoned");
    let allocator = guard.as_mut().expect("gpu allocator already shut down");
    allocator
      .allocate(&AllocationCreateDesc {
        name,
        requirements,
        location: kind.location(),
        linear,
        allocation_scheme: AllocationScheme::GpuAllocatorManaged,
      })
      .map_err(Into::into)
  }

  /// Record and synchronously execute a single one-time command buffer.
  fn with_upload_commands<F>(&self, record: F) -> Result<()>
  where
    F: FnOnce(vk::CommandBuffer) -> Result<()>,
  {
    let alloc_info = vk::CommandBufferAllocateInfo::default()
      .command_pool(self.upload_pool)
      .level(vk::CommandBufferLevel::PRIMARY)
      .command_buffer_count(1);
    let cmd = unsafe { self.device.allocate_command_buffers(&alloc_info) }
      .context("failed to allocate upload command buffer")?[0];

    let begin =
      vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    unsafe { self.device.begin_command_buffer(cmd, &begin) }
      .context("failed to begin upload command buffer")?;

    let result = record(cmd);

    unsafe { self.device.end_command_buffer(cmd) }
      .context("failed to end upload command buffer")?;

    if result.is_ok() {
      let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
      unsafe {
        self
          .device
          .queue_submit(self.queue, &[submit], vk::Fence::null())?;
        self.device.queue_wait_idle(self.queue)?;
      }
    }

    unsafe {
      self.device.free_command_buffers(self.upload_pool, &[cmd]);
    }
    result
  }

  pub fn copy_buffer(&self, src: &Buffer, dst: &Buffer, size: u64) -> Result<()> {
    self.with_upload_commands(|cmd| {
      let region = vk::BufferCopy::default().size(size);
      unsafe {
        self
          .device
          .cmd_copy_buffer(cmd, src.raw, dst.raw, &[region]);
      }
      Ok(())
    })
  }

  pub fn copy_buffer_to_image(
    &self,
    buffer: &Buffer,
    image: &Image,
    width: u32,
    height: u32,
    layer_count: u32,
    mip_level: u32,
  ) -> Result<()> {
    self.copy_buffer_to_image_ext(buffer, image, width, height, layer_count, mip_level, 4, 0)
  }

  /// Copy tightly packed texels of `bytes_per_pixel` into one mip level.
  ///
  /// `base_offset` skips earlier mip levels when several levels share a single
  /// staging buffer.
  #[allow(clippy::too_many_arguments)]
  pub fn copy_buffer_to_image_ext(
    &self,
    buffer: &Buffer,
    image: &Image,
    width: u32,
    height: u32,
    layer_count: u32,
    mip_level: u32,
    bytes_per_pixel: u32,
    base_offset: u64,
  ) -> Result<()> {
    self.with_upload_commands(|cmd| {
      Self::record_copy_buffer_to_image_ext(
        self,
        cmd,
        buffer,
        image,
        width,
        height,
        layer_count,
        mip_level,
        bytes_per_pixel,
        base_offset,
      )
    })
  }

  /// Record a staging-buffer → mip-0 copy without submitting anything.
  #[allow(clippy::too_many_arguments)]
  fn record_copy_buffer_to_image_ext(
    gpu: &Gpu,
    cmd: vk::CommandBuffer,
    buffer: &Buffer,
    image: &Image,
    width: u32,
    height: u32,
    layer_count: u32,
    mip_level: u32,
    bytes_per_pixel: u32,
    base_offset: u64,
  ) -> Result<()> {
    let layer_size = (width * height * bytes_per_pixel) as u64;
    let regions: Vec<vk::BufferImageCopy> = (0..layer_count)
      .map(|layer| {
        vk::BufferImageCopy::default()
          .buffer_offset(base_offset + layer_size * layer as u64)
          .buffer_row_length(0)
          .buffer_image_height(0)
          .image_subresource(
            vk::ImageSubresourceLayers::default()
              .aspect_mask(vk::ImageAspectFlags::COLOR)
              .mip_level(mip_level)
              .base_array_layer(layer)
              .layer_count(1),
          )
          .image_offset(vk::Offset3D { x: 0, y: 0, z: 0 })
          .image_extent(vk::Extent3D {
            width,
            height,
            depth: 1,
          })
      })
      .collect();

    unsafe {
      gpu.device.cmd_copy_buffer_to_image(
        cmd,
        buffer.raw,
        image.raw,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        &regions,
      );
    }
    Ok(())
  }

  pub fn transition_image_layout(
    &self,
    image: &Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    layer_count: u32,
    mip_levels: u32,
  ) -> Result<()> {
    let (src_access, dst_access, src_stage, dst_stage) =
      Self::transition_masks(old_layout, new_layout)?;
    self.with_upload_commands(|cmd| {
      Self::record_barrier(
        self,
        cmd,
        image,
        layer_count,
        mip_levels,
        old_layout,
        new_layout,
        src_access,
        dst_access,
        src_stage,
        dst_stage,
      );
      Ok(())
    })
  }

  /// Legal layout transitions for one-shot uploads and their barriers.
  fn transition_masks(
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
  ) -> Result<(
    vk::AccessFlags,
    vk::AccessFlags,
    vk::PipelineStageFlags,
    vk::PipelineStageFlags,
  )> {
    if old_layout == vk::ImageLayout::UNDEFINED
      && new_layout == vk::ImageLayout::TRANSFER_DST_OPTIMAL
    {
      Ok((
        vk::AccessFlags::empty(),
        vk::AccessFlags::TRANSFER_WRITE,
        vk::PipelineStageFlags::TOP_OF_PIPE,
        vk::PipelineStageFlags::TRANSFER,
      ))
    } else if old_layout == vk::ImageLayout::TRANSFER_DST_OPTIMAL
      && new_layout == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
    {
      Ok((
        vk::AccessFlags::TRANSFER_WRITE,
        vk::AccessFlags::SHADER_READ,
        vk::PipelineStageFlags::TRANSFER,
        vk::PipelineStageFlags::FRAGMENT_SHADER,
      ))
    } else if old_layout == vk::ImageLayout::UNDEFINED
      && new_layout == vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL
    {
      // One-time initialisation of shadow-map images (see `ShadowTarget`).
      Ok((
        vk::AccessFlags::empty(),
        vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
          | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
        vk::PipelineStageFlags::TOP_OF_PIPE,
        vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
      ))
    } else {
      bail!("unsupported layout transition {old_layout:?} -> {new_layout:?}");
    }
  }

  /// Record one image layout barrier without submitting anything.
  #[allow(clippy::too_many_arguments)]
  fn record_barrier(
    gpu: &Gpu,
    cmd: vk::CommandBuffer,
    image: &Image,
    layer_count: u32,
    mip_levels: u32,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_access: vk::AccessFlags,
    dst_access: vk::AccessFlags,
    src_stage: vk::PipelineStageFlags,
    dst_stage: vk::PipelineStageFlags,
  ) {
    // Depth-only images (shadow maps) transition with the DEPTH aspect.
    let depth_transition = matches!(
      old_layout,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL
        | vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL
        | vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
    ) || matches!(
      new_layout,
      vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL
        | vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL
        | vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
    );
    let aspect = if depth_transition {
      vk::ImageAspectFlags::DEPTH
    } else {
      vk::ImageAspectFlags::COLOR
    };
    let barrier = vk::ImageMemoryBarrier::default()
      .old_layout(old_layout)
      .new_layout(new_layout)
      .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
      .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
      .image(image.raw)
      .subresource_range(
        vk::ImageSubresourceRange::default()
          .aspect_mask(aspect)
          .base_mip_level(0)
          .level_count(mip_levels)
          .base_array_layer(0)
          .layer_count(layer_count),
      )
      .src_access_mask(src_access)
      .dst_access_mask(dst_access);

    unsafe {
      gpu.device.cmd_pipeline_barrier(
        cmd,
        src_stage,
        dst_stage,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[barrier],
      );
    }
  }

  pub fn generate_mipmaps(
    &self,
    image: &Image,
    width: u32,
    height: u32,
    mip_levels: u32,
    layer_count: u32,
  ) -> Result<()> {
    Self::check_blit_support(self, image, mip_levels)?;

    self.with_upload_commands(|cmd| {
      Self::record_generate_mipmaps(self, cmd, image, width, height, mip_levels, layer_count)
    })
  }

  /// `vkCmdBlitImage` with a linear filter needs an explicit format feature.
  fn check_blit_support(gpu: &Gpu, image: &Image, mip_levels: u32) -> Result<()> {
    if mip_levels <= 1 {
      return Ok(());
    }
    let props = unsafe {
      gpu
        .instance
        .get_physical_device_format_properties(gpu.physical_device, image.format)
    };
    if !props
      .optimal_tiling_features
      .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR)
    {
      bail!("image format does not support linear blitting");
    }
    Ok(())
  }

  /// Record the mip-chain blits (and the final shader-read transition) without
  /// submitting anything.  With `mip_levels == 1` this only performs the final
  /// `TRANSFER_DST -> SHADER_READ_ONLY` transition of level 0.
  fn record_generate_mipmaps(
    gpu: &Gpu,
    cmd: vk::CommandBuffer,
    image: &Image,
    width: u32,
    height: u32,
    mip_levels: u32,
    layer_count: u32,
  ) -> Result<()> {
    let mut barrier = vk::ImageMemoryBarrier::default()
      .image(image.raw)
      .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
      .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
      .subresource_range(
        vk::ImageSubresourceRange::default()
          .aspect_mask(vk::ImageAspectFlags::COLOR)
          .base_array_layer(0)
          .layer_count(layer_count)
          .level_count(1),
      );

    let mut mip_width = width as i32;
    let mut mip_height = height as i32;

    for i in 1..mip_levels {
      barrier = barrier
        .subresource_range(
          vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .base_mip_level(i - 1)
            .level_count(1)
            .base_array_layer(0)
            .layer_count(layer_count),
        )
        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(vk::AccessFlags::TRANSFER_READ);

      unsafe {
        gpu.device.cmd_pipeline_barrier(
          cmd,
          vk::PipelineStageFlags::TRANSFER,
          vk::PipelineStageFlags::TRANSFER,
          vk::DependencyFlags::empty(),
          &[],
          &[],
          &[barrier],
        );
      }

      let next_width = if mip_width > 1 { mip_width / 2 } else { 1 };
      let next_height = if mip_height > 1 { mip_height / 2 } else { 1 };

      let blit = vk::ImageBlit::default()
        .src_subresource(
          vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .mip_level(i - 1)
            .base_array_layer(0)
            .layer_count(layer_count),
        )
        .src_offsets([
          vk::Offset3D { x: 0, y: 0, z: 0 },
          vk::Offset3D {
            x: mip_width,
            y: mip_height,
            z: 1,
          },
        ])
        .dst_subresource(
          vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .mip_level(i)
            .base_array_layer(0)
            .layer_count(layer_count),
        )
        .dst_offsets([
          vk::Offset3D { x: 0, y: 0, z: 0 },
          vk::Offset3D {
            x: next_width,
            y: next_height,
            z: 1,
          },
        ]);

      unsafe {
        gpu.device.cmd_blit_image(
          cmd,
          image.raw,
          vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
          image.raw,
          vk::ImageLayout::TRANSFER_DST_OPTIMAL,
          &[blit],
          vk::Filter::LINEAR,
        );
      }

      barrier = barrier
        .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_access_mask(vk::AccessFlags::TRANSFER_READ)
        .dst_access_mask(vk::AccessFlags::SHADER_READ);

      unsafe {
        gpu.device.cmd_pipeline_barrier(
          cmd,
          vk::PipelineStageFlags::TRANSFER,
          vk::PipelineStageFlags::FRAGMENT_SHADER,
          vk::DependencyFlags::empty(),
          &[],
          &[],
          &[barrier],
        );
      }

      if mip_width > 1 {
        mip_width /= 2;
      }
      if mip_height > 1 {
        mip_height /= 2;
      }
    }

    barrier = barrier
      .subresource_range(
        vk::ImageSubresourceRange::default()
          .aspect_mask(vk::ImageAspectFlags::COLOR)
          .base_mip_level(mip_levels - 1)
          .level_count(1)
          .base_array_layer(0)
          .layer_count(layer_count),
      )
      .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
      .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
      .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
      .dst_access_mask(vk::AccessFlags::SHADER_READ);

    unsafe {
      gpu.device.cmd_pipeline_barrier(
        cmd,
        vk::PipelineStageFlags::TRANSFER,
        vk::PipelineStageFlags::FRAGMENT_SHADER,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[barrier],
      );
    }
    Ok(())
  }

  /// Everything a texture upload needs, recorded into ONE command buffer:
  /// `UNDEFINED -> TRANSFER_DST`, the mip-0 copy, the mip-chain blits and the
  /// final `SHADER_READ_ONLY` transition.  One submit, one queue wait.
  pub fn upload_texture(&self, upload: &TextureUploadDesc<'_>) -> Result<()> {
    Self::check_blit_support(self, upload.image, upload.mip_levels)?;
    self.with_upload_commands(|cmd| {
      let (src_access, dst_access, src_stage, dst_stage) = Self::transition_masks(
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
      )?;
      Self::record_barrier(
        self,
        cmd,
        upload.image,
        upload.layer_count,
        upload.mip_levels,
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        src_access,
        dst_access,
        src_stage,
        dst_stage,
      );
      Self::record_copy_buffer_to_image_ext(
        self,
        cmd,
        upload.buffer,
        upload.image,
        upload.width,
        upload.height,
        upload.layer_count,
        0,
        upload.bytes_per_pixel,
        0,
      )?;
      Self::record_generate_mipmaps(
        self,
        cmd,
        upload.image,
        upload.width,
        upload.height,
        upload.mip_levels,
        upload.layer_count,
      )
    })
  }

  /// Wait for every queue to become idle.
  pub fn queue_wait_idle(&self) -> Result<()> {
    unsafe { self.device.queue_wait_idle(self.queue) }.context("vkQueueWaitIdle failed")?;
    Ok(())
  }

  /// Block for `timeout` nanoseconds, used only by the allocator tests.
  pub fn timeout(&self) -> u64 {
    TIMEOUT
  }
}

impl Drop for Gpu {
  fn drop(&mut self) {
    unsafe {
      let _ = self.device.device_wait_idle();
      self.device.destroy_command_pool(self.upload_pool, None);

      // Drop the allocator while the device is still alive.
      if let Ok(slot) = self.allocator.get_mut() {
        drop(slot.take());
      }

      self.device.destroy_device(None);
      self.instance.destroy_instance(None);
    }
  }
}

/// A GPU buffer. Dropping it releases both the Vulkan buffer and its memory.
pub struct Buffer {
  gpu: Arc<Gpu>,
  raw: vk::Buffer,
  allocation: Option<Allocation>,
  size: u64,
}

impl Buffer {
  pub fn raw(&self) -> vk::Buffer {
    self.raw
  }

  pub fn size(&self) -> u64 {
    self.size
  }

  pub fn is_host_visible(&self) -> bool {
    self
      .allocation
      .as_ref()
      .and_then(Allocation::mapped_ptr)
      .is_some()
  }

  /// Write bytes into a host-visible buffer.
  pub fn write(&mut self, data: &[u8]) -> Result<()> {
    let allocation = self
      .allocation
      .as_mut()
      .context("buffer has no allocation")?;
    let mapped = allocation
      .mapped_slice_mut()
      .context("buffer is not host-visible")?;
    if data.len() > mapped.len() {
      bail!(
        "write of {} bytes exceeds mapped buffer size {}",
        data.len(),
        mapped.len()
      );
    }
    mapped[..data.len()].copy_from_slice(data);
    Ok(())
  }

  /// Immutable access to the mapped range, when available.
  pub fn mapped(&self) -> Option<&[u8]> {
    self.allocation.as_ref().and_then(Allocation::mapped_slice)
  }
}

impl Drop for Buffer {
  fn drop(&mut self) {
    unsafe { self.gpu.device.destroy_buffer(self.raw, None) };
    if let Some(allocation) = self.allocation.take()
      && let Ok(mut guard) = self.gpu.allocator.lock()
    {
      let _ = guard.as_mut().map(|a| a.free(allocation));
    }
  }
}

/// Descriptor for [`Gpu::create_image`].
#[derive(Clone, Copy, Debug)]
pub struct ImageDesc {
  pub width: u32,
  pub height: u32,
  pub format: vk::Format,
  pub tiling: vk::ImageTiling,
  pub usage: vk::ImageUsageFlags,
  pub memory: MemoryKind,
  pub layers: u32,
  pub flags: vk::ImageCreateFlags,
  pub mip_levels: u32,
}

impl ImageDesc {
  pub fn new(width: u32, height: u32, format: vk::Format, usage: vk::ImageUsageFlags) -> Self {
    Self {
      width,
      height,
      format,
      tiling: vk::ImageTiling::OPTIMAL,
      usage,
      memory: MemoryKind::GpuOnly,
      layers: 1,
      flags: vk::ImageCreateFlags::empty(),
      mip_levels: 1,
    }
  }

  pub fn layers(mut self, layers: u32) -> Self {
    self.layers = layers;
    self
  }

  pub fn cube(mut self) -> Self {
    self.flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
    self.layers = 6;
    self
  }

  pub fn mip_levels(mut self, levels: u32) -> Self {
    self.mip_levels = levels;
    self
  }
}

/// Description for [`Gpu::upload_texture`]: a single staging buffer holding
/// tightly packed mip-0 texels for every layer.
pub struct TextureUploadDesc<'a> {
  pub buffer: &'a Buffer,
  pub image: &'a Image,
  pub width: u32,
  pub height: u32,
  pub layer_count: u32,
  /// Bytes per texel in the staging buffer (e.g. 4 for RGBA8, 8 for RGBA16F).
  pub bytes_per_pixel: u32,
  /// Mip levels to allocate; level 0 is copied, higher levels are blitted.
  pub mip_levels: u32,
}

/// A GPU image with its backing allocation.
pub struct Image {
  gpu: Arc<Gpu>,
  raw: vk::Image,
  allocation: Option<Allocation>,
  pub format: vk::Format,
  pub width: u32,
  pub height: u32,
  pub mip_levels: u32,
  pub layers: u32,
}

impl Image {
  pub fn raw(&self) -> vk::Image {
    self.raw
  }

  pub fn layer_count(&self) -> u32 {
    self.layers
  }

  pub fn mip_levels(&self) -> u32 {
    self.mip_levels
  }
}

impl Drop for Image {
  fn drop(&mut self) {
    unsafe { self.gpu.device.destroy_image(self.raw, None) };
    if let Some(allocation) = self.allocation.take()
      && let Ok(mut guard) = self.gpu.allocator.lock()
    {
      let _ = guard.as_mut().map(|a| a.free(allocation));
    }
  }
}

/// Description for [`Gpu::create_image_view`].
#[derive(Clone, Copy, Debug)]
pub struct ImageViewDesc {
  pub image: vk::Image,
  pub view_type: vk::ImageViewType,
  pub format: vk::Format,
  pub aspect: vk::ImageAspectFlags,
  pub base_mip_level: u32,
  pub level_count: u32,
  pub base_array_layer: u32,
  pub layer_count: u32,
}

impl ImageViewDesc {
  pub fn new(image: &Image) -> Self {
    Self {
      image: image.raw,
      view_type: vk::ImageViewType::TYPE_2D,
      format: image.format,
      aspect: vk::ImageAspectFlags::COLOR,
      base_mip_level: 0,
      level_count: image.mip_levels,
      base_array_layer: 0,
      layer_count: image.layers,
    }
  }

  pub fn cube(mut self) -> Self {
    self.view_type = vk::ImageViewType::CUBE;
    self
  }

  pub fn depth(image: &Image) -> Self {
    Self {
      image: image.raw,
      view_type: vk::ImageViewType::TYPE_2D,
      format: image.format,
      aspect: vk::ImageAspectFlags::DEPTH,
      base_mip_level: 0,
      level_count: 1,
      base_array_layer: 0,
      layer_count: 1,
    }
  }
}

/// A Vulkan image view.
pub struct ImageView {
  gpu: Arc<Gpu>,
  raw: vk::ImageView,
  image: vk::Image,
}

impl ImageView {
  pub fn raw(&self) -> vk::ImageView {
    self.raw
  }

  /// The image this view was created from, for layout barriers.
  pub fn image(&self) -> vk::Image {
    self.image
  }
}

impl Drop for ImageView {
  fn drop(&mut self) {
    unsafe { self.gpu.device.destroy_image_view(self.raw, None) };
  }
}

/// Sampler description.
#[derive(Clone, Copy, Debug)]
pub struct SamplerDesc {
  pub mag_filter: vk::Filter,
  pub min_filter: vk::Filter,
  pub address_mode: vk::SamplerAddressMode,
  pub anisotropy_enable: bool,
  pub max_anisotropy: f32,
  pub max_lod: f32,
}

impl Default for SamplerDesc {
  fn default() -> Self {
    Self {
      mag_filter: vk::Filter::LINEAR,
      min_filter: vk::Filter::LINEAR,
      address_mode: vk::SamplerAddressMode::REPEAT,
      anisotropy_enable: false,
      max_anisotropy: 1.0,
      max_lod: 0.0,
    }
  }
}

/// A texture sampler.
pub struct Sampler {
  gpu: Arc<Gpu>,
  raw: vk::Sampler,
}

impl Sampler {
  pub fn raw(&self) -> vk::Sampler {
    self.raw
  }
}

impl Drop for Sampler {
  fn drop(&mut self) {
    unsafe { self.gpu.device.destroy_sampler(self.raw, None) };
  }
}
