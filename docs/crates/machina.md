# machina

`crates/machina/src/` (~2500 lines) — a deliberately thin, safe facade over Vulkan, and the **only crate in the workspace allowed to contain `unsafe`**. Everything above it works with the safe handle types re-exported here: `Context`, `Gpu`, `Buffer`, `Image`, `Pipeline`, `CommandBuffer` and friends. The wrapper intentionally stays close to the original C++ `Render::Context` / `Memoria::Allocator` design rather than hiding Vulkan behind an opinionated render graph.

## Module layout

| File | Lines | Contents |
| --- | --- | --- |
| `lib.rs` | 30 | Module list, re-exports, `TIMEOUT` constant. |
| `context.rs` | 830 | Instance/surface/device/swapchain/render-pass lifecycle, frame loop entry points, physical device scoring, HDR10 setup. |
| `gpu.rs` | 915 | `Gpu` (device + `gpu-allocator` wrapper), `Buffer`, `Image`, `ImageView`, `Sampler`, upload commands, mipmaps. |
| `command.rs` | 381 | `CommandPool`, `CommandBuffer`, `Semaphore`, `Fence`, `SyncObjects`. |
| `descriptor.rs` | 164 | `DescriptorBinding`, `DescriptorSetLayout`, `DescriptorPool`, `DescriptorSet`. |
| `pipeline.rs` | 206 | `PipelineConfig`, `VertexLayout`, `Pipeline`, shader module creation. |
| `target.rs` | ~250 | Offscreen `RenderTarget` (colour + optional depth images/views) and layered `ShadowTarget`. |

## Key public types

### `Context` (`context.rs`)

Owns the Vulkan instance, surface, device and swapchain. The device is created at **Vulkan 1.3** with the core `dynamic_rendering` and `synchronization2` features enabled; there are no render passes or framebuffers anywhere — every pass records `vkCmdBeginRendering` against attachment image views with explicit `synchronization2` barriers.

```rust
pub const MAX_FRAMES_IN_FLIGHT: usize = 2;
pub const HDR10_COLOR_SPACE: vk::ColorSpaceKHR = vk::ColorSpaceKHR::HDR10_ST2084_EXT;
pub const HDR_PEAK_NITS: f32 = 1000.0;

pub struct Context { /* entry, instance, debug messenger, surface,
    gpu: Option<Arc<Gpu>>, swapchain + format + color space, hdr: bool,
    hdr_metadata, extent, views + images, depth image/view,
    command pool/buffers, sync objects, gpu_name */ }

impl Context {
  pub fn new(display: RawDisplayHandle, window: RawWindowHandle,
             width: u32, height: u32) -> Result<Self>;
  pub fn recreate_swapchain(&mut self, width: u32, height: u32) -> Result<()>;
  pub fn acquire_next_image(&self, semaphore: &Semaphore) -> Result<AcquireStatus>;
  pub fn submit(&self, wait: &Semaphore, command_buffer: &CommandBuffer,
                signal: &Semaphore, fence: &Fence) -> Result<()>;
  pub fn present(&self, wait: &Semaphore, image_index: u32) -> Result<PresentStatus>;
  pub fn present_clear(&self, color: [f32; 4]) -> Result<()>;
  pub fn wait_idle(&self) -> Result<()>;
  // accessors: gpu_arc(), gpu(), device_clone(), swapchain(),
  // swapchain_format(), hdr(), swapchain_color_space(), swapchain_extent(),
  // swapchain_view(index), swapchain_image(index), depth_view(),
  // image_count(), frame_count(), gpu_name(),
  // command_buffer(frame), image_available(frame), render_finished(frame),
  // in_flight_fence(frame)
}
```

Notable behaviour:

- **Vulkan 1.3 requirement** (`select_physical_device`): devices with `api_version < 1.3` are skipped. **Device scoring**: every usable device is scored as `type_rank * 1_000_000 + device_local_MB`, where discrete > integrated > virtual > CPU. Enumeration order is arbitrary, and the first-enumerated iGPU previously won over the dGPU.
- **Instance extensions**: surface extensions (via `ash-window`), `VK_EXT_debug_utils` when available, and `VK_EXT_swapchain_colorspace` when available — without it the surface never advertises HDR10 colour spaces.
- **Device features/extensions**: `VK_KHR_swapchain`, plus `VK_EXT_hdr_metadata` when supported. `VK_EXT_shader_draw_parameters` is enabled, and the `PhysicalDeviceVulkan13Features` enable `dynamic_rendering` (no render passes) and `synchronization2` (barrier2 API).
- **Format selection** (`create_swapchain`): with `CONCORDIA_HDR` set, prefers `A2B10G10R10_UNORM_PACK32` + `HDR10_ST2084_EXT`, then `A2R10G10B10`, then falls back to sRGB; without it, `B8G8R8A8_SRGB`/`R8G8B8A8_SRGB`/first-available. FIFO present mode, `min_image_count + 1`.
- **HDR metadata**: after every (re)creation of an HDR swapchain, Rec. 2020 primaries, D65 white point, max luminance 1000 cd/m², MinLum 0.005, MaxCLL 1000, MaxFALL 400 are sent via `vkSetHdrMetadataEXT` (`apply_hdr_metadata`).
- **Layout discipline**: with render passes gone, layout transitions are the frame loop's job. Swapchain images go `UNDEFINED → COLOR_ATTACHMENT → PRESENT_SRC` around the composite; offscreen colour targets are tracked by the engine between `COLOR_ATTACHMENT` and `SHADER_READ_ONLY`; depth buffers are transitioned `UNDEFINED → DEPTH_ATTACHMENT` per frame (contents discarded, they are cleared); shadow atlases toggle `DEPTH_READ_ONLY ↔ DEPTH_ATTACHMENT` via an engine-side state flag. `present_clear` performs the same dance for its one clear frame.
- `Drop` waits idle and destroys swapchain → commands/sync → surface → debug messenger → device/instance, in that order.

### `Gpu` and resources (`gpu.rs`)

```rust
pub enum MemoryKind { GpuOnly, CpuToGpu, GpuToCpu }

/// Safe owner of the logical device, its queue and the gpu-allocator.
pub struct Gpu { /* device, queue, allocator: Mutex<Option<Allocator>>, upload_pool */ }

impl Gpu {
  pub fn create_buffer(&self, size, usage, kind, name) -> Result<Buffer>;
  pub fn create_buffer_init(&self, data: &[u8], usage, name) -> Result<Buffer>; // staging upload
  pub fn create_image(&self, desc: &ImageDesc) -> Result<Image>;
  pub fn create_image_view(&self, desc: &ImageViewDesc) -> Result<ImageView>;
  pub fn create_sampler(&self, desc: &SamplerDesc) -> Result<Sampler>;
  pub fn copy_buffer(&self, src, dst, size) -> Result<()>;
  pub fn copy_buffer_to_image_ext(&self, buffer, image, w, h, layers,
                                  mip_level, bytes_per_pixel, base_offset) -> Result<()>;
  pub fn transition_image_layout(&self, image, old, new, layers, mips) -> Result<()>;
  pub fn generate_mipmaps(&self, image, w, h, mip_levels, layers) -> Result<()>;
  pub fn wait_idle(&self) -> Result<()>;
  pub fn queue_wait_idle(&self) -> Result<()>;
}
```

- `Gpu` is created as `Arc` via `Arc::new_cyclic`; every resource wrapper holds an `Arc<Gpu>` (a `Weak` self-ref is stored on `Gpu`), so allocations are always released before the device.
- Memory comes from `gpu-allocator` (`AllocationScheme::GpuAllocatorManaged`); `Buffer::write` writes into the host-visible mapped slice.
- `ImageDesc` builder: `.layers(n)`, `.cube()` (sets `CUBE_COMPATIBLE`, 6 layers), `.mip_levels(n)`.

### Command buffer submission pattern (`with_upload_commands`)

All one-shot GPU work (uploads, barriers, blits) follows a single pattern in `gpu.rs:294-330`:

```rust
fn with_upload_commands<F>(&self, record: F) -> Result<()>
where F: FnOnce(vk::CommandBuffer) -> Result<()>
```

It allocates one primary command buffer from a transient `upload_pool`, begins it with `ONE_TIME_SUBMIT`, runs the recording closure, submits to the graphics queue with a null fence, then **`queue_wait_idle`** — a synchronous, simple submission model used only during asset loading, never on the render path. Every public helper (`copy_buffer`, `copy_buffer_to_image[_ext]`, `transition_image_layout`, `generate_mipmaps`) is built on it. `generate_mipmaps` requires linear blit support and pipelines one barrier per mip level down to `1×1`.

### `CommandBuffer` (`command.rs`)

A safe recording wrapper (`reset`, `begin`/`end`, `begin_rendering` / `end_rendering` (dynamic rendering: colour view + clear, optional depth view + clear, extent), `image_barrier2` / `image_barrier2_layers` (synchronization2), `set_viewport`/`set_scissor`, `bind_pipeline`, `bind_descriptor_sets`, `push_constants`, `bind_vertex_buffer`/`bind_index_buffer`, `draw`/`draw_indexed`). Index buffers use `UINT32`. `SyncObjects` holds per-frame `image_available` / `render_finished` semaphores and a signaled in-flight fence.

### Descriptors (`descriptor.rs`)

```rust
pub struct DescriptorBinding { pub binding, pub ty, pub count, pub stages }
pub struct DescriptorSetLayout { /* raw */ }
pub struct DescriptorPool { /* raw */ }   // allocate(&Arc<Self>, &layout) -> DescriptorSet
pub struct DescriptorSet { /* raw, _pool keeps pool alive */ }
```

`DescriptorSet` supports `write_buffer(binding, buffer, offset, range)` (UNIFORM_BUFFER) and `write_image(binding, view, sampler)` (COMBINED_IMAGE_SAMPLER with `SHADER_READ_ONLY_OPTIMAL` layout). Sets are freed implicitly with their pool.

### Pipelines (`pipeline.rs`)

```rust
pub struct PipelineConfig<'a> {
  pub vertex_spirv: &'a [u8],
  pub fragment_spirv: &'a [u8],
  pub vertex_layout: &'a VertexLayout,
  pub descriptor_set_layouts: &'a [&'a DescriptorSetLayout],
  pub push_constant_size: u32,
  pub color_formats: &'a [vk::Format],   // dynamic-rendering attachment formats
  pub depth_format: Option<vk::Format>,
  pub depth_test: bool,
  pub depth_write: bool,
  pub depth_compare: vk::CompareOp,
  pub cull_mode: vk::CullModeFlags,
  /// Enable straight-alpha blending for transparent materials.
  pub blend: bool,
}
```

Graphics pipelines are triangle-list, fill mode, CCW front face, dynamic viewport/scissor, 1× multisampling. Pipelines are created against attachment **formats** (`PipelineRenderingCreateInfo`), not render passes. Blending is **premultiplied alpha** (`src = ONE`, `dst = ONE_MINUS_SRC_ALPHA`). Push constants (when `push_constant_size > 0`) span both vertex and fragment stages. SPIR-V bytes are validated (4-byte aligned, non-empty) and converted little-endian into `u32` words.

### `RenderTarget` and `ShadowTarget` (`target.rs`)

```rust
pub struct RenderTarget { /* color image+view, optional depth image+view, extent, format */ }

impl RenderTarget {
  pub fn new(gpu, width, height, format, depth_format: Option<vk::Format>) -> Result<Self>;
  /// Recreate the attachments if the requested size differs.
  pub fn resize(&mut self, width, height) -> Result<()>;
  pub fn color_view(&self) -> &ImageView;
  pub fn depth_view(&self) -> Option<&ImageView>;
  pub fn extent(&self) -> vk::Extent2D;
  pub fn format(&self) -> vk::Format;
}
```

The colour attachment is created with `COLOR_ATTACHMENT | SAMPLED` usage so the composite pass can sample it. With dynamic rendering there are no render passes to keep alive across resizes — only the attachments are recreated, and pipelines (format-based) stay valid.

`ShadowTarget` is a layered `D32_SFLOAT` depth image (`DEPTH_STENCIL_ATTACHMENT | SAMPLED`) with one per-layer 2D view (`layer_view(layer)`) bound to `vkCmdBeginRendering`, a `sampled_view()` 2D-array view over all layers for sampling, and an optional `cube_view(base_layer)`.

## Unsafe isolation

- Every `unsafe` block is confined to this crate and is a direct Vulkan call or pointer conversion; the public API is safe RAII (`Drop` impls destroy handles in the right order).
- Third-party unsafe (ash, ash-window, egui-ash-renderer, gpu-allocator) is also funneled behind these wrappers, so engine code outside `machina` never sees a raw pointer.

## Interactions

- `lumen` builds pipelines against `Context` and this crate's descriptor layouts.
- `memoria` uses `Gpu` for every texture/mesh upload and `with_upload_commands` indirectly for mips and layout transitions.
- `nucleus` owns the `Context`, drives acquire → record → submit → present with the per-frame `CommandBuffer` and `SyncObjects`, and creates the scene/composite `RenderTarget`s.
