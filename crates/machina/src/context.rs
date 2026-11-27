use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use ash::{
  Entry, Instance,
  ext::{debug_utils, hdr_metadata, swapchain_colorspace},
  khr::{
    dynamic_rendering_local_read, maintenance5, maintenance6, push_descriptor, surface, swapchain,
  },
  vk,
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use crate::{
  AcquireStatus, CommandBuffer, CommandPool, Fence, Gpu, Image, ImageDesc, ImageView,
  ImageViewDesc, Semaphore, SyncObjects, TIMEOUT,
};

pub const MAX_FRAMES_IN_FLIGHT: usize = 2;
const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// The oldest engine-supported API.  Vulkan 1.3 guarantees dynamic rendering
/// (no render passes), synchronization2 barriers and the 1.3 core feature
/// set; devices below this are skipped entirely.
const MIN_API_VERSION: u32 = vk::make_api_version(0, 1, 3, 0);
/// The API the engine requests: Vulkan 1.4.  The instance request is clamped
/// to what the loader supports, and every 1.4-only feature comes through the
/// extensions it was promoted from (`VK_KHR_*`), enabled when present — so a
/// 1.3-only implementation still runs with the full 1.3 core feature set.
const PREFERRED_API_VERSION: u32 = vk::make_api_version(0, 1, 4, 0);

/// Size of the largest push-constant block in the engine's shaders (the
/// material block in `core/types.slang`, mirrored by `nucleus`'s
/// `PushConstants`).  Vulkan 1.3 guarantees only 128 bytes, so device
/// creation verifies the limit instead of silently truncating.
pub const REQUIRED_PUSH_CONSTANTS_SIZE: u32 = 160;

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

/// Owns the Vulkan instance, surface, device, swapchain and per-image views.
/// Rendering is dynamic (`vkCmdBeginRendering`); there are no render passes
/// or framebuffers anywhere.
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
  swapchain_images: Vec<vk::Image>,
  depth: Option<Image>,
  depth_view: Option<ImageView>,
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
    // Validation layers are a debug-build luxury: they intercept every driver
    // call and can cost an order of magnitude of CPU frame time.
    let validation = cfg!(debug_assertions)
      && available_layers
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
      .api_version({
        // Old loaders reject API versions they do not know, so clamp the
        // request to the loader's own version: 1.4 on a current loader, 1.3
        // (or older) otherwise.  The engine still works on 1.3-only
        // implementations because 1.4 features come from the promoted
        // VK_KHR extensions, enabled only when present.
        let loader_version = unsafe { entry.try_enumerate_instance_version() }
          .unwrap_or(None)
          .unwrap_or(vk::make_api_version(0, 1, 0, 0));
        PREFERRED_API_VERSION.min(loader_version)
      });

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
    let mut draw_param_features =
      vk::PhysicalDeviceShaderDrawParametersFeatures::default().shader_draw_parameters(true);
    // Vulkan 1.2 core features (all guaranteed supported at 1.3+): the
    // descriptor-indexing suite for bindless-style sets, timeline semaphores,
    // buffer device addresses, scalar layout, and the other promoted
    // conveniences the engine or its shaders may reach for.
    let mut vulkan12_features = vk::PhysicalDeviceVulkan12Features::default()
      .descriptor_indexing(true)
      .runtime_descriptor_array(true)
      .shader_sampled_image_array_non_uniform_indexing(true)
      .shader_uniform_buffer_array_non_uniform_indexing(true)
      .shader_storage_buffer_array_non_uniform_indexing(true)
      .descriptor_binding_sampled_image_update_after_bind(true)
      .descriptor_binding_storage_image_update_after_bind(true)
      .descriptor_binding_uniform_buffer_update_after_bind(true)
      .descriptor_binding_storage_buffer_update_after_bind(true)
      .descriptor_binding_update_unused_while_pending(true)
      .descriptor_binding_partially_bound(true)
      .timeline_semaphore(true)
      .buffer_device_address(true)
      .scalar_block_layout(true)
      .uniform_buffer_standard_layout(true)
      .host_query_reset(true)
      .draw_indirect_count(true)
      .shader_output_viewport_index(true)
      .shader_output_layer(true)
      .shader_subgroup_extended_types(true)
      .separate_depth_stencil_layouts(true)
      .imageless_framebuffer(true)
      .uniform_and_storage_buffer8_bit_access(true)
      .vulkan_memory_model(true);
    // Vulkan 1.3 core features: rendering without render passes, the
    // synchronization2 barrier API, and the rest of the 1.3-promoted set.
    let mut vulkan13_features = vk::PhysicalDeviceVulkan13Features::default()
      .dynamic_rendering(true)
      .synchronization2(true)
      .pipeline_creation_cache_control(true)
      .shader_demote_to_helper_invocation(true)
      .shader_zero_initialize_workgroup_memory(true)
      .maintenance4(true)
      .shader_integer_dot_product(true);
    // Vulkan 1.4 core was assembled from these extensions; ash's headers
    // (1.3.281) predate the 1.4 feature struct, so the features come from the
    // promoted KHR structs.  Enable each only when the extension is present —
    // a 1.4-advertising device always exposes them, and 1.3-only drivers that
    // shipped the extensions still get the functionality.
    let has_dynamic_rendering_local_read = device_extension_props
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(dynamic_rendering_local_read::NAME));
    let has_maintenance5 = device_extension_props
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(maintenance5::NAME));
    let has_maintenance6 = device_extension_props
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(maintenance6::NAME));
    // Push descriptors additionally require maxPushDescriptors > 0, which
    // lives in the extension's properties struct (chained into the
    // properties2 query).
    let device_properties = unsafe { instance.get_physical_device_properties(physical_device) };
    let mut push_descriptor_props = vk::PhysicalDevicePushDescriptorPropertiesKHR::default();
    {
      let mut properties2 = vk::PhysicalDeviceProperties2::default().push_next(&mut push_descriptor_props);
      unsafe { instance.get_physical_device_properties2(physical_device, &mut properties2) };
    }
    let has_push_descriptor = device_extension_props
      .iter()
      .any(|ext| ext.extension_name_as_c_str() == Ok(push_descriptor::NAME))
      && push_descriptor_props.max_push_descriptors > 0;
    let mut local_read_features = vk::PhysicalDeviceDynamicRenderingLocalReadFeaturesKHR::default()
      .dynamic_rendering_local_read(true);
    let mut maintenance5_features =
      vk::PhysicalDeviceMaintenance5FeaturesKHR::default().maintenance5(true);
    let mut maintenance6_features =
      vk::PhysicalDeviceMaintenance6FeaturesKHR::default().maintenance6(true);
    let mut device_extensions = vec![swapchain::NAME.as_ptr()];
    if has_hdr_metadata {
      device_extensions.push(hdr_metadata::NAME.as_ptr());
    }
    if has_dynamic_rendering_local_read {
      device_extensions.push(dynamic_rendering_local_read::NAME.as_ptr());
    }
    if has_maintenance5 {
      device_extensions.push(maintenance5::NAME.as_ptr());
    }
    if has_maintenance6 {
      device_extensions.push(maintenance6::NAME.as_ptr());
    }
    if has_push_descriptor {
      device_extensions.push(push_descriptor::NAME.as_ptr());
    }
    let device_info = vk::DeviceCreateInfo::default()
      .queue_create_infos(&queue_infos)
      .enabled_extension_names(&device_extensions)
      .push_next(&mut draw_param_features)
      .push_next(&mut vulkan12_features)
      .push_next(&mut vulkan13_features);
    let device_info = if has_dynamic_rendering_local_read {
      device_info.push_next(&mut local_read_features)
    } else {
      device_info
    };
    let device_info = if has_maintenance5 {
      device_info.push_next(&mut maintenance5_features)
    } else {
      device_info
    };
    let device_info = if has_maintenance6 {
      device_info.push_next(&mut maintenance6_features)
    } else {
      device_info
    };

    let device = unsafe { instance.create_device(physical_device, &device_info, None) }
      .context("failed to create Vulkan device")?;
    {
      // The material push block is 160 bytes (five float4s plus the bindless
      // emissive index); `REQUIRED_PUSH_CONSTANTS_SIZE` mirrors nucleus's
      // `PushConstants`.  Vulkan 1.3 only guarantees 128, so verify rather
      // than render with truncated constants on a hypothetical min-spec device.
      let required = REQUIRED_PUSH_CONSTANTS_SIZE;
      if device_properties.limits.max_push_constants_size < required {
        unsafe { device.destroy_device(None) };
        bail!(
          "device reports maxPushConstantsSize = {}, the engine needs {}",
          device_properties.limits.max_push_constants_size,
          required
        );
      }
    }
    let queue = unsafe { device.get_device_queue(queue_family, 0) };
    {
      // One-line capability report: effective API, every 1.4-era extension
      // we picked up, and the feature flags the driver accepted.
      let version = device_properties.api_version;
      let api = format!(
        "{}.{}.{}",
        vk::api_version_major(version),
        vk::api_version_minor(version),
        vk::api_version_patch(version)
      );
      let mut extensions: Vec<&'static str> = Vec::new();
      if has_dynamic_rendering_local_read {
        extensions.push("dynamic_rendering_local_read");
      }
      if has_maintenance5 {
        extensions.push("maintenance5");
      }
      if has_maintenance6 {
        extensions.push("maintenance6");
      }
      if has_push_descriptor {
        extensions.push("push_descriptor");
      }
      eprintln!(
        "vulkan: API {api} on {gpu_name}; 1.2 core [descriptorIndexing + runtimeDescriptorArray, timelineSemaphore, bufferDeviceAddress, scalarBlockLayout, hostQueryReset, shaderFloatControls, drawIndirectCount, vulkanMemoryModel]; 1.3 core [dynamicRendering, synchronization2, pipelineCreationCacheControl, demoteToHelper, zeroInitWorkgroup, maintenance4]; 1.4 promoted [{}]",
        if extensions.is_empty() {
          "none".to_string()
        } else {
          extensions.join(", ")
        }
      );
    }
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
      swapchain_images: Vec::new(),
      depth: None,
      depth_view: None,
      command_pool: None,
      command_buffers: Vec::new(),
      sync: None,
      gpu_name,
    };

    context.create_swapchain(width.max(1), height.max(1), vk::SwapchainKHR::null())?;
    context.create_depth()?;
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
    self.swapchain_images.clear();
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
      self.swapchain_images.push(image);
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

  /// Create the swapchain's depth buffer.  With dynamic rendering there are
  /// no render passes or framebuffers; the swapchain image views bind
  /// directly to `vkCmdBeginRendering`.
  fn create_depth(&mut self) -> Result<()> {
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
    self.depth_view = None;
    self.depth = None;
    self.swapchain_views.clear();
    self.swapchain = vk::SwapchainKHR::null();
    self.create_swapchain(width.max(1), height.max(1), old)?;
    self.create_depth()?;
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

  /// The view of one acquired swapchain image, for `vkCmdBeginRendering`.
  pub fn swapchain_view(&self, index: u32) -> Option<vk::ImageView> {
    self
      .swapchain_views
      .get(index as usize)
      .map(|view| view.raw())
  }

  /// The raw image handle of one acquired swapchain image, for barriers.
  pub fn swapchain_image(&self, index: u32) -> Result<vk::Image> {
    self
      .swapchain_images
      .get(index as usize)
      .copied()
      .ok_or_else(|| anyhow!("swapchain image {index} out of range"))
  }

  /// The swapchain depth attachment's image view.
  pub fn depth_view(&self) -> Option<vk::ImageView> {
    self.depth_view.as_ref().map(|view| view.raw())
  }

  /// The swapchain depth attachment's image, for layout barriers.
  pub fn depth_image(&self) -> Result<vk::Image> {
    self
      .depth
      .as_ref()
      .map(|image| image.raw())
      .ok_or_else(|| anyhow!("swapchain depth image missing"))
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
    // Dynamic rendering: transition the swapchain image into attachment
    // layout, clear it, transition back for present.
    let Some(color_view) = self.swapchain_view(image_index) else {
      return Ok(());
    };
    let image = self.swapchain_image(image_index)?;
    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::UNDEFINED,
      vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::empty(),
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
      vk::ImageAspectFlags::COLOR,
    );
    command_buffer.begin_rendering(Some(color_view), color, None, 0.0, self.swapchain_extent());
    command_buffer.end_rendering();
    command_buffer.image_barrier2(
      image,
      vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
      vk::ImageLayout::PRESENT_SRC_KHR,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
      vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
      vk::AccessFlags2::empty(),
      vk::ImageAspectFlags::COLOR,
    );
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
}

impl Drop for Context {
  fn drop(&mut self) {
    if let Some(gpu) = &self.gpu {
      let _ = gpu.wait_idle();
    }

    self.depth_view = None;
    self.depth = None;
    self.swapchain_views.clear();
    self.swapchain_images.clear();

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

    // Vulkan 1.3 is the minimum: dynamic rendering and synchronization2 are
    // core there.  1.4-only functionality is optional (promoted extensions,
    // enabled when present), so a 1.3-only driver remains usable.
    if props.api_version < MIN_API_VERSION {
      continue;
    }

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
