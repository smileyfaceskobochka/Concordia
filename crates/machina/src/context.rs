use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use ash::{
  Entry, Instance,
  ext::{debug_utils, hdr_metadata, swapchain_colorspace},
  khr::{surface, swapchain},
  vk,
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use crate::{
  AcquireStatus, CommandBuffer, CommandPool, Fence, Gpu, Image, ImageDesc, ImageView,
  ImageViewDesc, Semaphore, SyncObjects, TIMEOUT,
};

pub const MAX_FRAMES_IN_FLIGHT: usize = 2;
const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// HDR10 uses the SMPTE ST 2084 (PQ) transfer function with Rec. 2020
/// primaries.  The swapchain is a 10-bit UNORM format, so the shaders encode
/// PQ themselves.
pub const HDR10_COLOR_SPACE: vk::ColorSpaceKHR = vk::ColorSpaceKHR::HDR10_ST2084_EXT;
/// Peak luminance advertised to the display / compositor, in cd/m².
pub const HDR_PEAK_NITS: f32 = 1000.0;

/// Result of presenting a swapchain image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentStatus {
  Ok,
  Suboptimal,
  OutOfDate,
}

/// Owns the Vulkan instance, surface, device, swapchain and render pass.
pub struct Context {
  _entry: Entry,
  instance: Instance,
  debug_utils: Option<debug_utils::Instance>,
  debug_messenger: vk::DebugUtilsMessengerEXT,
  surface_fn: surface::Instance,
  surface: vk::SurfaceKHR,
  gpu: Option<Arc<Gpu>>,
  swapchain_fn: swapchain::Device,
  swapchain: vk::SwapchainKHR,
  swapchain_format: vk::Format,
  swapchain_color_space: vk::ColorSpaceKHR,
  hdr: bool,
  hdr_metadata: Option<hdr_metadata::Device>,
  swapchain_extent: vk::Extent2D,
  swapchain_views: Vec<ImageView>,
  render_pass: vk::RenderPass,
  depth: Option<Image>,
  depth_view: Option<ImageView>,
  framebuffers: Vec<vk::Framebuffer>,
  command_pool: Option<CommandPool>,
  command_buffers: Vec<CommandBuffer>,
  sync: Option<SyncObjects>,
  gpu_name: String,
}

impl Context {
  pub fn new(
    display: RawDisplayHandle,
    window: RawWindowHandle,
    width: u32,
    height: u32,
  ) -> Result<Self> {
    let entry = unsafe { Entry::load() }.context("failed to load Vulkan")?;

    let available_layers = unsafe { entry.enumerate_instance_layer_properties() }
      .context("failed to enumerate instance layers")?;
    let validation = available_layers
      .iter()
      .any(|layer| layer.layer_name_as_c_str() == Ok(VALIDATION_LAYER));

    let extension_props = unsafe { entry.enumerate_instance_extension_properties(None) }
      .context("failed to enumerate instance extensions")?;
    let has_debug_utils = extension_props
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(debug_utils::NAME));

    let mut extension_names: Vec<*const c_char> =
      ash_window::enumerate_required_extensions(display)
        .context("failed to enumerate required surface extensions")?
        .to_vec();
    if has_debug_utils {
      extension_names.push(debug_utils::NAME.as_ptr());
    }
    // Without this instance extension the surface never advertises the HDR10
    // colour spaces, regardless of what the compositor supports.
    let has_swapchain_colorspace = extension_props
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(swapchain_colorspace::NAME));
    if has_swapchain_colorspace {
      extension_names.push(swapchain_colorspace::NAME.as_ptr());
    }

    let layer_names: Vec<*const c_char> = if validation {
      vec![VALIDATION_LAYER.as_ptr()]
    } else {
      Vec::new()
    };

    let app_info = vk::ApplicationInfo::default()
      .application_name(c"Concordia")
      .application_version(vk::make_api_version(0, 0, 1, 0))
      .engine_name(c"Concordia")
      .engine_version(vk::make_api_version(0, 0, 1, 0))
      .api_version(vk::make_api_version(0, 1, 1, 0));

    let instance_info = vk::InstanceCreateInfo::default()
      .application_info(&app_info)
      .enabled_extension_names(&extension_names)
      .enabled_layer_names(&layer_names);

    let instance = unsafe { entry.create_instance(&instance_info, None) }
      .context("failed to create Vulkan instance")?;

    let (debug_utils_loader, debug_messenger) = if has_debug_utils {
      let loader = debug_utils::Instance::new(&entry, &instance);
      let info = vk::DebugUtilsMessengerCreateInfoEXT::default()
        .message_severity(
          vk::DebugUtilsMessageSeverityFlagsEXT::ERROR
            | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
            | vk::DebugUtilsMessageSeverityFlagsEXT::INFO,
        )
        .message_type(
          vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
            | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
            | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
        )
        .pfn_user_callback(Some(debug_callback));
      let messenger = unsafe { loader.create_debug_utils_messenger(&info, None) }
        .context("failed to create debug messenger")?;
      (Some(loader), messenger)
    } else {
      (None, vk::DebugUtilsMessengerEXT::null())
    };

    let surface_fn = surface::Instance::new(&entry, &instance);
    let surface = unsafe { ash_window::create_surface(&entry, &instance, display, window, None) }
      .context("failed to create Vulkan surface")?;

    let (physical_device, queue_family, gpu_name) =
      select_physical_device(&instance, &surface_fn, surface)?;

    let queue_priority = [1.0f32];
    let queue_infos = [vk::DeviceQueueCreateInfo::default()
      .queue_family_index(queue_family)
      .queue_priorities(&queue_priority)];
    let device_extension_props =
      unsafe { instance.enumerate_device_extension_properties(physical_device) }
        .unwrap_or_default();
    let has_hdr_metadata = device_extension_props
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(hdr_metadata::NAME));
    let mut device_extensions = vec![swapchain::NAME.as_ptr()];
    if has_hdr_metadata {
      device_extensions.push(hdr_metadata::NAME.as_ptr());
    }
    let mut draw_param_features =
      vk::PhysicalDeviceShaderDrawParametersFeatures::default().shader_draw_parameters(true);
    let device_info = vk::DeviceCreateInfo::default()
      .queue_create_infos(&queue_infos)
      .enabled_extension_names(&device_extensions)
      .push_next(&mut draw_param_features);

    let device = unsafe { instance.create_device(physical_device, &device_info, None) }
      .context("failed to create Vulkan device")?;
    let queue = unsafe { device.get_device_queue(queue_family, 0) };
    let hdr_metadata = has_hdr_metadata.then(|| hdr_metadata::Device::new(&instance, &device));

    let gpu = match Gpu::new(
      instance.clone(),
      device.clone(),
      physical_device,
      queue,
      queue_family,
    ) {
      Ok(gpu) => gpu,
      Err(err) => {
        unsafe {
          device.destroy_device(None);
          instance.destroy_instance(None);
        }
        return Err(err);
      }
    };

    let swapchain_fn = swapchain::Device::new(&instance, &device);

    let mut context = Self {
      _entry: entry,
      instance,
      debug_utils: debug_utils_loader,
      debug_messenger,
      surface_fn,
      surface,
      gpu: Some(gpu),
      swapchain_fn,
      swapchain: vk::SwapchainKHR::null(),
      swapchain_format: vk::Format::UNDEFINED,
      swapchain_color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
      hdr: false,
      hdr_metadata,
      swapchain_extent: vk::Extent2D {
        width: width.max(1),
        height: height.max(1),
      },
      swapchain_views: Vec::new(),
      render_pass: vk::RenderPass::null(),
      depth: None,
      depth_view: None,
      framebuffers: Vec::new(),
      command_pool: None,
      command_buffers: Vec::new(),
      sync: None,
      gpu_name,
    };

    context.create_swapchain(width.max(1), height.max(1), vk::SwapchainKHR::null())?;
    context.create_render_pass()?;
    context.create_depth_and_framebuffers()?;
    context.create_commands_and_sync()?;
    Ok(context)
  }

  // ------------------------------------------------------------------
  // Setup
  // ------------------------------------------------------------------

  fn create_swapchain(
    &mut self,
    width: u32,
    height: u32,
    old_swapchain: vk::SwapchainKHR,
  ) -> Result<()> {
    let gpu = self.gpu_arc();
    let caps = unsafe {
      self
        .surface_fn
        .get_physical_device_surface_capabilities(gpu.physical_device(), self.surface)
    }
    .context("failed to query surface capabilities")?;

    let extent = if caps.current_extent.width != u32::MAX {
      caps.current_extent
    } else {
      vk::Extent2D {
        width: width.clamp(caps.min_image_extent.width, caps.max_image_extent.width),
        height: height.clamp(caps.min_image_extent.height, caps.max_image_extent.height),
      }
    };

    let formats = unsafe {
      self
        .surface_fn
        .get_physical_device_surface_formats(gpu.physical_device(), self.surface)
    }
    .context("failed to query surface formats")?;

    // SDR is the default.  Most panels (including this laptop's eDP-1) have no
    // HDR metadata, and a PQ signal down-converted by the compositor looks
    // washed out.  Set `CONCORDIA_HDR=1` to opt into HDR10 when the display
    // actually supports it.
    let hdr_requested = std::env::var("CONCORDIA_HDR")
      .map(|value| value != "0" && !value.eq_ignore_ascii_case("false"))
      .unwrap_or(false);
    let hdr_format = hdr_requested
      .then(|| {
        formats.iter().copied().find(|f| {
          f.format == vk::Format::A2B10G10R10_UNORM_PACK32 && f.color_space == HDR10_COLOR_SPACE
        })
      })
      .flatten()
      .or_else(|| {
        hdr_requested
          .then(|| {
            formats.iter().copied().find(|f| {
              f.format == vk::Format::A2R10G10B10_UNORM_PACK32 && f.color_space == HDR10_COLOR_SPACE
            })
          })
          .flatten()
      });

    let format = hdr_format
      .or_else(|| {
        formats.iter().copied().find(|f| {
          f.format == vk::Format::B8G8R8A8_SRGB
            && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
        })
      })
      .or_else(|| {
        formats.iter().copied().find(|f| {
          f.format == vk::Format::R8G8B8A8_SRGB
            && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
        })
      })
      .or_else(|| formats.first().copied())
      .ok_or_else(|| anyhow!("surface exposes no formats"))?;
    let hdr = format.color_space == HDR10_COLOR_SPACE;

    let mut image_count = caps.min_image_count + 1;
    if caps.max_image_count > 0 {
      image_count = image_count.min(caps.max_image_count);
    }

    let info = vk::SwapchainCreateInfoKHR::default()
      .surface(self.surface)
      .min_image_count(image_count)
      .image_format(format.format)
      .image_color_space(format.color_space)
      .image_extent(extent)
      .image_array_layers(1)
      .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
      .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
      .pre_transform(caps.current_transform)
      .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
      .present_mode(vk::PresentModeKHR::FIFO)
      .clipped(true)
      .old_swapchain(old_swapchain);

    let new_swapchain = unsafe { self.swapchain_fn.create_swapchain(&info, None) }
      .context("failed to create swapchain")?;

    if old_swapchain != vk::SwapchainKHR::null() {
      unsafe { self.swapchain_fn.destroy_swapchain(old_swapchain, None) };
    }

    self.swapchain = new_swapchain;
    self.swapchain_format = format.format;
    self.swapchain_color_space = format.color_space;
    self.swapchain_extent = extent;
    self.hdr = hdr;
    if hdr {
      self.apply_hdr_metadata(new_swapchain);
    }
    eprintln!(
      "swapchain: {}x{}, format {:?}, colour space {:?}{}",
      extent.width,
      extent.height,
      format.format,
      format.color_space,
      if hdr { " (HDR10 PQ)" } else { "" }
    );

    let images = unsafe { self.swapchain_fn.get_swapchain_images(new_swapchain) }
      .context("failed to get swapchain images")?;

    self.swapchain_views.clear();
    for image in images {
      let view = gpu.create_image_view(&ImageViewDesc {
        image,
        view_type: vk::ImageViewType::TYPE_2D,
        format: self.swapchain_format,
        aspect: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
      })?;
      self.swapchain_views.push(view);
    }

    Ok(())
  }

  fn apply_hdr_metadata(&self, swapchain: vk::SwapchainKHR) {
    let Some(loader) = self.hdr_metadata.as_ref() else {
      return;
    };

    // Rec. 2020 primaries with a D65 white point.  The shader maps ACES white
    // to `HDR_PEAK_NITS`, so advertise the same peak here (and a conservative
    // frame-average value so the compositor does not have to tone map hard).
    let metadata = vk::HdrMetadataEXT::default()
      .display_primary_red(vk::XYColorEXT { x: 0.708, y: 0.292 })
      .display_primary_green(vk::XYColorEXT { x: 0.170, y: 0.797 })
      .display_primary_blue(vk::XYColorEXT { x: 0.131, y: 0.046 })
      .white_point(vk::XYColorEXT {
        x: 0.3127,
        y: 0.3290,
      })
      .max_luminance(HDR_PEAK_NITS)
      .min_luminance(0.005)
      .max_content_light_level(HDR_PEAK_NITS)
      .max_frame_average_light_level(400.0);

    unsafe { loader.set_hdr_metadata(&[swapchain], std::slice::from_ref(&metadata)) };
  }

  fn create_render_pass(&mut self) -> Result<()> {
    let color = vk::AttachmentDescription::default()
      .format(self.swapchain_format)
      .samples(vk::SampleCountFlags::TYPE_1)
      .load_op(vk::AttachmentLoadOp::CLEAR)
      .store_op(vk::AttachmentStoreOp::STORE)
      .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
      .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
      .initial_layout(vk::ImageLayout::UNDEFINED)
      .final_layout(vk::ImageLayout::PRESENT_SRC_KHR);

    let depth = vk::AttachmentDescription::default()
      .format(vk::Format::D32_SFLOAT)
      .samples(vk::SampleCountFlags::TYPE_1)
      .load_op(vk::AttachmentLoadOp::CLEAR)
      .store_op(vk::AttachmentStoreOp::STORE)
      .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
      .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
      .initial_layout(vk::ImageLayout::UNDEFINED)
      .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);

    let color_ref = vk::AttachmentReference::default()
      .attachment(0)
      .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    let depth_ref = vk::AttachmentReference::default()
      .attachment(1)
      .layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);

    let subpass = vk::SubpassDescription::default()
      .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
      .color_attachments(std::slice::from_ref(&color_ref))
      .depth_stencil_attachment(&depth_ref);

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

    let attachments = [color, depth];
    let info = vk::RenderPassCreateInfo::default()
      .attachments(&attachments)
      .subpasses(std::slice::from_ref(&subpass))
      .dependencies(std::slice::from_ref(&dependency));

    let gpu = self.gpu_arc();
    self.render_pass = unsafe { gpu.device().create_render_pass(&info, None) }
      .context("failed to create render pass")?;
    Ok(())
  }

  fn create_depth_and_framebuffers(&mut self) -> Result<()> {
    let gpu = self.gpu_arc();

    let depth = gpu.create_image(&ImageDesc::new(
      self.swapchain_extent.width,
      self.swapchain_extent.height,
      vk::Format::D32_SFLOAT,
      vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
    ))?;
    let depth_view = gpu.create_image_view(&ImageViewDesc::depth(&depth))?;
    self.depth = Some(depth);
    self.depth_view = Some(depth_view);

    self.framebuffers.clear();
    for view in &self.swapchain_views {
      let attachments = [view.raw(), self.depth_view.as_ref().unwrap().raw()];
      let info = vk::FramebufferCreateInfo::default()
        .render_pass(self.render_pass)
        .attachments(&attachments)
        .width(self.swapchain_extent.width)
        .height(self.swapchain_extent.height)
        .layers(1);
      let framebuffer = unsafe { gpu.device().create_framebuffer(&info, None) }
        .context("failed to create framebuffer")?;
      self.framebuffers.push(framebuffer);
    }

    Ok(())
  }

  fn create_commands_and_sync(&mut self) -> Result<()> {
    let gpu = self.gpu_arc();
    let pool = CommandPool::new(
      gpu.clone(),
      vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER,
    )?;
    self.command_buffers = pool.allocate(MAX_FRAMES_IN_FLIGHT as u32)?;
    self.command_pool = Some(pool);
    self.sync = Some(SyncObjects::new(&gpu, MAX_FRAMES_IN_FLIGHT)?);
    Ok(())
  }

  pub fn recreate_swapchain(&mut self, width: u32, height: u32) -> Result<()> {
    self.wait_idle()?;
    let old = self.swapchain;
    self.framebuffers.clear();
    self.depth_view = None;
    self.depth = None;
    self.swapchain_views.clear();
    self.swapchain = vk::SwapchainKHR::null();
    self.create_swapchain(width.max(1), height.max(1), old)?;
    self.create_depth_and_framebuffers()?;
    Ok(())
  }

  // ------------------------------------------------------------------
  // Accessors
  // ------------------------------------------------------------------

  pub fn gpu_arc(&self) -> Arc<Gpu> {
    self.gpu.as_ref().expect("context gpu missing").clone()
  }

  pub fn gpu(&self) -> &Gpu {
    self.gpu.as_ref().expect("context gpu missing")
  }

  pub fn instance(&self) -> &Instance {
    &self.instance
  }

  pub fn physical_device(&self) -> vk::PhysicalDevice {
    self.gpu().physical_device()
  }

  /// A fresh `ash::Device` handle for integrations that take ownership of one.
  pub fn device_clone(&self) -> ash::Device {
    self.gpu().device().clone()
  }

  pub fn graphics_queue(&self) -> vk::Queue {
    self.gpu().queue()
  }

  pub fn graphics_queue_family(&self) -> u32 {
    self.gpu().queue_family()
  }

  pub fn command_pool_raw(&self) -> vk::CommandPool {
    self
      .command_pool
      .as_ref()
      .map(|pool| pool.raw())
      .unwrap_or(vk::CommandPool::null())
  }

  pub fn swapchain(&self) -> vk::SwapchainKHR {
    self.swapchain
  }

  pub fn render_pass(&self) -> vk::RenderPass {
    self.render_pass
  }

  pub fn swapchain_format(&self) -> vk::Format {
    self.swapchain_format
  }

  /// True when the swapchain is configured for HDR10 (PQ / ST 2084).
  pub fn hdr(&self) -> bool {
    self.hdr
  }

  pub fn swapchain_color_space(&self) -> vk::ColorSpaceKHR {
    self.swapchain_color_space
  }

  pub fn swapchain_extent(&self) -> vk::Extent2D {
    self.swapchain_extent
  }

  pub fn image_count(&self) -> usize {
    self.swapchain_views.len()
  }

  pub fn frame_count(&self) -> usize {
    self.command_buffers.len()
  }

  pub fn gpu_name(&self) -> &str {
    &self.gpu_name
  }

  pub fn framebuffer(&self, index: u32) -> Option<vk::Framebuffer> {
    self.framebuffers.get(index as usize).copied()
  }

  pub fn command_buffer(&self, frame: usize) -> Option<&CommandBuffer> {
    self.command_buffers.get(frame)
  }

  pub fn image_available(&self, frame: usize) -> Option<&Semaphore> {
    self
      .sync
      .as_ref()
      .and_then(|sync| sync.image_available(frame))
  }

  pub fn render_finished(&self, frame: usize) -> Option<&Semaphore> {
    self
      .sync
      .as_ref()
      .and_then(|sync| sync.render_finished(frame))
  }

  pub fn in_flight_fence(&self, frame: usize) -> Option<&Fence> {
    self.sync.as_ref().and_then(|sync| sync.in_flight(frame))
  }

  // ------------------------------------------------------------------
  // Frame loop
  // ------------------------------------------------------------------

  pub fn wait_idle(&self) -> Result<()> {
    self.gpu().wait_idle()
  }

  /// Present one solid-colour frame.
  ///
  /// Called between window creation and the (potentially seconds-long)
  /// blocking asset load: on Wayland a surface stays invisible until its first
  /// buffer is presented, so without this the window does not appear until
  /// every HDRI, glTF model and pipeline has finished loading.
  ///
  /// This borrows frame 0's command buffer and sync objects; the engine's
  /// first `draw_frame` waits on the same (now-signalled) fence and re-records
  /// the command buffer, so nothing needs to be tracked afterwards.
  pub fn present_clear(&self, color: [f32; 4]) -> Result<()> {
    let Some(command_buffer) = self.command_buffer(0) else {
      return Ok(());
    };
    let Some(framebuffer) = self.framebuffer(0) else {
      return Ok(());
    };
    let Some(image_available) = self.image_available(0) else {
      return Ok(());
    };
    let Some(render_finished) = self.render_finished(0) else {
      return Ok(());
    };
    let Some(fence) = self.in_flight_fence(0) else {
      return Ok(());
    };

    let image_index = match self.acquire_next_image(image_available)? {
      AcquireStatus::Image(index) => index,
      // The swapchain sorts itself out on the first real frame; presenting is
      // best effort here.
      AcquireStatus::Suboptimal(_) | AcquireStatus::OutOfDate => return Ok(()),
    };

    fence.wait()?;
    fence.reset()?;

    command_buffer.reset()?;
    command_buffer.begin(true)?;
    command_buffer.begin_render_pass(
      self.render_pass(),
      framebuffer,
      self.swapchain_extent(),
      color,
      1.0,
    );
    command_buffer.end_render_pass();
    command_buffer.end()?;

    self.submit(image_available, command_buffer, render_finished, fence)?;
    self.present(render_finished, image_index)?;
    Ok(())
  }

  pub fn acquire_next_image(&self, semaphore: &Semaphore) -> Result<AcquireStatus> {
    match unsafe {
      self.swapchain_fn.acquire_next_image(
        self.swapchain,
        TIMEOUT,
        semaphore.raw(),
        vk::Fence::null(),
      )
    } {
      Ok((index, false)) => Ok(AcquireStatus::Image(index)),
      Ok((index, true)) => Ok(AcquireStatus::Suboptimal(index)),
      Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Ok(AcquireStatus::OutOfDate),
      Err(err) => Err(anyhow!("vkAcquireNextImageKHR failed: {err:?}")),
    }
  }

  pub fn submit(
    &self,
    wait: &Semaphore,
    command_buffer: &CommandBuffer,
    signal: &Semaphore,
    fence: &Fence,
  ) -> Result<()> {
    let wait_semaphores = [wait.raw()];
    let wait_stages = [vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT];
    let command_buffers = [command_buffer.raw()];
    let signal_semaphores = [signal.raw()];
    let submit = vk::SubmitInfo::default()
      .wait_semaphores(&wait_semaphores)
      .wait_dst_stage_mask(&wait_stages)
      .command_buffers(&command_buffers)
      .signal_semaphores(&signal_semaphores);

    unsafe {
      self
        .gpu()
        .device()
        .queue_submit(self.graphics_queue(), &[submit], fence.raw())
    }
    .context("vkQueueSubmit failed")
  }

  pub fn present(&self, wait: &Semaphore, image_index: u32) -> Result<PresentStatus> {
    let wait_semaphores = [wait.raw()];
    let swapchains = [self.swapchain];
    let indices = [image_index];
    let present = vk::PresentInfoKHR::default()
      .wait_semaphores(&wait_semaphores)
      .swapchains(&swapchains)
      .image_indices(&indices);

    match unsafe {
      self
        .swapchain_fn
        .queue_present(self.graphics_queue(), &present)
    } {
      Ok(false) => Ok(PresentStatus::Ok),
      Ok(true) => Ok(PresentStatus::Suboptimal),
      Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Ok(PresentStatus::OutOfDate),
      Err(err) => Err(anyhow!("vkQueuePresentKHR failed: {err:?}")),
    }
  }

  /// Build a pipeline against this context's render pass.
  pub fn create_pipeline(&self, config: &crate::PipelineConfig<'_>) -> Result<crate::Pipeline> {
    crate::Pipeline::new(self.gpu_arc(), self.render_pass, config)
  }
}

impl Drop for Context {
  fn drop(&mut self) {
    if let Some(gpu) = &self.gpu {
      let _ = gpu.wait_idle();
    }

    let gpu = self.gpu_arc();
    for framebuffer in self.framebuffers.drain(..) {
      unsafe { gpu.device().destroy_framebuffer(framebuffer, None) };
    }

    if self.render_pass != vk::RenderPass::null() {
      unsafe { gpu.device().destroy_render_pass(self.render_pass, None) };
      self.render_pass = vk::RenderPass::null();
    }

    self.depth_view = None;
    self.depth = None;
    self.swapchain_views.clear();

    if self.swapchain != vk::SwapchainKHR::null() {
      unsafe { self.swapchain_fn.destroy_swapchain(self.swapchain, None) };
      self.swapchain = vk::SwapchainKHR::null();
    }

    self.command_buffers.clear();
    self.command_pool = None;
    self.sync = None;

    if self.surface != vk::SurfaceKHR::null() {
      unsafe { self.surface_fn.destroy_surface(self.surface, None) };
      self.surface = vk::SurfaceKHR::null();
    }

    if let Some(loader) = &self.debug_utils
      && self.debug_messenger != vk::DebugUtilsMessengerEXT::null()
    {
      unsafe {
        loader.destroy_debug_utils_messenger(self.debug_messenger, None);
      }
      self.debug_messenger = vk::DebugUtilsMessengerEXT::null();
    }

    // Drop the device/instance only after every child resource is gone.
    self.gpu = None;
  }
}

fn select_physical_device(
  instance: &Instance,
  surface_fn: &surface::Instance,
  surface: vk::SurfaceKHR,
) -> Result<(vk::PhysicalDevice, u32, String)> {
  let devices = unsafe { instance.enumerate_physical_devices() }
    .context("failed to enumerate physical devices")?;

  // Driver enumeration order is arbitrary (and often puts the integrated GPU
  // first), so score every usable device and keep the best one.  Discrete GPUs
  // win over integrated ones; device-local memory breaks ties (e.g. two dGPUs).
  let mut best: Option<(u64, vk::PhysicalDevice, u32, String)> = None;

  for physical_device in devices {
    let props = unsafe { instance.get_physical_device_properties(physical_device) };

    let extensions = unsafe { instance.enumerate_device_extension_properties(physical_device) }
      .unwrap_or_default();
    let supports_swapchain = extensions
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(swapchain::NAME));

    if !supports_swapchain {
      continue;
    }

    let memory = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    let local_memory_mb: u64 = memory.memory_heaps[..memory.memory_heap_count as usize]
      .iter()
      .filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
      .map(|heap| heap.size / (1024 * 1024))
      .sum();

    let type_rank = match props.device_type {
      vk::PhysicalDeviceType::DISCRETE_GPU => 4,
      vk::PhysicalDeviceType::INTEGRATED_GPU => 3,
      vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
      vk::PhysicalDeviceType::CPU => 1,
      _ => 0,
    };

    let families = unsafe { instance.get_physical_device_queue_family_properties(physical_device) };

    for (index, family) in families.iter().enumerate() {
      if !family.queue_flags.contains(vk::QueueFlags::GRAPHICS) {
        continue;
      }

      let supported = unsafe {
        surface_fn.get_physical_device_surface_support(physical_device, index as u32, surface)
      }
      .unwrap_or(false);

      if supported {
        let score = type_rank * 1_000_000 + local_memory_mb;
        if best
          .as_ref()
          .is_none_or(|(best_score, ..)| score > *best_score)
        {
          let name = props
            .device_name_as_c_str()
            .unwrap_or(c"unknown GPU")
            .to_string_lossy()
            .into_owned();
          best = Some((score, physical_device, index as u32, name));
        }
        break;
      }
    }
  }

  match best {
    Some((_, physical_device, queue_family, name)) => Ok((physical_device, queue_family, name)),
    None => bail!("no Vulkan physical device supports graphics + presentation"),
  }
}

unsafe extern "system" fn debug_callback(
  severity: vk::DebugUtilsMessageSeverityFlagsEXT,
  message_type: vk::DebugUtilsMessageTypeFlagsEXT,
  callback_data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
  _user_data: *mut c_void,
) -> vk::Bool32 {
  let data = unsafe { &*callback_data };
  let message = if data.p_message.is_null() {
    std::borrow::Cow::Borrowed("")
  } else {
    unsafe { CStr::from_ptr(data.p_message) }.to_string_lossy()
  };
  eprintln!("[vulkan {severity:?} {message_type:?}] {message}");
  vk::FALSE
}
