//! Native HDR image-based lighting.
//!
//! The HDRI is kept as an equirectangular RGBA16F texture and sampled directly
//! by the shaders.  There is no cubemap bake: the skybox reads mip 0 at full
//! resolution, specular IBL reads a roughness-selected mip level, and the
//! diffuse term comes from nine spherical-harmonic coefficients computed on the
//! CPU.  Only the tiny split-sum BRDF LUT is precomputed.

use std::path::Path;
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use basis::Vec3;
use half::f16;
use machina::{
  Gpu, ImageDesc, ImageViewDesc, MemoryKind, Sampler, SamplerDesc, TextureUploadDesc, vk,
};

use crate::TextureAsset;

const TAU: f32 = std::f32::consts::TAU;
const PI: f32 = std::f32::consts::PI;

const HDR_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

/// Specular roughness maps to this mip of the equirect HDRI.  The source is
/// 4096x2048, so mip 8 is 16x8 — broad enough for roughness 1 without turning
/// into a single average texel.
const ENV_MAX_LOD: f32 = 8.0;

/// Preserve ordinary daylight variation while keeping the solar disk from
/// dominating raw environment mips and their diffuse SH projection.
const HDR_HIGHLIGHT_KNEE: f32 = 8.0;
const HDR_HIGHLIGHT_ROLLOFF: f32 = 8.0;

const BRDF_SIZE: u32 = 128;
const BRDF_SAMPLES: u32 = 512;

/// SH9 only captures spherical frequencies up to l = 2, so projecting a
/// 256x128 downsample of the HDRI yields the same coefficients as projecting
/// every one of the 8.4M source pixels.
const SH_TARGET_WIDTH: u32 = 256;
const SH_TARGET_HEIGHT: u32 = 128;

/// Split-sum BRDF LUT cache, relative to the assets directory.  The LUT is a
/// mathematical constant — it depends on neither the HDRI nor the scene — so
/// it is baked once and reused on every launch.
const BRDF_CACHE: &str = "cache/brdf_lut_128_rgba16f.bin";

/// Baked environment maps and coefficients used by the PBR shaders.
pub struct Environment {
  /// Native equirectangular radiance texture, RGBA16F with a full mip chain.
  pub hdr: Rc<TextureAsset>,
  /// Split-sum BRDF integration LUT (`x` = scale, `y` = bias).
  pub brdf_lut: Rc<TextureAsset>,
  /// Nine irradiance SH coefficients, already convoluted with the clamped
  /// cosine lobe and divided by π so the shader can do `albedo * sh(N)`.
  pub irradiance_sh: [[f32; 4]; 9],
  sampler: Sampler,
  lut_sampler: Sampler,
}

impl Environment {
  pub fn load(gpu: &Gpu, path: impl AsRef<Path>) -> Result<Self> {
    let path = path.as_ref();
    let image = image::open(path)
      .with_context(|| format!("failed to decode HDRI {}", path.display()))?
      .to_rgb32f();
    let (width, height) = image.dimensions();
    let source = HdrSource {
      pixels: image.as_raw(),
      width,
      height,
    };

    // Project a small downsample instead of the full 4K image: SH9 cannot
    // represent anything above l = 2, so the extra pixels are wasted work.
    let sh_pixels = downsample_hdr(&source, SH_TARGET_WIDTH, SH_TARGET_HEIGHT);
    let sh_source = HdrSource {
      pixels: &sh_pixels,
      width: SH_TARGET_WIDTH,
      height: SH_TARGET_HEIGHT,
    };
    let irradiance_sh = compute_irradiance_sh(&sh_source);
    let hdr = upload_hdr(gpu, &source)?;

    let brdf_lut = load_or_bake_brdf_lut(gpu)?;

    let sampler = gpu.create_sampler(&SamplerDesc {
      mag_filter: vk::Filter::LINEAR,
      min_filter: vk::Filter::LINEAR,
      // Equirect textures wrap horizontally; vertical coordinates stay in
      // [0, 1], so repeat is harmless at the poles.
      address_mode: vk::SamplerAddressMode::REPEAT,
      anisotropy_enable: false,
      max_anisotropy: 1.0,
      max_lod: vk::LOD_CLAMP_NONE,
    })?;
    let lut_sampler = gpu.create_sampler(&SamplerDesc {
      mag_filter: vk::Filter::LINEAR,
      min_filter: vk::Filter::LINEAR,
      address_mode: vk::SamplerAddressMode::CLAMP_TO_EDGE,
      anisotropy_enable: false,
      max_anisotropy: 1.0,
      max_lod: vk::LOD_CLAMP_NONE,
    })?;

    Ok(Self {
      hdr,
      brdf_lut,
      irradiance_sh,
      sampler,
      lut_sampler,
    })
  }

  pub fn sampler(&self) -> &Sampler {
    &self.sampler
  }

  pub fn lut_sampler(&self) -> &Sampler {
    &self.lut_sampler
  }

  /// Mip level the shaders should use for a given roughness.
  pub fn max_lod() -> f32 {
    ENV_MAX_LOD
  }
}

/// Immutable view over the decoded equirectangular radiance image.
struct HdrSource<'a> {
  pixels: &'a [f32],
  width: u32,
  height: u32,
}

/// Sanitize and compress an HDR channel before projection or f16 conversion.
/// Non-finite samples are discarded; positive infinity must not become a
/// maximum-half-float hotspot. A soft knee limits the solar peak while leaving
/// ordinary environment radiance unchanged.
#[inline]
fn sanitize_hdr_channel(value: f32) -> f32 {
  if !value.is_finite() || value <= 0.0 {
    return 0.0;
  }

  let value = value.min(f16::MAX.to_f32());
  if value <= HDR_HIGHLIGHT_KNEE {
    value
  } else {
    HDR_HIGHLIGHT_KNEE
      + HDR_HIGHLIGHT_ROLLOFF * (value - HDR_HIGHLIGHT_KNEE)
        / (value - HDR_HIGHLIGHT_KNEE + HDR_HIGHLIGHT_ROLLOFF)
  }
}

/// Project the HDRI onto nine real spherical-harmonic bands and convolve them
/// with the clamped cosine kernel.
fn compute_irradiance_sh(source: &HdrSource<'_>) -> [[f32; 4]; 9] {
  if source.width == 0 || source.height == 0 {
    return [[0.0; 4]; 9];
  }

  let width = source.width as f32;
  let height = source.height as f32;
  let texel_solid_angle = (TAU / width) * (PI / height);
  let threads = thread_count(source.height as usize);
  let rows_per_chunk = (source.height as usize).div_ceil(threads);

  let partials: Vec<[[f32; 3]; 9]> = std::thread::scope(|scope| {
    let handles: Vec<_> = (0..threads)
      .map(|thread| {
        let start = (thread * rows_per_chunk).min(source.height as usize);
        let end = ((thread + 1) * rows_per_chunk).min(source.height as usize);
        scope.spawn(move || {
          let mut sum = [[0.0f32; 3]; 9];
          for y in start..end {
            let theta = (y as f32 + 0.5) / height * PI;
            let sin_theta = theta.sin();
            let cos_theta = theta.cos();
            let weight = texel_solid_angle * sin_theta;

            for x in 0..source.width as usize {
              let phi = ((x as f32 + 0.5) / width - 0.5) * TAU;
              let direction = Vec3::new(sin_theta * phi.cos(), cos_theta, sin_theta * phi.sin());
              let basis = sh_basis(direction);
              let offset = (y * source.width as usize + x) * 3;
              let color = [
                sanitize_hdr_channel(source.pixels[offset]),
                sanitize_hdr_channel(source.pixels[offset + 1]),
                sanitize_hdr_channel(source.pixels[offset + 2]),
              ];

              for (band, value) in basis.iter().enumerate() {
                let scale = value * weight;
                sum[band][0] += color[0] * scale;
                sum[band][1] += color[1] * scale;
                sum[band][2] += color[2] * scale;
              }
            }
          }
          sum
        })
      })
      .collect();

    handles
      .into_iter()
      .map(|handle| handle.join().expect("SH worker panicked"))
      .collect()
  });

  let mut bands = [[0.0f32; 3]; 9];
  for partial in partials {
    for (band, value) in bands.iter_mut().enumerate() {
      value[0] += partial[band][0];
      value[1] += partial[band][1];
      value[2] += partial[band][2];
    }
  }

  // Clamped-cosine convolution factors for l = 0, 1, 2, divided by π so the
  // shader can evaluate `albedo * coefficient * Y(n)` directly.
  let convolution = [
    PI,
    2.0 * PI / 3.0,
    2.0 * PI / 3.0,
    2.0 * PI / 3.0,
    PI / 4.0,
    PI / 4.0,
    PI / 4.0,
    PI / 4.0,
    PI / 4.0,
  ];

  let mut result = [[0.0f32; 4]; 9];
  for (band, value) in bands.iter().enumerate() {
    let scale = convolution[band] / PI;
    result[band] = [value[0] * scale, value[1] * scale, value[2] * scale, 0.0];
  }
  result
}

fn sh_basis(direction: Vec3) -> [f32; 9] {
  let x = direction.x;
  let y = direction.y;
  let z = direction.z;
  [
    0.282_095,
    0.488_603 * y,
    0.488_603 * z,
    0.488_603 * x,
    1.092_548 * x * y,
    1.092_548 * y * z,
    0.315_392 * (3.0 * z * z - 1.0),
    1.092_548 * x * z,
    0.546_274 * (x * x - y * y),
  ]
}

/// Split-sum BRDF integration (Karis, "Physically Based Shading on Mobile").
fn integrate_brdf(x: u32, y: u32, size: u32, samples: u32) -> [f32; 4] {
  let n_dot_v = ((x as f32 + 0.5) / size as f32).clamp(1e-3, 1.0);
  let roughness = ((y as f32 + 0.5) / size as f32).clamp(1e-3, 1.0);
  let view = Vec3::new((1.0 - n_dot_v * n_dot_v).max(0.0).sqrt(), 0.0, n_dot_v);

  let mut scale = 0.0;
  let mut bias = 0.0;

  for index in 0..samples {
    let xi = hammersley(index, samples);
    let half = importance_sample_ggx(xi, Vec3::Z, roughness * roughness);
    let light = safe_normalize(2.0 * view.dot(half) * half - view);
    let n_dot_l = light.z.max(0.0);
    if n_dot_l <= 0.0 {
      continue;
    }

    let n_dot_h = half.z.max(0.0);
    let v_dot_h = view.dot(half).max(0.0);
    let k = roughness * roughness / 2.0;
    let geometry = (n_dot_v / (n_dot_v * (1.0 - k) + k)) * (n_dot_l / (n_dot_l * (1.0 - k) + k));
    let visibility = geometry * v_dot_h / (n_dot_h * n_dot_v).max(1e-4);
    let fresnel = (1.0 - v_dot_h).powi(5);

    scale += (1.0 - fresnel) * visibility;
    bias += fresnel * visibility;
  }

  let samples = samples as f32;
  [scale / samples, bias / samples, 0.0, 1.0]
}

fn hammersley(index: u32, count: u32) -> [f32; 2] {
  [(index as f32 + 0.5) / count as f32, radical_inverse(index)]
}

fn radical_inverse(mut bits: u32) -> f32 {
  bits = bits.reverse_bits();
  bits as f32 * 2.328_306_4e-10
}

fn importance_sample_ggx(xi: [f32; 2], normal: Vec3, alpha: f32) -> Vec3 {
  let phi = TAU * xi[0];
  let cos_theta = ((1.0 - xi[1]) / (1.0 + (alpha * alpha - 1.0) * xi[1]))
    .max(0.0)
    .sqrt();
  let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
  let local = Vec3::new(phi.cos() * sin_theta, phi.sin() * sin_theta, cos_theta);
  tangent_to_world(local, normal)
}

fn safe_normalize(value: Vec3) -> Vec3 {
  let length_squared = value.length_squared();
  if length_squared <= 1e-20 {
    Vec3::ZERO
  } else {
    value / length_squared.sqrt()
  }
}

fn tangent_basis(normal: Vec3) -> (Vec3, Vec3) {
  let up = if normal.y.abs() < 0.999 {
    Vec3::Y
  } else {
    Vec3::X
  };
  let tangent = safe_normalize(up.cross(normal));
  let bitangent = normal.cross(tangent);
  (tangent, bitangent)
}

fn tangent_to_world(local: Vec3, normal: Vec3) -> Vec3 {
  let (tangent, bitangent) = tangent_basis(normal);
  tangent * local.x + bitangent * local.y + normal * local.z
}

fn thread_count(count: usize) -> usize {
  std::thread::available_parallelism()
    .map_or(4, |value| value.get())
    .clamp(1, 32)
    .min(count.max(1))
}

/// Run `fill` over `0..count` across the available cores while preserving order.
fn parallel_collect<T, F>(count: usize, fill: F) -> Vec<T>
where
  T: Send,
  F: Fn(usize) -> T + Sync,
{
  if count == 0 {
    return Vec::new();
  }

  let threads = thread_count(count);
  let chunk = count.div_ceil(threads);

  std::thread::scope(|scope| {
    let handles: Vec<_> = (0..threads)
      .map(|thread| {
        let start = (thread * chunk).min(count);
        let end = ((thread + 1) * chunk).min(count);
        let fill = &fill;
        scope.spawn(move || (start..end).map(fill).collect::<Vec<T>>())
      })
      .collect();

    let mut out = Vec::with_capacity(count);
    for handle in handles {
      out.extend(handle.join().expect("environment worker panicked"));
    }
    out
  })
}

/// Upload the equirect radiance image and let the GPU build its mip chain.
fn upload_hdr(gpu: &Gpu, source: &HdrSource<'_>) -> Result<Rc<TextureAsset>> {
  let width = source.width;
  let height = source.height;
  if width == 0 || height == 0 {
    bail!("HDRI has zero dimensions");
  }

  let expected = (width * height) as usize;
  if source.pixels.len() < expected * 3 {
    bail!(
      "HDRI needs {} floats but only {} were decoded",
      expected * 3,
      source.pixels.len()
    );
  }

  let mut desc = ImageDesc::new(
    width,
    height,
    HDR_FORMAT,
    vk::ImageUsageFlags::TRANSFER_DST
      | vk::ImageUsageFlags::TRANSFER_SRC
      | vk::ImageUsageFlags::SAMPLED,
  );
  desc.memory = MemoryKind::GpuOnly;
  desc.mip_levels = width.max(height).ilog2() + 1;

  let image = gpu.create_image(&desc)?;
  let bytes = rgba16_bytes(source);
  let mut staging = gpu.create_buffer(
    bytes.len() as u64,
    vk::BufferUsageFlags::TRANSFER_SRC,
    MemoryKind::CpuToGpu,
    "HDRI staging",
  )?;
  staging.write(&bytes)?;

  gpu.upload_texture(&TextureUploadDesc {
    buffer: &staging,
    image: &image,
    width,
    height,
    layer_count: 1,
    bytes_per_pixel: 8,
    mip_levels: desc.mip_levels,
  })?;

  let view = gpu.create_image_view(&ImageViewDesc::new(&image))?;
  Ok(Rc::new(TextureAsset { image, view }))
}

/// Load the split-sum BRDF LUT from the asset cache, or bake and cache it.
///
/// The LUT integrates the GGX split-sum terms over the hemisphere; it depends
/// on neither the HDRI nor the scene, so recomputing 8.4M importance samples
/// on every launch is pure waste.
fn load_or_bake_brdf_lut(gpu: &Gpu) -> Result<Rc<TextureAsset>> {
  let cache = basis::asset(BRDF_CACHE);
  let expected = (BRDF_SIZE * BRDF_SIZE * 8) as usize;

  if let Ok(bytes) = std::fs::read(&cache) {
    if bytes.len() == expected {
      eprintln!("brdf lut loaded from cache ({})", cache.display());
      return upload_float_2d_bytes(gpu, BRDF_SIZE, BRDF_SIZE, &bytes);
    }
    eprintln!(
      "brdf lut cache {} has {} bytes, expected {} — rebaking",
      cache.display(),
      bytes.len(),
      expected
    );
  }

  let started = std::time::Instant::now();
  let texels = parallel_collect((BRDF_SIZE * BRDF_SIZE) as usize, |index| {
    let x = index as u32 % BRDF_SIZE;
    let y = index as u32 / BRDF_SIZE;
    integrate_brdf(x, y, BRDF_SIZE, BRDF_SAMPLES)
  });
  let bytes = half_bytes(&texels);
  eprintln!("brdf lut baked in {:.2?}", started.elapsed());

  // Cache writes are best effort: a read-only assets directory must not fail
  // the launch, the LUT is simply recomputed next time.
  if let Some(parent) = cache.parent()
    && let Err(error) = std::fs::create_dir_all(parent)
  {
    eprintln!("brdf lut cache dir not writable: {error}");
  }
  if let Err(error) = std::fs::write(&cache, &bytes) {
    eprintln!("brdf lut cache write failed: {error}");
  }

  upload_float_2d_bytes(gpu, BRDF_SIZE, BRDF_SIZE, &bytes)
}

fn upload_float_2d_bytes(
  gpu: &Gpu,
  width: u32,
  height: u32,
  bytes: &[u8],
) -> Result<Rc<TextureAsset>> {
  let expected_bytes = (width * height * 8) as usize;
  if bytes.len() != expected_bytes {
    bail!(
      "environment 2D texture needs {expected_bytes} bytes but got {}",
      bytes.len()
    );
  }

  let mut desc = ImageDesc::new(
    width,
    height,
    HDR_FORMAT,
    vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
  );
  desc.memory = MemoryKind::GpuOnly;
  let image = gpu.create_image(&desc)?;

  let mut staging = gpu.create_buffer(
    expected_bytes as u64,
    vk::BufferUsageFlags::TRANSFER_SRC,
    MemoryKind::CpuToGpu,
    "environment LUT staging",
  )?;
  staging.write(bytes)?;

  gpu.upload_texture(&TextureUploadDesc {
    buffer: &staging,
    image: &image,
    width,
    height,
    layer_count: 1,
    bytes_per_pixel: 8,
    mip_levels: 1,
  })?;

  let view = gpu.create_image_view(&ImageViewDesc::new(&image))?;
  Ok(Rc::new(TextureAsset { image, view }))
}

/// Downsample an equirect HDRI with solid-angle weights.
///
/// Equirect texels are not equal-area: rows near the poles cover far less
/// solid angle than rows at the equator, so a naive average would over-weight
/// the poles.  Each source texel is weighted by `sin(theta)` — the same
/// weighting the SH projection itself uses — making the small map a faithful
/// low-frequency copy of the radiance distribution.
fn downsample_hdr(source: &HdrSource<'_>, out_width: u32, out_height: u32) -> Vec<f32> {
  let in_width = source.width as usize;
  let in_height = source.height as usize;
  let mut out = vec![0.0f32; (out_width * out_height * 3) as usize];
  if in_width == 0 || in_height == 0 {
    return out;
  }

  let scale_x = in_width as f32 / out_width as f32;
  let scale_y = in_height as f32 / out_height as f32;

  for out_y in 0..out_height as usize {
    let y0 = ((out_y as f32) * scale_y) as usize;
    let y1 = (((out_y + 1) as f32 * scale_y) as usize).clamp(y0 + 1, in_height);
    for out_x in 0..out_width as usize {
      let x0 = ((out_x as f32) * scale_x) as usize;
      let x1 = (((out_x + 1) as f32 * scale_x) as usize).clamp(x0 + 1, in_width);

      let mut sum = [0.0f32; 3];
      let mut weight_sum = 0.0;
      for y in y0..y1 {
        let theta = (y as f32 + 0.5) / in_height as f32 * PI;
        let weight = theta.sin();
        for x in x0..x1 {
          let offset = (y * in_width + x) * 3;
          weight_sum += weight;
          sum[0] += sanitize_hdr_channel(source.pixels[offset]) * weight;
          sum[1] += sanitize_hdr_channel(source.pixels[offset + 1]) * weight;
          sum[2] += sanitize_hdr_channel(source.pixels[offset + 2]) * weight;
        }
      }

      if weight_sum > 0.0 {
        let offset = (out_y * out_width as usize + out_x) * 3;
        out[offset] = sum[0] / weight_sum;
        out[offset + 1] = sum[1] / weight_sum;
        out[offset + 2] = sum[2] / weight_sum;
      }
    }
  }
  out
}

/// Convert RGB f32 radiance to RGBA16F bytes, parallelised over row chunks.
///
/// A 4K HDRI is 8.4M pixels — 33.5M software `f32` → `f16` conversions — so
/// this used to be the single most expensive CPU pass of the launch; chunking
/// it across cores keeps it off the critical path.
fn rgba16_bytes(source: &HdrSource<'_>) -> Vec<u8> {
  let width = source.width as usize;
  let height = source.height as usize;
  let pixel_count = width * height;
  if pixel_count == 0 {
    return Vec::new();
  }

  let threads = thread_count(height);
  let rows = height.div_ceil(threads);

  std::thread::scope(|scope| {
    let handles: Vec<_> = (0..threads)
      .map(|thread| {
        let start = (thread * rows).min(height);
        let end = ((thread + 1) * rows).min(height);
        scope.spawn(move || {
          let mut bytes = Vec::with_capacity((end - start) * width * 8);
          for y in start..end {
            for x in 0..width {
              let offset = (y * width + x) * 3;
              let pixel = &source.pixels[offset..offset + 3];
              for channel in [
                sanitize_hdr_channel(pixel[0]),
                sanitize_hdr_channel(pixel[1]),
                sanitize_hdr_channel(pixel[2]),
                1.0,
              ] {
                bytes.extend_from_slice(&f16::from_f32(channel).to_le_bytes());
              }
            }
          }
          bytes
        })
      })
      .collect();

    let mut out = Vec::with_capacity(pixel_count * 8);
    for handle in handles {
      out.extend(handle.join().expect("f16 worker panicked"));
    }
    out
  })
}

fn half_bytes(texels: &[[f32; 4]]) -> Vec<u8> {
  let mut bytes = Vec::with_capacity(texels.len() * 8);
  for texel in texels {
    for channel in texel {
      bytes.extend_from_slice(&f16::from_f32(*channel).to_le_bytes());
    }
  }
  bytes
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sanitize_hdr_channel_discards_non_finite_and_compresses_highlights() {
    assert_eq!(sanitize_hdr_channel(f32::NAN), 0.0);
    assert_eq!(sanitize_hdr_channel(f32::INFINITY), 0.0);
    assert_eq!(sanitize_hdr_channel(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_hdr_channel(-1e30), 0.0);
    assert_eq!(sanitize_hdr_channel(0.0), 0.0);
    assert_eq!(sanitize_hdr_channel(1.5), 1.5);
    assert_eq!(sanitize_hdr_channel(8.0), 8.0);
    assert_eq!(sanitize_hdr_channel(16.0), 12.0);
    assert!(sanitize_hdr_channel(f16::MAX.to_f32()) < 16.0);
  }

  #[test]
  fn uniform_environment_collapses_to_dc() {
    let width = 64;
    let height = 32;
    let pixels = vec![1.0f32; (width * height * 3) as usize];
    let source = HdrSource {
      pixels: &pixels,
      width,
      height,
    };

    let sh = compute_irradiance_sh(&source);

    // For a uniform environment of radiance 1, the shader evaluates
    // `irr[0] * 0.282095 = 1`, so diffuse radiance equals albedo.
    assert!((sh[0][0] - 1.0 / 0.282_095).abs() < 0.05);
    for band in 1..9 {
      assert!(sh[band][0].abs() < 0.01, "band {band} = {}", sh[band][0]);
    }
  }
}
