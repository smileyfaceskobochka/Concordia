//! Timestamp queries for per-pass GPU timing.
//!
//! A [`QueryPool`] holds `count` timestamp slots recorded inside a frame's
//! command buffer (`CommandBuffer::write_timestamp`).  Reading is a
//! synchronous CPU→GPU round trip, so it belongs at the start of the *next*
//! use of the same pool — by then the fence-waited submission that wrote the
//! slots has completed and the read returns immediately.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use ash::vk;

use crate::Gpu;

pub struct QueryPool {
  gpu: Arc<Gpu>,
  raw: vk::QueryPool,
  count: u32,
  /// Nanoseconds per timestamp tick for this device.
  period_ns: f32,
}

impl QueryPool {
  pub fn new(gpu: &Arc<Gpu>, count: u32) -> Result<Self> {
    let properties = unsafe {
      gpu
        .instance()
        .get_physical_device_properties(gpu.physical_device)
    };
    let period_ns = properties.limits.timestamp_period as f32;

    let info = vk::QueryPoolCreateInfo::default()
      .query_type(vk::QueryType::TIMESTAMP)
      .query_count(count);
    let raw = unsafe { gpu.device().create_query_pool(&info, None) }
      .context("failed to create timestamp query pool")?;
    Ok(Self {
      gpu: gpu.clone(),
      raw,
      count,
      period_ns,
    })
  }

  pub fn raw(&self) -> vk::QueryPool {
    self.raw
  }

  pub fn count(&self) -> u32 {
    self.count
  }

  /// Read every slot as milliseconds since the pool's epoch (the first slot).
  ///
  /// `WAIT_BIT` blocks until the queries resolve; only call this for slots
  /// whose recording submission has been fence-waited.
  pub fn read_ms(&self) -> Result<Vec<f32>> {
    let mut data = vec![0u64; self.count as usize];
    unsafe {
      self
        .gpu
        .device()
        .get_query_pool_results(
          self.raw,
          0,
          &mut data,
          vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
        )
        .context("failed to read timestamp query pool")?;
    }
    let ms_per_tick = self.period_ns / 1_000_000.0;
    let first = data[0] as f32;
    Ok(
      data
        .iter()
        .map(|&t| (t as f32 - first) * ms_per_tick)
        .collect(),
    )
  }
}

impl Drop for QueryPool {
  fn drop(&mut self) {
    unsafe {
      self.gpu.device().destroy_query_pool(self.raw, None);
    }
  }
}
