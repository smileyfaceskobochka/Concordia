//! `machina` — a deliberately thin, safe facade over Vulkan.
//!
//! This is the **only** crate in the workspace allowed to contain `unsafe`.
//! Everything above it works with the safe handle types re-exported here:
//! [`Context`], [`Gpu`], [`Buffer`], [`Image`], [`Pipeline`], [`CommandBuffer`]
//! and friends.
//!
//! The wrapper intentionally stays close to the original C++ `Render::Context`
//! and `Memoria::Allocator` design rather than hiding Vulkan behind an
//! opinionated render graph.

mod command;
mod context;
mod descriptor;
mod gpu;
mod pipeline;
mod query;
mod target;

pub use ash::vk;
pub use command::{AcquireStatus, CommandBuffer, CommandPool, Fence, Semaphore, SyncObjects};
pub use context::{Context, HDR_PEAK_NITS, HDR10_COLOR_SPACE, PresentStatus};
pub use descriptor::{DescriptorBinding, DescriptorPool, DescriptorSet, DescriptorSetLayout};
pub use gpu::{
  Buffer, Gpu, Image, ImageDesc, ImageView, ImageViewDesc, MemoryKind, Sampler, SamplerDesc,
  TextureUploadDesc,
};
pub use pipeline::{Pipeline, PipelineConfig, VertexLayout};
pub use query::QueryPool;
pub use target::{RenderTarget, ShadowTarget};

/// Wait forever.
pub const TIMEOUT: u64 = u64::MAX;
