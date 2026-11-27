# machina

`crates/machina/src/` (3,350 lines across eight files) — the thin, safe Vulkan facade. It is the **only** crate in the workspace that contains `unsafe`; everything above it works with the RAII handles re-exported from `lib.rs`: `Context`, `Gpu`, `Buffer`, `Image`, `ImageView`, `Sampler`, `Pipeline`, `CommandBuffer`, `DescriptorSet`, `RenderTarget`, `ShadowTarget`, `QueryPool`, plus `vk` itself. The wrapper stays close to the original C++ `Render::Context` / `Memoria::Allocator` design instead of hiding Vulkan behind a render graph.

The device is fixed at **Vulkan 1.3** and enables `dynamic_rendering` and `synchronization2` as core features. There is no `VkRenderPass` and no `VkFramebuffer` anywhere in the engine: passes call `begin_rendering` / `end_rendering` against image views, and layout changes are recorded with `image_barrier2[_layers]`.

## Purpose

- Own the instance, surface, logical device, swapchain, swapchain depth buffer, per-frame command buffers and per-frame sync objects.
- Provide allocation (`gpu-allocator`), upload/mipmap/layout helpers, image views, samplers, descriptor sets and pipelines.
- Keep every raw `vk::*` handle and pointer conversion behind `pub(crate)` fields or accessor methods.

## Layout

| File | Lines | Contents |
| --- | --- | --- |
| `lib.rs` | 33 | Module list, re-exports (including `ash::vk`), `TIMEOUT`. |
| `context.rs` | 876 | Instance/surface/device/swapchain lifecycle, HDR10 setup, device scoring, frame submission. |
| `gpu.rs` | 1106 | `Gpu`, `Buffer`, `Image`, `ImageView`, `Sampler`, memory kinds, upload helpers, mip generation. |
| `command.rs` | 531 | `CommandPool`, `CommandBuffer`, `Semaphore`, `Fence`, `SyncObjects`, `AcquireStatus`. |
| `descriptor.rs` | 243 | Bindings, set layouts, pools and sets (including descriptor-array writes). |
| `pipeline.rs` | 214 | `PipelineConfig`, `VertexLayout`, graphics-pipeline creation. |
| `query.rs` | 89 | `QueryPool` for per-pass GPU timestamps. |
| `target.rs` | 258 | `RenderTarget` (colour + optional depth) and layered `ShadowTarget`. |

## Constants

| Item | Value | Where |
| --- | --- | --- |
| `MAX_FRAMES_IN_FLIGHT` | `2` | `context.rs:18` (used for command buffers and `SyncObjects`) |
| `REQUIRED_API_VERSION` | Vulkan 1.3.0 | `context.rs:23` |
| `REQUIRED_PUSH_CONSTANTS_SIZE` | `160` bytes | `context.rs:29` |
| `HDR10_COLOR_SPACE` | `HDR10_ST2084_EXT` | `context.rs:34` |
| `HDR_PEAK_NITS` | `1000.0` | `context.rs:36` |
| `TIMEOUT` | `u64::MAX` | `lib.rs:33` |

## `Context` (`context.rs`)

```rust
pub enum PresentStatus { Ok, Suboptimal, OutOfDate }               // context.rs
pub enum AcquireStatus { Image(u32), Suboptimal(u32), OutOfDate }  // command.rs

pub struct Context { /* entry, instance, debug utils/messenger, surface fn+handle,
    gpu: Option<Arc<Gpu>>, swapchain fn+handle, format, colour space, hdr flag,
    hdr_metadata loader, extent, per-image views + raw images, depth image/view,
    command pool, command buffers, sync objects, gpu_name */ }

impl Context {
  pub fn new(display: RawDisplayHandle, window: RawWindowHandle,
             width: u32, height: u32) -> Result<Self>;
  pub fn recreate_swapchain(&mut self, width: u32, height: u32) -> Result<()>;

  pub fn acquire_next_image(&self, semaphore: &Semaphore) -> Result<AcquireStatus>;
  pub fn submit(&self, wait: &Semaphore, cb: &CommandBuffer,
                signal: &Semaphore, fence: &Fence) -> Result<()>;
  pub fn present(&self, wait: &Semaphore, image_index: u32) -> Result<PresentStatus>;
  pub fn present_clear(&self, color: [f32; 4]) -> Result<()>;
  pub fn wait_idle(&self) -> Result<()>;

  // Accessors
  // gpu_arc(), gpu(), instance(), physical_device(), device_clone(),
  // graphics_queue(), graphics_queue_family(), command_pool_raw(),
  // swapchain(), swapchain_format(), hdr(), swapchain_color_space(),
  // swapchain_extent(), image_count(), frame_count(), gpu_name(),
  // swapchain_view(index) -> Option<vk::ImageView>,
  // swapchain_image(index) -> Result<vk::Image>,
  // depth_view() -> Option<vk::ImageView>, depth_image() -> Result<vk::Image>,
  // command_buffer(frame), image_available(frame), render_finished(frame),
  // in_flight_fence(frame)
}
```

Setup and behaviour:

- **Validation layers** are enabled only in debug builds and only when `VK_LAYER_KHRONOS_validation` is installed. Instance extensions are the `ash-window` surface set, plus `VK_EXT_debug_utils` and `VK_EXT_swapchain_colorspace` when advertised — without the latter the surface never offers HDR10 colour spaces.
- **Physical device selection** (`select_physical_device`, `context.rs:780`) skips any device whose `api_version` is below 1.3 or that lacks `VK_KHR_swapchain`, then scores every device with a graphics+present queue as `type_rank * 1_000_000 + device_local_MB`, where discrete = 4, integrated = 3, virtual = 2, CPU = 1. The best score wins, so enumeration order no longer decides between an iGPU and a dGPU.
- **Device features/extensions**: `VK_KHR_swapchain`, optional `VK_EXT_hdr_metadata`, `PhysicalDeviceShaderDrawParametersFeatures::shader_draw_parameters`, and `PhysicalDeviceVulkan13Features { dynamic_rendering, synchronization2 }`.
- **Push constants are verified, not assumed**: after device creation `maxPushConstantsSize` must be ≥ 160; otherwise device creation fails with an explicit error (Vulkan 1.3 only guarantees 128).
- **Swapchain**: `CONCORDIA_HDR` (any value except `0`/`false`) opts into HDR10; the selection order is `A2B10G10R10_UNORM_PACK32` + `HDR10_ST2084_EXT`, then `A2R10G10B10_UNORM_PACK32` + HDR10, then `B8G8R8A8_SRGB`/`SRGB_NONLINEAR`, then `R8G8B8A8_SRGB`, then the first format offered. SDR is the default. `image_count = min_image_count + 1` clamped to `max_image_count`, FIFO present mode, `OPAQUE` composite alpha, `COLOR_ATTACHMENT` usage, `EXCLUSIVE` sharing.
- **HDR metadata** (`apply_hdr_metadata`): Rec. 2020 primaries, D65 white, max luminance = `HDR_PEAK_NITS` (1000), min 0.005, MaxCLL 1000, MaxFALL 400. Applied after every HDR swapchain (re)creation.
- **Swapchain depth** is a separate `D32_SFLOAT` image (`DEPTH_STENCIL_ATTACHMENT`, not sampled) recreated with the swapchain in `recreate_swapchain`.
- **Frames in flight**: one `CommandBuffer` and one `SyncObjects` slot per frame, both capped at `MAX_FRAMES_IN_FLIGHT = 2`. The command pool uses `RESET_COMMAND_BUFFER`; fences start signalled.
- `present_clear` presents one solid-colour frame using frame 0's buffer/semaphores, transitioning the acquired image `UNDEFINED → COLOR_ATTACHMENT_OPTIMAL → PRESENT_SRC_KHR`. `nucleus` calls it right after device creation so a Wayland surface becomes visible before the multi-second asset load.
- `submit` waits on `image_available` at `COLOR_ATTACHMENT_OUTPUT`, signals `render_finished`, and hands the fence to the caller.
- `Drop` waits idle, then releases depth/views → swapchain → command buffers/pool/sync → surface → debug messenger, and only then the `Gpu` (device + instance).

## `Gpu` and resources (`gpu.rs`)

```rust
pub enum MemoryKind { GpuOnly, CpuToGpu, GpuToCpu }

pub struct Gpu {
  pub(crate) instance, device, physical_device, queue, queue_family,
  pub(crate) allocator: Mutex<Option<gpu_allocator::vulkan::Allocator>>,
  pub(crate) upload_pool: vk::CommandPool,   // TRANSIENT
  self_ref: Weak<Gpu>,
}

impl Gpu {
  pub(crate) fn new(..) -> Result<Arc<Self>>;   // Context is the only creator
  pub fn device(&self) -> &ash::Device;
  pub fn instance(&self) -> &ash::Instance;
  pub fn physical_device(&self) -> vk::PhysicalDevice;
  pub fn queue(&self) -> vk::Queue;
  pub fn queue_family(&self) -> u32;
  pub fn wait_idle(&self) -> Result<()>;

  pub fn create_buffer(&self, size: u64, usage: vk::BufferUsageFlags,
                       kind: MemoryKind, name: &str) -> Result<Buffer>;
  pub fn create_buffer_init(&self, data: &[u8], usage, name) -> Result<Buffer>;
  pub fn create_image(&self, desc: &ImageDesc) -> Result<Image>;
  pub fn create_image_view(&self, desc: &ImageViewDesc) -> Result<ImageView>;
  pub fn create_sampler(&self, desc: &SamplerDesc) -> Result<Sampler>;

  pub fn copy_buffer(&self, src: &Buffer, dst: &Buffer, size: u64) -> Result<()>;
  pub fn copy_buffer_to_image(&self, buffer, image, w, h, layers, mip) -> Result<()>;
  pub fn copy_buffer_to_image_ext(&self, buffer, image, w, h, layers, mip,
                                  bytes_per_pixel, base_offset) -> Result<()>;
  pub fn transition_image_layout(&self, image, old, new, layers, mips) -> Result<()>;
  pub fn generate_mipmaps(&self, image, w, h, mips, layers) -> Result<()>;
  pub fn upload_texture(&self, upload: &TextureUploadDesc<'_>) -> Result<()>;
  pub fn queue_wait_idle(&self) -> Result<()>;
}
```

- `Gpu` is built as `Arc<Gpu>` with `Arc::new_cyclic`; every resource wrapper stores an `Arc<Gpu>` and the `Gpu` keeps a `Weak` self-reference, so allocations are released before the device is destroyed.
- Memory comes from `gpu-allocator` with `AllocationScheme::GpuAllocatorManaged`, `linear = true` for buffers and `false` for images. Dropping a `Buffer`/`Image` destroys the handle and frees its `Allocation`.
- `create_buffer` rejects zero-sized buffers. `create_buffer_init` allocates a `CpuToGpu` staging buffer, writes it, creates a `GpuOnly` destination with `TRANSFER_DST` added, and copies.
- `create_image` always builds a 2D, single-sample, `OPTIMAL`-tiling, `EXCLUSIVE` image with `initial_layout = UNDEFINED`. `ImageDesc` / `ImageViewDesc` fields are public; builders are `ImageDesc::new(w, h, format, usage)`, `.layers(n)`, `.cube()` (sets `CUBE_COMPATIBLE` and 6 layers), `.mip_levels(n)`, plus `ImageViewDesc::new(&image)`, `.cube()`, `ImageViewDesc::depth(&image)`.
- `Image` exposes `format`, `width`, `height`, `mip_levels`, `layers` publicly plus `raw()`. `ImageView::image()` returns the source image for barriers.
- `SamplerDesc` has six fields (`mag_filter`, `min_filter`, `address_mode`, `anisotropy_enable`, `max_anisotropy`, `max_lod`) driving both U/V/W address modes; `Default` is linear/linear/`REPEAT`/no anisotropy/`max_lod = 0.0`, so callers that want the full mip chain must pass `LOD_CLAMP_NONE`.

### Upload execution model (`with_upload_commands`, `gpu.rs:296`)

Every one-shot operation allocates one primary command buffer from the `TRANSIENT` upload pool, begins it with `ONE_TIME_SUBMIT`, records, ends, submits with a null fence and calls `queue_wait_idle`. It is synchronous and used only during asset loading, never on the render path. The closure's error is returned and the submit is skipped on failure.

`upload_texture` records a whole texture upload into **one** command buffer and one submit: `UNDEFINED → TRANSFER_DST`, the mip-0 copy for all layers from a single tightly packed staging buffer, the mip-chain blits, and the final `SHADER_READ_ONLY` transition. `bytes_per_pixel` is explicit, so RGBA8 (4) and RGBA16F (8) HDRI data share the path.

Constraints worth knowing:

- `transition_image_layout` only accepts three transitions: `UNDEFINED → TRANSFER_DST_OPTIMAL`, `TRANSFER_DST_OPTIMAL → SHADER_READ_ONLY_OPTIMAL`, and `UNDEFINED → DEPTH_ATTACHMENT_OPTIMAL` (the shadow-target initialisation). Anything else bails. It records a legacy `vkCmdPipelineBarrier` (not the barrier2 API) and picks the `DEPTH` aspect whenever either layout is a depth layout.
- `generate_mipmaps` requires `SAMPLED_IMAGE_FILTER_LINEAR` on the image format, blits one level at a time down to `1×1`, and with `mip_levels == 1` only performs the final `TRANSFER_DST → SHADER_READ_ONLY` transition.
- `copy_buffer_to_image` fixes `bytes_per_pixel = 4`; `copy_buffer_to_image_ext` is the general form, with `base_offset` for staging buffers shared across mips or layers.

## Command recording (`command.rs`)

```rust
pub struct CommandPool { /* gpu, raw */ }        // new(gpu, flags), allocate(count) -> Vec<CommandBuffer>
pub struct CommandBuffer { /* gpu, raw */ }
pub struct Semaphore; pub struct Fence;         // Fence::new(gpu, signaled)
pub struct SyncObjects { image_available, render_finished, in_flight }  // per frame
```

`CommandBuffer` methods, grouped:

| Group | Methods |
| --- | --- |
| Lifetime | `reset()`, `begin(one_time_submit: bool)`, `end()` |
| Dynamic rendering | `begin_rendering(color_view: Option<..>, color_clear: [f32;4], depth_view: Option<..>, depth_clear: f32, extent)`, `begin_rendering_load(color_view, extent)`, `end_rendering()` |
| Barriers | `image_barrier2(image, old, new, src_stage, src_access, dst_stage, dst_access, aspect)`, `image_barrier2_layers(.., layer_count, ..)` |
| State | `set_viewport(extent)`, `set_scissor(extent)`, `bind_pipeline(&Pipeline)`, `bind_descriptor_sets(&Pipeline, first_set, &[&DescriptorSet])`, `push_constants(&Pipeline, stages, offset, data)` |
| Geometry | `bind_vertex_buffer(&Buffer)`, `bind_index_buffer(&Buffer)` (always `UINT32`), `draw(vertex_count)`, `draw_indexed(index_count)` |
| Timestamps | `reset_query_pool(&QueryPool)`, `write_timestamp(&QueryPool, slot, stage: PipelineStageFlags2)` |
| Readback | `copy_image_to_buffer(image, &Buffer, extent, layers, aspect)` (source must be `TRANSFER_SRC_OPTIMAL`) |

- `begin_rendering` uses `CLEAR`/`STORE` for both attachments and hard-codes `COLOR_ATTACHMENT_OPTIMAL` / `DEPTH_ATTACHMENT_OPTIMAL`; `begin_rendering_load` is colour-only and uses `LOAD`/`STORE` so blended layers can draw over an earlier pass. Both use `layer_count = 1`, so a layered pass selects one layer by binding that layer's view.
- `image_barrier2` is the single-layer convenience wrapper; it always barriers mip 0 with `level_count = 1`. `image_barrier2_layers` covers every layer of a shadow atlas at mip 0. Depth atlases therefore toggle between `DEPTH_ATTACHMENT_OPTIMAL` and `DEPTH_READ_ONLY_OPTIMAL` with `DEPTH` aspect.
- `SyncObjects::new(gpu, frames)` creates `frames` image-available and render-finished semaphores plus signalled in-flight fences; `Context` creates it with `MAX_FRAMES_IN_FLIGHT`. `len()`, `image_available(i)`, `render_finished(i)`, `in_flight(i)` are the accessors.

## Descriptors (`descriptor.rs`)

```rust
pub struct DescriptorBinding { pub binding: u32, pub ty: vk::DescriptorType,
                               pub count: u32, pub stages: vk::ShaderStageFlags }
impl DescriptorBinding { pub fn new(binding, ty, stages) -> Self; }  // count = 1

pub struct DescriptorSetLayout;   // new(gpu, &[DescriptorBinding]), raw()
pub struct DescriptorPool;        // new(gpu, &[(DescriptorType, u32)], max_sets),
                                  // allocate(self: &Arc<Self>, &DescriptorSetLayout) -> DescriptorSet
pub struct DescriptorSet;         // raw()
```

`DescriptorSet` write helpers:

| Method | Descriptor type | Notes |
| --- | --- | --- |
| `write_buffer(binding, &Buffer, offset, range)` | `UNIFORM_BUFFER` | per-frame uniform blocks |
| `write_storage(binding, &Buffer, range)` | `STORAGE_BUFFER` | whole-buffer binding; `nucleus` uses it for the per-frame light array at set 0 binding 5 |
| `write_image(binding, &ImageView, &Sampler)` | `COMBINED_IMAGE_SAMPLER` | `SHADER_READ_ONLY_OPTIMAL` |
| `write_image_at(binding, array_element, &ImageView, &Sampler)` | `COMBINED_IMAGE_SAMPLER` | one slot of a descriptor array (bindless heap) |
| `fill_images(binding, count, &ImageView, &Sampler)` | `COMBINED_IMAGE_SAMPLER` | writes `count` consecutive array slots with one texture |

A `DescriptorSet` holds an `Arc<DescriptorPool>`; sets are freed with the pool rather than individually. The engine's only descriptor array is the material texture heap, and it is indexed with values taken from push constants (so they are dynamically uniform); no `descriptorIndexing` feature is requested.

## Pipelines (`pipeline.rs`)

```rust
pub struct VertexLayout {
  pub binding: vk::VertexInputBindingDescription,
  pub attributes: Vec<vk::VertexInputAttributeDescription>,
}

pub struct PipelineConfig<'a> {
  pub vertex_spirv: &'a [u8],
  pub fragment_spirv: &'a [u8],
  pub vertex_layout: &'a VertexLayout,
  pub descriptor_set_layouts: &'a [&'a DescriptorSetLayout],
  pub push_constant_size: u32,
  pub color_formats: &'a [vk::Format],     // empty == depth-only pipeline
  pub depth_format: Option<vk::Format>,
  pub depth_test: bool,
  pub depth_write: bool,
  pub depth_compare: vk::CompareOp,
  pub cull_mode: vk::CullModeFlags,
  pub blend: bool,                          // premultiplied-alpha blend
}

impl Pipeline { pub fn new(gpu: Arc<Gpu>, config: &PipelineConfig<'_>) -> Result<Self>;
                pub fn raw(&self) -> vk::Pipeline; pub fn layout(&self) -> vk::PipelineLayout; }
```

Fixed state: two stages (`main` in both), triangle list, no primitive restart, fill polygon mode, CCW front face, no depth bias, 1× multisampling, dynamic `VIEWPORT` + `SCISSOR`, all four colour write masks. Depth test/write/compare and cull mode come from the config.

- Attachment formats go through `PipelineRenderingCreateInfo` (`color_attachment_formats`, optional `depth_attachment_format`), so a resize never invalidates a pipeline and no render pass is referenced.
- `blend = true` selects `src = ONE`, `dst = ONE_MINUS_SRC_ALPHA` for both colour and alpha (premultiplied).
- Push constants, when `push_constant_size > 0`, occupy offset 0 with `VERTEX | FRAGMENT` visibility.
- SPIR-V is validated (non-empty, length multiple of 4) and converted to little-endian `u32` words; shader modules are destroyed immediately after pipeline creation.

## Targets (`target.rs`)

```rust
pub struct RenderTarget;   // colour image+view, optional depth image+view, extent, formats
impl RenderTarget {
  pub fn new(gpu: &Arc<Gpu>, width: u32, height: u32,
             format: vk::Format, depth_format: Option<vk::Format>) -> Result<Self>;
  pub fn resize(&mut self, width: u32, height: u32) -> Result<()>;  // no-op on equal extent
  pub fn color_view(&self) -> &ImageView;
  pub fn depth_view(&self) -> Option<&ImageView>;
  pub fn extent(&self) -> vk::Extent2D;
  pub fn format(&self) -> vk::Format;
}

pub struct ShadowTarget;   // layered depth image + one 2D view per layer
impl ShadowTarget {
  pub fn new(gpu: &Arc<Gpu>, width: u32, height: u32, layers: u32,
             format: vk::Format, cube_compatible: bool) -> Result<Self>;
  pub fn image(&self) -> vk::Image;                     // for frame-loop barriers
  pub fn layer_view(&self, layer: u32) -> Option<vk::ImageView>;
  pub fn layer_count(&self) -> u32;
  pub fn extent(&self) -> vk::Extent2D;
  pub fn format(&self) -> vk::Format;
  pub fn sampled_view(&self) -> Result<ImageView>;       // TYPE_2D_ARRAY, all layers
  pub fn cube_view(&self, base_layer: u32) -> Result<ImageView>;  // TYPE_CUBE, 6 layers
}
```

`RenderTarget`'s colour attachment is `COLOR_ATTACHMENT | SAMPLED`, so the composite pass can sample it; the optional depth attachment is `DEPTH_STENCIL_ATTACHMENT` only (it is not sampleable). Extents are clamped to at least 1×1. With dynamic rendering only the attachments are recreated on resize — no render pass state to rebuild.

`ShadowTarget` allocates `DEPTH_STENCIL_ATTACHMENT | SAMPLED`, optionally `CUBE_COMPATIBLE`, transitions it to `DEPTH_ATTACHMENT_OPTIMAL` once at creation, and creates one `TYPE_2D` per-layer depth view for rendering. `sampled_view()` creates a fresh `TYPE_2D_ARRAY` view covering every layer for sampling; `cube_view(base_layer)` creates a `TYPE_CUBE` view over six layers but is unused by the current point-shadow path, which samples the 2D-array view with a manual face mapping.

## Timestamp queries (`query.rs`)

`QueryPool::new(&Arc<Gpu>, count)` creates a `TIMESTAMP` pool and reads `limits.timestampPeriod` once. `reset_query_pool` / `write_timestamp` record through `vkCmdWriteTimestamp2`; `read_ms()` returns every slot in milliseconds relative to slot 0 using `TYPE_64 | WAIT`. Because reading blocks, `nucleus` reads a frame's pool at the start of the next use, after the fence that recorded it has been waited.

## Unsafe isolation

- All `unsafe` lives here, and each block is a direct Vulkan call or pointer conversion.
- Public types are safe RAII: `Drop` waits where required and destroys handles in dependency order (resource → view/sampler → pool/layout → device → instance).
- Third-party unsafe (ash, ash-window, gpu-allocator) is also funnelled through these wrappers; engine code outside `machina` never touches a raw pointer, but it does handle `vk::*` values, which are re-exported from `lib.rs`.

## Interactions

- `lumen` builds every `Pipeline` through `Pipeline::new(gpu, &PipelineConfig)` with this crate's descriptor set layouts and attachment formats.
- `memoria` creates images/samplers/buffers through `Gpu` and uploads them with `Gpu::upload_texture`.
- `nucleus` owns the `Context` and drives acquire → record → submit → present with frame-indexed `CommandBuffer`s and `SyncObjects`; it creates one `RenderTarget` (RGBA16F colour + D32 depth) for the scene pass and three `ShadowTarget`s (directional cascades, point faces, spots) for the shadow atlases.
