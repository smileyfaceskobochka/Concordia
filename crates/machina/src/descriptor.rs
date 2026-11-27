use std::sync::Arc;

use anyhow::{Context as _, Result};
use ash::vk;

use crate::{Buffer, Gpu, ImageView, Sampler};

/// One binding in a descriptor set layout.
#[derive(Clone, Copy, Debug)]
pub struct DescriptorBinding {
  pub binding: u32,
  pub ty: vk::DescriptorType,
  pub count: u32,
  pub stages: vk::ShaderStageFlags,
}

impl DescriptorBinding {
  pub fn new(binding: u32, ty: vk::DescriptorType, stages: vk::ShaderStageFlags) -> Self {
    Self {
      binding,
      ty,
      count: 1,
      stages,
    }
  }
}

/// A descriptor set layout.
pub struct DescriptorSetLayout {
  gpu: Arc<Gpu>,
  raw: vk::DescriptorSetLayout,
}

impl DescriptorSetLayout {
  pub fn new(gpu: Arc<Gpu>, bindings: &[DescriptorBinding]) -> Result<Self> {
    let raw_bindings: Vec<vk::DescriptorSetLayoutBinding> = bindings
      .iter()
      .map(|b| {
        vk::DescriptorSetLayoutBinding::default()
          .binding(b.binding)
          .descriptor_type(b.ty)
          .descriptor_count(b.count)
          .stage_flags(b.stages)
      })
      .collect();

    let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&raw_bindings);
    let raw = unsafe { gpu.device().create_descriptor_set_layout(&info, None) }
      .context("failed to create descriptor set layout")?;
    Ok(Self { gpu, raw })
  }

  pub fn raw(&self) -> vk::DescriptorSetLayout {
    self.raw
  }
}

impl Drop for DescriptorSetLayout {
  fn drop(&mut self) {
    unsafe {
      self
        .gpu
        .device()
        .destroy_descriptor_set_layout(self.raw, None)
    };
  }
}

/// A descriptor pool.
pub struct DescriptorPool {
  gpu: Arc<Gpu>,
  raw: vk::DescriptorPool,
}

impl DescriptorPool {
  pub fn new(gpu: Arc<Gpu>, sizes: &[(vk::DescriptorType, u32)], max_sets: u32) -> Result<Self> {
    let pool_sizes: Vec<vk::DescriptorPoolSize> = sizes
      .iter()
      .map(|(ty, count)| {
        vk::DescriptorPoolSize::default()
          .ty(*ty)
          .descriptor_count(*count)
      })
      .collect();

    let info = vk::DescriptorPoolCreateInfo::default()
      .pool_sizes(&pool_sizes)
      .max_sets(max_sets);
    let raw = unsafe { gpu.device().create_descriptor_pool(&info, None) }
      .context("failed to create descriptor pool")?;
    Ok(Self { gpu, raw })
  }

  pub fn allocate(self: &Arc<Self>, layout: &DescriptorSetLayout) -> Result<DescriptorSet> {
    let layouts = [layout.raw()];
    let info = vk::DescriptorSetAllocateInfo::default()
      .descriptor_pool(self.raw)
      .set_layouts(&layouts);
    let raw = unsafe { self.gpu.device().allocate_descriptor_sets(&info) }
      .context("failed to allocate descriptor set")?[0];

    Ok(DescriptorSet {
      gpu: self.gpu.clone(),
      raw,
      _pool: self.clone(),
    })
  }
}

impl Drop for DescriptorPool {
  fn drop(&mut self) {
    unsafe { self.gpu.device().destroy_descriptor_pool(self.raw, None) };
  }
}

/// An allocated descriptor set.
pub struct DescriptorSet {
  gpu: Arc<Gpu>,
  raw: vk::DescriptorSet,
  /// Keeps the pool alive; the set is freed with the pool.
  _pool: Arc<DescriptorPool>,
}

impl DescriptorSet {
  pub fn raw(&self) -> vk::DescriptorSet {
    self.raw
  }

  pub fn write_buffer(&self, binding: u32, buffer: &Buffer, offset: u64, range: u64) {
    self.write_buffer_as(
      binding,
      buffer,
      offset,
      range,
      vk::DescriptorType::UNIFORM_BUFFER,
    );
  }

  /// Bind a whole buffer as a read/write-or-read-only storage resource.
  pub fn write_storage(&self, binding: u32, buffer: &Buffer, range: u64) {
    self.write_buffer_as(
      binding,
      buffer,
      0,
      range,
      vk::DescriptorType::STORAGE_BUFFER,
    );
  }

  fn write_buffer_as(
    &self,
    binding: u32,
    buffer: &Buffer,
    offset: u64,
    range: u64,
    ty: vk::DescriptorType,
  ) {
    let info = vk::DescriptorBufferInfo::default()
      .buffer(buffer.raw())
      .offset(offset)
      .range(range);
    let write = vk::WriteDescriptorSet::default()
      .dst_set(self.raw)
      .dst_binding(binding)
      .descriptor_type(ty)
      .buffer_info(std::slice::from_ref(&info));
    unsafe {
      self
        .gpu
        .device()
        .update_descriptor_sets(std::slice::from_ref(&write), &[]);
    }
  }

  pub fn write_image(&self, binding: u32, view: &ImageView, sampler: &Sampler) {
    let info = vk::DescriptorImageInfo::default()
      .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
      .image_view(view.raw())
      .sampler(sampler.raw());
    let write = vk::WriteDescriptorSet::default()
      .dst_set(self.raw)
      .dst_binding(binding)
      .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
      .image_info(std::slice::from_ref(&info));
    unsafe {
      self
        .gpu
        .device()
        .update_descriptor_sets(std::slice::from_ref(&write), &[]);
    }
  }

  /// Write one entry of a descriptor array (the bindless heap).
  pub fn write_image_at(
    &self,
    binding: u32,
    array_element: u32,
    view: &ImageView,
    sampler: &Sampler,
  ) {
    let info = vk::DescriptorImageInfo::default()
      .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
      .image_view(view.raw())
      .sampler(sampler.raw());
    let write = vk::WriteDescriptorSet::default()
      .dst_set(self.raw)
      .dst_binding(binding)
      .dst_array_element(array_element)
      .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
      .image_info(std::slice::from_ref(&info));
    unsafe {
      self
        .gpu
        .device()
        .update_descriptor_sets(std::slice::from_ref(&write), &[]);
    }
  }

  /// Fill `count` entries of a descriptor array with one texture — used to
  /// initialise the whole bindless heap with a default so every slot is
  /// valid even before a material claims its indices.
  pub fn fill_images(&self, binding: u32, count: u32, view: &ImageView, sampler: &Sampler) {
    let infos: Vec<vk::DescriptorImageInfo> = (0..count)
      .map(|_| {
        vk::DescriptorImageInfo::default()
          .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
          .image_view(view.raw())
          .sampler(sampler.raw())
      })
      .collect();
    let write = vk::WriteDescriptorSet::default()
      .dst_set(self.raw)
      .dst_binding(binding)
      .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
      .image_info(&infos);
    unsafe {
      self
        .gpu
        .device()
        .update_descriptor_sets(std::slice::from_ref(&write), &[]);
    }
  }
}
