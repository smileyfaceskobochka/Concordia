//! `memoria` — asset loading and GPU resource ownership.
//!
//! Ports the C++ `Memoria::Allocator`, `Memoria::Texture`,
//! `Memoria::Sampler` and `Memoria::AssetManager` into one small crate.  The
//! allocator itself now lives in `machina`; this crate turns decoded image and
//! mesh data into Vulkan resources.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use basis::{EulerRot, Quat, Vec2, Vec3};
use forma::{MeshData, Vertex};
use machina::{
  Buffer, Gpu, Image, ImageDesc, ImageView, ImageViewDesc, MemoryKind, Sampler, SamplerDesc,
  TextureUploadDesc, vk,
};

mod environment;

pub use environment::Environment;

/// A fully uploaded mesh.
pub struct MeshAsset {
  pub vertex_buffer: Buffer,
  pub index_buffer: Option<Buffer>,
  pub vertex_count: u32,
  pub index_count: u32,
}

impl MeshAsset {
  fn upload(gpu: &Gpu, data: &MeshData) -> Result<Self> {
    if data.vertices.is_empty() {
      bail!("mesh has no vertices");
    }

    let vertex_buffer = gpu.create_buffer_init(
      bytemuck::cast_slice(&data.vertices),
      vk::BufferUsageFlags::VERTEX_BUFFER,
      "mesh vertices",
    )?;

    let index_buffer = if data.indices.is_empty() {
      None
    } else {
      Some(gpu.create_buffer_init(
        bytemuck::cast_slice(&data.indices),
        vk::BufferUsageFlags::INDEX_BUFFER,
        "mesh indices",
      )?)
    };

    Ok(Self {
      vertex_buffer,
      index_buffer,
      vertex_count: data.vertices.len() as u32,
      index_count: data.indices.len() as u32,
    })
  }
}

/// A texture and its default view.
pub struct TextureAsset {
  pub image: Image,
  pub view: ImageView,
}

/// How a material's alpha channel should be interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaMode {
  Opaque,
  Mask,
  Blend,
}

/// A material.  Shared between entities through `Rc<RefCell<..>>`, matching the
/// original `std::shared_ptr<Forma::Material>` behaviour.
pub struct Material {
  pub name: String,
  pub shader_name: String,
  pub albedo: Option<Rc<TextureAsset>>,
  pub normal: Option<Rc<TextureAsset>>,
  pub metallic_roughness: Option<Rc<TextureAsset>>,
  pub ao: Option<Rc<TextureAsset>>,
  pub emissive: Option<Rc<TextureAsset>>,

  pub base_color: [f32; 4],
  pub roughness: f32,
  pub metallic: f32,
  /// glTF `emissiveFactor`: multiplies the emissive texture, per channel.
  pub emissive_factor: [f32; 3],
  pub emissive_strength: f32,
  /// glTF `normalTexture.scale`: the X/Y components of a sampled tangent-space
  /// normal are multiplied by this value before normalization.
  pub normal_scale: f32,

  /// `KHR_materials_clearcoat` layer intensity and roughness.
  pub clearcoat: f32,
  pub clearcoat_roughness: f32,

  /// glTF material flags that change the render pipeline.
  pub alpha_mode: AlphaMode,
  pub alpha_cutoff: f32,
  pub double_sided: bool,
  /// `KHR_materials_transmission` factor.  Approximated with alpha blending.
  pub transmission: f32,

  /// Bindless heap slot indices for the material's five textures
  /// (albedo, normal, metallic-roughness, ao, emissive).  Assigned by the
  /// renderer at load time; the shaders index the shared heap with these.
  pub texture_heap_indices: [u32; 5],
}

impl Material {
  pub fn new(shader_name: impl Into<String>) -> Self {
    Self {
      name: String::new(),
      shader_name: shader_name.into(),
      albedo: None,
      normal: None,
      metallic_roughness: None,
      ao: None,
      emissive: None,
      base_color: [1.0, 1.0, 1.0, 1.0],
      roughness: 0.5,
      metallic: 0.0,
      emissive_factor: [0.0, 0.0, 0.0],
      emissive_strength: 1.0,
      normal_scale: 1.0,
      clearcoat: 0.0,
      clearcoat_roughness: 0.0,
      alpha_mode: AlphaMode::Opaque,
      alpha_cutoff: 0.5,
      double_sided: false,
      transmission: 0.0,
      // u32::MAX = "no bindless slots assigned yet" (the renderer fills these).
      texture_heap_indices: [u32::MAX; 5],
    }
  }

  /// A transparent material is rendered in the blended pass, after every
  /// opaque object, with depth writes disabled.
  pub fn is_transparent(&self) -> bool {
    self.alpha_mode == AlphaMode::Blend
  }
}

/// One node produced by [`AssetManager::load_gltf`].
///
/// Nodes are flattened in parent-before-child order so a scene can recreate
/// them with plain `add_entity(name, parent)` calls.
pub struct GltfNode {
  pub name: String,
  pub parent: Option<usize>,
  pub position: Vec3,
  pub rotation: Vec3,
  pub scale: Vec3,
  pub mesh: Option<Rc<MeshAsset>>,
  pub material: Option<Rc<RefCell<Material>>>,
}

/// The property an animation channel drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GltfAnimationPath {
  Translation,
  Rotation,
  Scale,
}

/// Keyframe values for an animation channel.
pub enum GltfAnimationValues {
  Translations(Vec<Vec3>),
  Rotations(Vec<Quat>),
  Scales(Vec<Vec3>),
}

/// One animation channel, still addressed by its glTF node index.
pub struct GltfAnimationChannel {
  pub node: usize,
  pub path: GltfAnimationPath,
  pub times: Vec<f32>,
  pub values: GltfAnimationValues,
  /// `true` for STEP interpolation, `false` for linear/slerp.
  pub step: bool,
}

/// A glTF animation clip.
pub struct GltfAnimation {
  pub name: String,
  pub duration: f32,
  pub channels: Vec<GltfAnimationChannel>,
}

/// The result of importing a glTF file.
pub struct GltfScene {
  pub nodes: Vec<GltfNode>,
  /// Maps a glTF document node index to its flattened [`GltfNode`] index.
  pub node_map: HashMap<usize, usize>,
  pub animations: Vec<GltfAnimation>,
}

/// Owns the sampler, the default textures and every cached asset.
pub struct AssetManager {
  gpu: Arc<Gpu>,
  sampler: Sampler,

  default_white: Rc<TextureAsset>,
  default_black: Rc<TextureAsset>,
  default_normal: Rc<TextureAsset>,
  default_brdf: Rc<TextureAsset>,

  meshes: HashMap<String, Rc<MeshAsset>>,
  textures: HashMap<String, Rc<TextureAsset>>,
}

impl AssetManager {
  pub fn new(gpu: Arc<Gpu>) -> Result<Self> {
    let sampler = gpu.create_sampler(&SamplerDesc {
      mag_filter: vk::Filter::LINEAR,
      min_filter: vk::Filter::LINEAR,
      address_mode: vk::SamplerAddressMode::REPEAT,
      anisotropy_enable: false,
      max_anisotropy: 1.0,
      max_lod: vk::LOD_CLAMP_NONE,
    })?;

    Ok(Self {
      default_white: upload_texture(&gpu, 1, 1, &[255, 255, 255, 255], true, 1, false, 1)?,
      default_black: upload_texture(&gpu, 1, 1, &[0, 0, 0, 255], true, 1, false, 1)?,
      default_normal: upload_texture(&gpu, 1, 1, &[128, 128, 255, 255], false, 1, false, 1)?,
      default_brdf: upload_texture(&gpu, 1, 1, &[255, 0, 0, 255], false, 1, false, 1)?,
      gpu,
      sampler,
      meshes: HashMap::new(),
      textures: HashMap::new(),
    })
  }

  pub fn gpu(&self) -> &Arc<Gpu> {
    &self.gpu
  }

  pub fn sampler(&self) -> &Sampler {
    &self.sampler
  }

  pub fn default_white(&self) -> Rc<TextureAsset> {
    self.default_white.clone()
  }

  pub fn default_black(&self) -> Rc<TextureAsset> {
    self.default_black.clone()
  }

  pub fn default_normal(&self) -> Rc<TextureAsset> {
    self.default_normal.clone()
  }

  pub fn default_brdf(&self) -> Rc<TextureAsset> {
    self.default_brdf.clone()
  }

  /// Upload a CPU mesh, caching it by key.
  pub fn load_mesh(&mut self, key: impl Into<String>, data: &MeshData) -> Result<Rc<MeshAsset>> {
    let key = key.into();
    if let Some(mesh) = self.meshes.get(&key) {
      return Ok(mesh.clone());
    }
    let mesh = Rc::new(MeshAsset::upload(&self.gpu, data)?);
    self.meshes.insert(key, mesh.clone());
    Ok(mesh)
  }

  /// Decode an image from disk and upload it.
  pub fn load_texture(&mut self, path: impl AsRef<Path>, srgb: bool) -> Result<Rc<TextureAsset>> {
    let path = path.as_ref();
    let key = format!("{}:{}", path.display(), srgb);
    if let Some(texture) = self.textures.get(&key) {
      return Ok(texture.clone());
    }

    let image = image::open(path)
      .with_context(|| format!("failed to decode texture {}", path.display()))?
      .to_rgba8();
    let (width, height) = image.dimensions();
    let texture = upload_texture(
      &self.gpu,
      width,
      height,
      image.as_raw(),
      srgb,
      1,
      false,
      mip_levels_for(width, height),
    )?;
    self.textures.insert(key, texture.clone());
    Ok(texture)
  }

  /// Upload already decoded RGBA8 pixels.
  pub fn load_texture_from_memory(
    &mut self,
    name: &str,
    rgba: &[u8],
    width: u32,
    height: u32,
    srgb: bool,
  ) -> Result<Rc<TextureAsset>> {
    let key = format!("{name}:{srgb}");
    if let Some(texture) = self.textures.get(&key) {
      return Ok(texture.clone());
    }
    let texture = upload_texture(&self.gpu, width, height, rgba, srgb, 1, false, 1)?;
    self.textures.insert(key, texture.clone());
    Ok(texture)
  }

  /// Load a six-face cross image and turn it into a cubemap with mipmaps.
  pub fn load_cubemap_from_cross(&mut self, path: impl AsRef<Path>) -> Result<Rc<TextureAsset>> {
    let path = path.as_ref();
    let key = format!("cross:{}", path.display());
    if let Some(texture) = self.textures.get(&key) {
      return Ok(texture.clone());
    }

    let image = image::open(path)
      .with_context(|| format!("failed to decode cross cubemap {}", path.display()))?
      .to_rgba8();
    let (width, height) = image.dimensions();
    let pixels = image.as_raw();

    let mut face = width / 4;
    if height / 3 != face {
      if width / 3 == height / 4 {
        face = width / 3;
      } else {
        bail!(
          "cross cubemap {} has invalid dimensions: {width}x{height}",
          path.display()
        );
      }
    }
    if face == 0 {
      bail!("cross cubemap {} has zero-sized faces", path.display());
    }

    let cols = width / face;
    let coords: [(u32, u32); 6] = if cols >= 4 {
      [(2, 1), (0, 1), (1, 0), (1, 2), (1, 1), (3, 1)]
    } else {
      [(2, 1), (0, 1), (1, 0), (1, 2), (1, 1), (1, 3)]
    };

    let face_bytes = (face * face * 4) as usize;
    let mut data = vec![0u8; face_bytes * 6];
    for (i, (cx, cy)) in coords.into_iter().enumerate() {
      for y in 0..face {
        let src_row = ((cy * face + y) * width + cx * face) as usize * 4;
        let src = &pixels[src_row..src_row + (face as usize * 4)];
        let dst_row = i * face_bytes + (y * face) as usize * 4;
        data[dst_row..dst_row + (face as usize * 4)].copy_from_slice(src);
      }
    }

    let mip_levels = (face as f32).log2().floor() as u32 + 1;
    let texture = upload_texture(&self.gpu, face, face, &data, true, 6, true, mip_levels)?;
    self.textures.insert(key, texture.clone());
    Ok(texture)
  }

  /// Import a glTF file into a flat node list without touching a scene.
  pub fn load_gltf(&mut self, path: impl AsRef<Path>) -> Result<GltfScene> {
    let path = path.as_ref();
    let (document, buffers, images) =
      gltf::import(path).with_context(|| format!("failed to import glTF {}", path.display()))?;

    // Textures are cached by image index, which is only unique within one
    // glTF document.  Namespacing the cache by the source path keeps the
    // helmet and refrigerator images from aliasing each other.
    let namespace = path.display().to_string();
    let mut materials = Vec::new();
    for (index, material) in document.materials().enumerate() {
      materials.push(self.build_gltf_material(&namespace, index, &material, &images)?);
    }
    let default_material = Rc::new(RefCell::new(Material::new("pbr")));

    let mut nodes = Vec::new();
    let mut node_map = HashMap::new();
    let scene = document
      .default_scene()
      .or_else(|| document.scenes().next());
    if let Some(scene) = scene {
      for node in scene.nodes() {
        self.push_gltf_node(
          node,
          None,
          &buffers,
          &materials,
          &default_material,
          &mut nodes,
          &mut node_map,
        )?;
      }
    }

    let animations = extract_animations(&document, &buffers);

    Ok(GltfScene {
      nodes,
      node_map,
      animations,
    })
  }

  #[allow(clippy::too_many_arguments)]
  fn push_gltf_node(
    &mut self,
    node: gltf::Node<'_>,
    parent: Option<usize>,
    buffers: &[gltf::buffer::Data],
    materials: &[Rc<RefCell<Material>>],
    default_material: &Rc<RefCell<Material>>,
    out: &mut Vec<GltfNode>,
    node_map: &mut HashMap<usize, usize>,
  ) -> Result<()> {
    let index = out.len();
    let (translation, rotation, scale) = node.transform().decomposed();
    let rotation = quat_to_euler(Quat::from_array(rotation));

    out.push(GltfNode {
      name: node.name().unwrap_or("GLTF_Node").to_string(),
      parent,
      position: Vec3::from_array(translation),
      rotation,
      scale: Vec3::from_array(scale),
      mesh: None,
      material: None,
    });
    node_map.insert(node.index(), index);

    if let Some(mesh) = node.mesh() {
      let primitives: Vec<_> = mesh.primitives().collect();
      for (prim_index, primitive) in primitives.iter().enumerate() {
        let data = primitive_data(primitive, buffers)?;
        let mesh_asset = Rc::new(MeshAsset::upload(&self.gpu, &data)?);

        let material = primitive
          .material()
          .index()
          .and_then(|material_index| materials.get(material_index).cloned())
          .unwrap_or_else(|| default_material.clone());

        if primitives.len() > 1 {
          out.push(GltfNode {
            name: format!("{}_{}", node.name().unwrap_or("GLTF_Primitive"), prim_index),
            parent: Some(index),
            position: Vec3::ZERO,
            rotation: Vec3::ZERO,
            scale: Vec3::ONE,
            mesh: Some(mesh_asset),
            material: Some(material),
          });
        } else {
          out[index].mesh = Some(mesh_asset);
          out[index].material = Some(material);
        }
      }
    }

    for child in node.children() {
      self.push_gltf_node(
        child,
        Some(index),
        buffers,
        materials,
        default_material,
        out,
        node_map,
      )?;
    }
    Ok(())
  }

  fn build_gltf_material(
    &mut self,
    namespace: &str,
    index: usize,
    material: &gltf::Material<'_>,
    images: &[gltf::image::Data],
  ) -> Result<Rc<RefCell<Material>>> {
    let pbr = material.pbr_metallic_roughness();

    let mut result = Material::new("pbr");
    result.name = material
      .name()
      .map(str::to_owned)
      .unwrap_or_else(|| format!("Material {index}"));
    result.base_color = pbr.base_color_factor();
    result.metallic = pbr.metallic_factor();
    result.roughness = pbr.roughness_factor();
    result.double_sided = material.double_sided();
    result.emissive_factor = material.emissive_factor();
    result.emissive_strength = material.emissive_strength().unwrap_or(1.0);
    result.normal_scale = material
      .normal_texture()
      .map(|texture| texture.scale())
      .unwrap_or(1.0);

    // The `gltf` crate does not model `KHR_materials_clearcoat`, so read its
    // two scalar factors from the raw extension value.
    if let Some(clearcoat) = material.extension_value("KHR_materials_clearcoat") {
      result.clearcoat = clearcoat
        .get("clearcoatFactor")
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0) as f32;
      result.clearcoat_roughness = clearcoat
        .get("clearcoatRoughnessFactor")
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0) as f32;
    }
    result.alpha_mode = match material.alpha_mode() {
      gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
      gltf::material::AlphaMode::Mask => {
        if let Some(cutoff) = material.alpha_cutoff() {
          result.alpha_cutoff = cutoff;
        }
        AlphaMode::Mask
      }
      gltf::material::AlphaMode::Blend => AlphaMode::Blend,
    };

    // `KHR_materials_transmission` has no equivalent in the forward renderer,
    // so glass is approximated with a partially transparent blend.  Keeping a
    // minimum alpha means the pane still catches reflections instead of
    // disappearing entirely.
    if let Some(transmission) = material.transmission() {
      result.transmission = transmission.transmission_factor();
      if result.transmission > 0.0 {
        // Transmission still uses the blended pass, but the shader keeps the
        // surface reflection at full strength (premultiplied blending).
        result.alpha_mode = AlphaMode::Blend;
      }
    }

    result.albedo = self.load_gltf_texture(
      namespace,
      pbr.base_color_texture().map(|info| info.texture()),
      images,
      true,
    )?;
    result.metallic_roughness = self.load_gltf_texture(
      namespace,
      pbr.metallic_roughness_texture().map(|info| info.texture()),
      images,
      false,
    )?;
    result.normal = self.load_gltf_texture(
      namespace,
      material.normal_texture().map(|t| t.texture()),
      images,
      false,
    )?;
    result.ao = self.load_gltf_texture(
      namespace,
      material.occlusion_texture().map(|t| t.texture()),
      images,
      false,
    )?;
    result.emissive = self.load_gltf_texture(
      namespace,
      material.emissive_texture().map(|info| info.texture()),
      images,
      true,
    )?;

    Ok(Rc::new(RefCell::new(result)))
  }

  fn load_gltf_texture(
    &mut self,
    namespace: &str,
    info: Option<gltf::Texture<'_>>,
    images: &[gltf::image::Data],
    srgb: bool,
  ) -> Result<Option<Rc<TextureAsset>>> {
    let Some(info) = info else {
      return Ok(None);
    };
    let index = info.source().index();
    let Some(image) = images.get(index) else {
      return Ok(None);
    };

    let key = format!("gltf:{namespace}:image-{index}:{srgb}");
    if let Some(texture) = self.textures.get(&key) {
      return Ok(Some(texture.clone()));
    }

    let rgba = image_to_rgba8(image);
    let texture = upload_texture(
      &self.gpu,
      image.width,
      image.height,
      &rgba,
      srgb,
      1,
      false,
      mip_levels_for(image.width, image.height),
    )?;
    self.textures.insert(key, texture.clone());
    Ok(Some(texture))
  }
}

/// Convert a quaternion to the `(pitch, yaw, roll)` layout stored by
/// [`scaena::Transform`], which rebuilds it with `EulerRot::YXZ`.
fn quat_to_euler(rotation: Quat) -> Vec3 {
  let (yaw, pitch, roll) = rotation.to_euler(EulerRot::YXZ);
  Vec3::new(pitch, yaw, roll)
}

fn extract_animations(
  document: &gltf::Document,
  buffers: &[gltf::buffer::Data],
) -> Vec<GltfAnimation> {
  use gltf::animation::util::ReadOutputs;

  let mut animations = Vec::new();
  for animation in document.animations() {
    let mut channels = Vec::new();
    let mut duration = 0.0f32;

    for channel in animation.channels() {
      let reader = channel.reader(|buffer| buffers.get(buffer.index()).map(|data| &data.0[..]));
      let Some(inputs) = reader.read_inputs() else {
        continue;
      };
      let times: Vec<f32> = inputs.collect();
      if times.is_empty() {
        continue;
      }
      let Some(outputs) = reader.read_outputs() else {
        continue;
      };

      let interpolation = channel.sampler().interpolation();
      let cubic = matches!(interpolation, gltf::animation::Interpolation::CubicSpline);
      let step = matches!(interpolation, gltf::animation::Interpolation::Step);
      let key_count = times.len();

      let values = match outputs {
        ReadOutputs::Translations(values) => {
          let raw: Vec<Vec3> = values.map(Vec3::from_array).collect();
          match fit_keyframes(raw, key_count, cubic) {
            Some(values) => GltfAnimationValues::Translations(values),
            None => continue,
          }
        }
        ReadOutputs::Rotations(values) => {
          let raw: Vec<Quat> = values
            .into_f32()
            .map(|value| Quat::from_array(value).normalize())
            .collect();
          match fit_keyframes(raw, key_count, cubic) {
            Some(values) => GltfAnimationValues::Rotations(values),
            None => continue,
          }
        }
        ReadOutputs::Scales(values) => {
          let raw: Vec<Vec3> = values.map(Vec3::from_array).collect();
          match fit_keyframes(raw, key_count, cubic) {
            Some(values) => GltfAnimationValues::Scales(values),
            None => continue,
          }
        }
        ReadOutputs::MorphTargetWeights(_) => continue,
      };

      let path = match channel.target().property() {
        gltf::animation::Property::Translation => GltfAnimationPath::Translation,
        gltf::animation::Property::Rotation => GltfAnimationPath::Rotation,
        gltf::animation::Property::Scale => GltfAnimationPath::Scale,
        gltf::animation::Property::MorphTargetWeights => continue,
      };

      duration = duration.max(times.last().copied().unwrap_or(0.0));
      channels.push(GltfAnimationChannel {
        node: channel.target().node().index(),
        path,
        times,
        values,
        step,
      });
    }

    if !channels.is_empty() {
      animations.push(GltfAnimation {
        name: animation
          .name()
          .map(str::to_owned)
          .unwrap_or_else(|| format!("Animation {}", animation.index())),
        duration,
        channels,
      });
    }
  }
  animations
}

/// Cubic-spline keyframes store in-tangent, value and out-tangent.  The
/// renderer only needs the value, so keep the middle sample.
fn fit_keyframes<T>(values: Vec<T>, key_count: usize, cubic: bool) -> Option<Vec<T>> {
  if values.len() == key_count {
    Some(values)
  } else if cubic && values.len() == key_count * 3 {
    Some(values.into_iter().skip(1).step_by(3).collect())
  } else {
    None
  }
}

fn primitive_data(
  primitive: &gltf::Primitive<'_>,
  buffers: &[gltf::buffer::Data],
) -> Result<MeshData> {
  let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(|data| &data.0[..]));

  let positions: Vec<Vec3> = reader
    .read_positions()
    .ok_or_else(|| anyhow!("glTF primitive has no positions"))?
    .map(Vec3::from_array)
    .collect();

  let normals: Option<Vec<Vec3>> = reader
    .read_normals()
    .map(|iter| iter.map(Vec3::from_array).collect());
  let tex_coords: Option<Vec<Vec2>> = reader
    .read_tex_coords(0)
    .map(|iter| iter.into_f32().map(Vec2::from_array).collect());
  let tangents: Option<Vec<[f32; 4]>> = reader.read_tangents().map(|iter| iter.collect());

  let mut vertices = Vec::with_capacity(positions.len());
  for (index, position) in positions.into_iter().enumerate() {
    let normal = normals
      .as_ref()
      .and_then(|n| n.get(index).copied())
      .unwrap_or(Vec3::Z);
    let tex_coord = tex_coords
      .as_ref()
      .and_then(|uv| uv.get(index).copied())
      .unwrap_or(Vec2::ZERO);
    let tangent = tangents
      .as_ref()
      .and_then(|t| t.get(index).copied())
      .unwrap_or([1.0, 0.0, 0.0, 1.0]);

    vertices.push(Vertex {
      position: position.to_array(),
      color: [1.0; 3],
      normal: normal.to_array(),
      tex_coord: tex_coord.to_array(),
      tangent,
    });
  }

  let indices = reader
    .read_indices()
    .map(|indices| indices.into_u32().collect())
    .unwrap_or_default();

  Ok(MeshData { vertices, indices })
}

/// Number of mip levels down to a 1x1 image.
fn mip_levels_for(width: u32, height: u32) -> u32 {
  width.max(height).max(1).ilog2() + 1
}

fn image_to_rgba8(image: &gltf::image::Data) -> Vec<u8> {
  use gltf::image::Format;

  match image.format {
    Format::R8G8B8A8 => image.pixels.clone(),
    Format::R8G8B8 => image
      .pixels
      .chunks_exact(3)
      .flat_map(|p| [p[0], p[1], p[2], 255])
      .collect(),
    Format::R8G8 => image
      .pixels
      .chunks_exact(2)
      .flat_map(|p| [p[0], p[1], 0, 255])
      .collect(),
    Format::R8 => image.pixels.iter().flat_map(|&r| [r, r, r, 255]).collect(),
    _ => {
      // R16/G16/B16 formats are extremely rare for PBR assets; fall back
      // to opaque white rather than failing the entire import.
      vec![255; (image.width * image.height * 4) as usize]
    }
  }
}

fn upload_texture(
  gpu: &Gpu,
  width: u32,
  height: u32,
  rgba: &[u8],
  srgb: bool,
  layers: u32,
  cube: bool,
  mip_levels: u32,
) -> Result<Rc<TextureAsset>> {
  let expected = (width * height * 4 * layers) as usize;
  if rgba.len() < expected {
    bail!(
      "texture upload needs {expected} bytes but only {} were provided",
      rgba.len()
    );
  }

  let format = if srgb {
    vk::Format::R8G8B8A8_SRGB
  } else {
    vk::Format::R8G8B8A8_UNORM
  };

  let mut desc = ImageDesc::new(
    width,
    height,
    format,
    vk::ImageUsageFlags::TRANSFER_DST
      | vk::ImageUsageFlags::TRANSFER_SRC
      | vk::ImageUsageFlags::SAMPLED,
  );
  desc.memory = MemoryKind::GpuOnly;
  desc.layers = layers;
  desc.mip_levels = mip_levels.max(1);
  if cube {
    desc.flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
  }

  let image = gpu.create_image(&desc)?;

  let mut staging = gpu.create_buffer(
    (width * height * layers * 4) as u64,
    vk::BufferUsageFlags::TRANSFER_SRC,
    MemoryKind::CpuToGpu,
    "texture staging",
  )?;
  staging.write(&rgba[..expected])?;

  // One command buffer: transition + copy + mip chain.  Previously this was
  // three separate submits with a full queue idle between each.
  gpu.upload_texture(&TextureUploadDesc {
    buffer: &staging,
    image: &image,
    width,
    height,
    layer_count: layers,
    bytes_per_pixel: 4,
    mip_levels: desc.mip_levels,
  })?;

  let mut view_desc = ImageViewDesc::new(&image);
  if cube {
    view_desc = view_desc.cube();
  }
  let view = gpu.create_image_view(&view_desc)?;

  Ok(Rc::new(TextureAsset { image, view }))
}
