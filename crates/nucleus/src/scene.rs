//! Scene construction: the built-in demo, RON scene loading via `tabula`,
//! glTF import and bindless slot assignment for materials.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use anyhow::Result;
use basis::Vec3;
use forma::MeshData;
use memoria::{
  AlphaMode, AssetManager, GltfAnimationPath, GltfAnimationValues, Material, MeshAsset,
};
use scaena::{AnimationChannel, AnimationClip, AnimationPath, AnimationValues, Light};
use tabula;

use crate::Engine;
use crate::shadows::ShadowConfig;
use crate::uniforms::MATERIAL_TEXTURE_HEAP;

impl Engine {
  pub(crate) fn setup_scene(&mut self) -> Result<()> {
    // The built-in demo is itself a scene: its global directional sun uses
    // the CSM atlas with the standard cascade splits.
    self.shadow_config.enabled = true;

    let cube = {
      let assets = self.assets.as_mut().unwrap();
      assets.load_mesh("procedural-cube", &MeshData::cube())?
    };
    let cube_texture = {
      let assets = self.assets.as_mut().unwrap();
      assets.load_texture(basis::asset("images/CubeTexture.png"), true)?
    };

    let mut lit = Material::new("pbr");
    lit.albedo = Some(cube_texture.clone());
    lit.base_color = [1.0, 1.0, 1.0, 1.0];
    lit.roughness = 0.2;
    let lit = Rc::new(RefCell::new(lit));

    let mut tinted = Material::new("pbr");
    tinted.albedo = Some(cube_texture.clone());
    tinted.base_color = [1.0, 0.5, 0.5, 1.0];
    tinted.roughness = 0.35;
    let tinted = Rc::new(RefCell::new(tinted));

    // A real metal: F0 comes from the base colour, not from a dark albedo
    // texture.  Reusing the decorative marble texture here made the metal
    // reflect the sky through a near-black tint, so it looked like the
    // material was changing as it spun.  Gold F0 is ~ (1.0, 0.766, 0.336).
    let mut gold = Material::new("pbr");
    gold.base_color = [1.0, 0.766, 0.336, 1.0];
    gold.metallic = 1.0;
    gold.roughness = 0.35;
    let gold = Rc::new(RefCell::new(gold));

    // Skybox.
    let skybox_texture = self
      .environment
      .as_ref()
      .expect("environment must be loaded before the scene")
      .hdr
      .clone();
    let mut skybox_material = Material::new("skybox");
    skybox_material.albedo = Some(skybox_texture);
    let skybox_material = Rc::new(RefCell::new(skybox_material));

    let skybox = self.scene.add_entity("Skybox", None);
    {
      let entity = self.scene.entity_mut(skybox).unwrap();
      entity.mesh = Some(cube.clone());
      entity.material = Some(skybox_material);
      entity.transform.scale = Vec3::splat(10.0);
    }

    // Damaged Helmet.
    self.add_gltf(&basis::asset("models/gltf/DamagedHelmet.glb"), None)?;

    // Animated commercial refrigerator, placed next to the helmet.  Every glTF
    // node is parented under one root so the model can be moved as a unit.
    let fridge_root = self.scene.add_entity("CommercialRefrigerator", None);
    {
      let entity = self.scene.entity_mut(fridge_root).unwrap();
      entity.transform.position = Vec3::new(2.0, 0.0, -0.15);
      entity.transform.scale = Vec3::splat(0.9);
    }
    self.add_gltf(
      &basis::asset("models/gltf/CommercialRefrigerator.glb"),
      Some(fridge_root),
    )?;

    // Spinning centre cube with two children.
    let center = self.scene.add_entity("CenterCube", None);
    {
      let entity = self.scene.entity_mut(center).unwrap();
      entity.mesh = Some(cube.clone());
      entity.material = Some(gold);
      entity.transform.position = Vec3::new(0.0, 2.0, 0.0);
      entity.transform.angular_velocity = Vec3::new(0.0, 45.0f32.to_radians(), 0.0);
    }

    let left = self.scene.add_entity("CubeLeft", Some(center));
    {
      let entity = self.scene.entity_mut(left).unwrap();
      entity.mesh = Some(cube.clone());
      entity.material = Some(lit);
      entity.transform.position = Vec3::new(-2.0, 0.0, 0.0);
      entity.transform.scale = Vec3::splat(0.5);
    }

    let right = self.scene.add_entity("CubeRight", Some(center));
    {
      let entity = self.scene.entity_mut(right).unwrap();
      entity.mesh = Some(cube);
      entity.material = Some(tinted);
      entity.transform.position = Vec3::new(2.0, 0.0, 0.0);
      entity.transform.scale = Vec3::splat(0.5);
    }

    let materials: Vec<_> = self
      .scene
      .entities()
      .iter()
      .filter_map(|entity| entity.material.clone())
      .collect();
    for material in materials {
      self.ensure_material_set(&material)?;
    }

    Ok(())
  }

  /// Import a glTF and parent its root nodes under `parent`.
  pub(crate) fn add_gltf(&mut self, path: &Path, parent: Option<usize>) -> Result<Vec<usize>> {
    let gltf = {
      let assets = self.assets.as_mut().unwrap();
      assets.load_gltf(path)?
    };
    let memoria::GltfScene {
      nodes,
      node_map,
      animations,
    } = gltf;

    let mut mapping = Vec::with_capacity(nodes.len());
    for node in nodes {
      let entity_parent = node.parent.map(|parent| mapping[parent]).or(parent);
      let index = self.scene.add_entity(node.name, entity_parent);
      {
        let entity = self.scene.entity_mut(index).unwrap();
        entity.transform.position = node.position;
        entity.transform.rotation = node.rotation;
        entity.transform.scale = node.scale;
        entity.mesh = node.mesh;
        entity.material = node.material;
      }
      mapping.push(index);
    }

    for animation in animations {
      let mut channels = Vec::new();
      for channel in animation.channels {
        let Some(&flat_index) = node_map.get(&channel.node) else {
          continue;
        };
        let Some(&entity) = mapping.get(flat_index) else {
          continue;
        };

        let path = match channel.path {
          GltfAnimationPath::Translation => AnimationPath::Translation,
          GltfAnimationPath::Rotation => AnimationPath::Rotation,
          GltfAnimationPath::Scale => AnimationPath::Scale,
        };
        let values = match channel.values {
          GltfAnimationValues::Translations(values) => AnimationValues::Translations(values),
          GltfAnimationValues::Rotations(values) => AnimationValues::Rotations(values),
          GltfAnimationValues::Scales(values) => AnimationValues::Scales(values),
        };

        channels.push(AnimationChannel {
          node: entity,
          path,
          times: channel.times,
          values,
          step: channel.step,
        });
      }

      if !channels.is_empty() {
        let clip = self.scene.add_animation(AnimationClip {
          name: animation.name,
          duration: animation.duration,
          channels,
        });
        if self.scene.animation.clip.is_none() {
          self.scene.play_animation(clip);
        }
      }
    }

    Ok(mapping)
  }

  /// Build the scene from a `tabula` text scene (`CONCORDIA_SCENE`, or the
  /// default `scenes/demo.ron`).
  pub(crate) fn setup_scene_from_file(&mut self, path: &Path) -> Result<()> {
    let document = tabula::parse_file(path)?;
    if document.nodes.is_empty() {
      anyhow::bail!("scene {} contains no nodes", path.display());
    }

    let (materials, primitives) = {
      let assets = self.assets.as_mut().unwrap();

      // Materials are top-level resources; texture paths are inline.
      let mut materials: HashMap<String, Rc<RefCell<Material>>> = HashMap::new();
      for def in &document.materials {
        let mut material = Material::new(def.shader.as_deref().unwrap_or("pbr"));
        material.name = def.id.clone();
        material.albedo = load_texture(assets, def.albedo_map.as_deref(), true)?;
        material.normal = load_texture(assets, def.normal_map.as_deref(), false)?;
        material.metallic_roughness =
          load_texture(assets, def.metallic_roughness_map.as_deref(), false)?;
        material.ao = load_texture(assets, def.ao_map.as_deref(), false)?;
        material.emissive = load_texture(assets, def.emissive_map.as_deref(), true)?;

        if let Some(color) = def.albedo {
          material.base_color = color;
        }
        if let Some(value) = def.roughness {
          material.roughness = value;
        }
        if let Some(value) = def.metallic {
          material.metallic = value;
        }
        if let Some(color) = def.emissive {
          material.emissive_factor = color;
        }
        if let Some(value) = def.emissive_power {
          material.emissive_strength = value;
        }
        if let Some(value) = def.normal_scale {
          material.normal_scale = value;
        }
        if let Some(value) = def.transmission {
          material.transmission = value;
        }
        if let Some(value) = def.clearcoat {
          material.clearcoat = value;
        }
        if let Some(value) = def.clearcoat_roughness {
          material.clearcoat_roughness = value;
        }
        if let Some(value) = def.double_sided {
          material.double_sided = value;
        }
        if let Some(value) = def.alpha_cutoff {
          material.alpha_cutoff = value;
        }
        material.alpha_mode = match def.alpha {
          Some(tabula::AlphaModeDef::Mask) => AlphaMode::Mask,
          Some(tabula::AlphaModeDef::Blend) => AlphaMode::Blend,
          _ => AlphaMode::Opaque,
        };
        materials.insert(def.id.clone(), Rc::new(RefCell::new(material)));
      }

      let primitives = Primitives::load(assets)?;
      (materials, primitives)
    };

    // Scene-level rendering settings.
    if let Some(exposure) = document.scene.exposure {
      self.exposure = exposure;
    }
    self.background = document
      .scene
      .background
      .map(Vec3::from_array)
      .unwrap_or(Vec3::ZERO);

    // Text scenes have no IBL or directional fill by default; a scene opts
    // into the HDRI with `lighting = true`.  A flat ambient bounce is
    // independent scene data: it stands on its own (sealed-room scenes like
    // the Cornell box author a small bounce term without any HDRI), and
    // left out it stays zero.
    let environment = &document.environment;
    let lighting = environment.lighting;
    self.ambient = environment.ambient.map(Vec3::from_array);
    self.ibl_scale = if lighting {
      environment.ibl.unwrap_or(1.0)
    } else {
      0.0
    };
    self.scene.global_light_color = Vec3::ZERO;
    // Scene-level PCSS defaults for punctual lights (individual lights
    // override per light).
    self.light_angle_default = environment.shadow_light_angle.unwrap_or(5.0);
    self.light_penumbra_default = environment.shadow_light_penumbra_max.unwrap_or(1.0);

    // Shadow configuration is authored by the scene, not hard-coded here.
    self.shadow_config = ShadowConfig {
      enabled: environment.shadows.unwrap_or(false),
      dir_resolution: environment.shadow_resolution.unwrap_or(2048),
      spot_resolution: environment.shadow_spot_resolution.unwrap_or(1024),
      point_resolution: environment.shadow_point_resolution.unwrap_or(1024),
      near: environment.shadow_near.unwrap_or(0.05),
      cascade_fractions: environment
        .cascade_fractions
        .clone()
        .unwrap_or_else(|| vec![0.05, 0.2, 0.55, 1.0]),
      sun_angle_degrees: environment.shadow_sun_angle.unwrap_or(0.53),
      penumbra_max: environment.shadow_penumbra_max.unwrap_or(1.0),
    };

    // Camera.
    let camera = &document.camera;
    if let Some(position) = camera.position {
      let target = camera.target.map(Vec3::from_array).unwrap_or(Vec3::ZERO);
      let up = camera.up.map(Vec3::from_array).unwrap_or(Vec3::Y);
      self.camera.look_at(Vec3::from_array(position), target, up);
    } else {
      self
        .camera
        .look_at(Vec3::new(0.0, 2.5, 2.5), Vec3::new(0.0, 2.0, 0.0), Vec3::Y);
    }
    self.camera_fov = camera.fov.unwrap_or(45.0);
    self.camera_near = camera.near.unwrap_or(0.1);
    self.camera_far = camera.far.unwrap_or(100.0);
    self.camera.set_perspective(
      self.camera_fov,
      self.camera.aspect(),
      self.camera_near,
      self.camera_far,
    );

    // The skybox is display-only; `lighting` decides whether the HDRI also
    // contributes diffuse and specular light.
    if environment.skybox {
      let skybox_texture = self
        .environment
        .as_ref()
        .expect("environment must be loaded before the scene")
        .hdr
        .clone();
      let mut material = Material::new("skybox");
      material.albedo = Some(skybox_texture);
      let material = Rc::new(RefCell::new(material));
      let skybox = self.scene.add_entity("Skybox", None);
      let entity = self.scene.entity_mut(skybox).unwrap();
      entity.mesh = primitives.get("cube").cloned();
      entity.material = Some(material);
      entity.transform.scale = Vec3::splat(10.0);
    }

    // Authoring nodes.  Each one spawns an ECS entity inside `Scene`; the
    // component structs become render/light/physics data for the runtime.
    let gravity = environment
      .gravity
      .map(Vec3::from_array)
      .unwrap_or(Vec3::new(0.0, -9.81, 0.0));
    let mut physics_nodes: Vec<(usize, tabula::ColliderDef)> = Vec::new();
    for node in &document.nodes {
      self.add_scene_node(
        node,
        None,
        &primitives,
        &materials,
        &document.meshes,
        &mut physics_nodes,
      )?;
    }

    if !physics_nodes.is_empty() {
      self.build_physics(&physics_nodes, gravity)?;
    }

    let materials: Vec<_> = self
      .scene
      .entities()
      .iter()
      .filter_map(|entity| entity.material.clone())
      .collect();
    for material in materials {
      self.ensure_material_set(&material)?;
    }

    // Populate ECS globals before the first frame.
    self.scene.update(0.0);
    Ok(())
  }

  /// Recursively turn an authoring node into scene-graph data.
  pub(crate) fn add_scene_node(
    &mut self,
    node: &tabula::NodeDef,
    parent: Option<usize>,
    primitives: &Primitives,
    materials: &HashMap<String, Rc<RefCell<Material>>>,
    meshes: &[tabula::MeshDef],
    physics_nodes: &mut Vec<(usize, tabula::ColliderDef)>,
  ) -> Result<()> {
    let index = self.scene.add_entity(node.name.clone(), parent);

    {
      let entity = self.scene.entity_mut(index).unwrap();
      if let Some(position) = node.transform.position {
        entity.transform.position = Vec3::from_array(position);
      }
      if let Some(rotation) = node.transform.rotation {
        entity.transform.rotation = Vec3::new(
          rotation[0].to_radians(),
          rotation[1].to_radians(),
          rotation[2].to_radians(),
        );
      }
      if let Some(scale) = node.transform.scale {
        entity.transform.scale = Vec3::from_array(scale);
      }
      if let Some(angular) = node.transform.angular_velocity {
        entity.transform.angular_velocity = Vec3::new(
          angular[0].to_radians(),
          angular[1].to_radians(),
          angular[2].to_radians(),
        );
      }
      entity.visible = node.visible;
    }

    if let Some(mesh) = &node.mesh {
      let primitive = mesh.primitive.as_deref().unwrap_or("cube");
      // Shadow casting is independent of mesh resolution: a typo in the
      // primitive should not silently re-enable shadows on an emitter.
      self.scene.entity_mut(index).unwrap().cast_shadows = mesh.cast_shadows.unwrap_or(true);
      if let Some(mesh_asset) = resolve_mesh(primitive, primitives, meshes) {
        let material = mesh
          .material
          .as_deref()
          .and_then(|id| materials.get(id).cloned());
        let entity = self.scene.entity_mut(index).unwrap();
        entity.mesh = Some(mesh_asset);
        entity.material = material;
      }
    }

    if let Some(light) = &node.light {
      let color = light.color.map(Vec3::from_array).unwrap_or(Vec3::ONE);
      let intensity = light.intensity.unwrap_or(1.0);
      let range = light.range.unwrap_or(0.0);
      let node_light = match light.kind.unwrap_or(tabula::LightKindDef::Point) {
        tabula::LightKindDef::Point => Light::point(color, intensity),
        tabula::LightKindDef::Spot => Light::spot(
          color,
          intensity,
          light.inner.unwrap_or(15.0),
          light.outer.unwrap_or(30.0),
          range,
        ),
        tabula::LightKindDef::Directional => Light::directional(color, intensity),
      };
      let mut node_light = node_light;
      node_light.cast_shadows = light.cast_shadows;
      node_light.shadow_far = light.shadow_far.unwrap_or(0.0);
      // PCSS emitter size: per-light value, else the scene default, else the
      // engine default.  A lamp panel and a bare bulb should not blur
      // shadows identically.
      node_light.shadow_angular_size = light
        .shadow_angular_size
        .unwrap_or(self.light_angle_default);
      node_light.shadow_penumbra_max = light
        .shadow_penumbra_max
        .unwrap_or(self.light_penumbra_default);
      self.scene.entity_mut(index).unwrap().light = Some(node_light);
    }

    if let Some(model) = &node.model {
      self.add_gltf(&basis::asset(&model.path), Some(index))?;
    }

    if let Some(collider) = &node.collider {
      physics_nodes.push((index, collider.clone()));
    }

    for child in &node.children {
      self.add_scene_node(
        child,
        Some(index),
        primitives,
        materials,
        meshes,
        physics_nodes,
      )?;
    }

    Ok(())
  }

  /// Turn the physics nodes collected by the text loader into Rapier bodies.
  ///
  /// Collider sizes come from the node's world scale (for the unit cube mesh),
  /// or from an explicit `size`/`radius`/`height` property.  Scene nodes are
  /// expected to sit under identity-transform parents; the synchronisation
  /// path still converts world space back to local space.
  pub(crate) fn ensure_material_set(&mut self, material: &Rc<RefCell<Material>>) -> Result<()> {
    if material.borrow().texture_heap_indices[0] != u32::MAX {
      return Ok(());
    }

    let assets = self.assets.as_ref().unwrap();
    let set = self.bindless_set.as_ref().unwrap();

    let first_slot = self.next_texture_slot;
    if first_slot + 5 > MATERIAL_TEXTURE_HEAP {
      eprintln!(
        "scene: bindless texture heap exhausted ({} slots), using defaults",
        MATERIAL_TEXTURE_HEAP
      );
      self.next_texture_slot = MATERIAL_TEXTURE_HEAP;
    } else {
      self.next_texture_slot = first_slot + 5;

      let textures = {
        let material = material.borrow();
        [
          material
            .albedo
            .clone()
            .unwrap_or_else(|| assets.default_white()),
          material
            .normal
            .clone()
            .unwrap_or_else(|| assets.default_normal()),
          material
            .metallic_roughness
            .clone()
            .unwrap_or_else(|| assets.default_white()),
          material
            .ao
            .clone()
            .unwrap_or_else(|| assets.default_white()),
          material
            .emissive
            .clone()
            .unwrap_or_else(|| assets.default_white()),
        ]
      };

      for (slot, texture) in textures.iter().enumerate() {
        set.write_image_at(0, first_slot + slot as u32, &texture.view, assets.sampler());
      }
      material.borrow_mut().texture_heap_indices = [
        first_slot,
        first_slot + 1,
        first_slot + 2,
        first_slot + 3,
        first_slot + 4,
      ];
    }

    Ok(())
  }
}

fn load_texture(
  assets: &mut AssetManager,
  path: Option<&str>,
  srgb: bool,
) -> Result<Option<Rc<memoria::TextureAsset>>> {
  let Some(path) = path else {
    return Ok(None);
  };
  Ok(Some(assets.load_texture(basis::asset(path), srgb)?))
}

/// Every procedural primitive a text scene can reference by name, uploaded
/// once and shared by all nodes.
pub(crate) struct Primitives {
  meshes: HashMap<String, Rc<MeshAsset>>,
}

impl Primitives {
  /// The names a scene may use in `mesh: (primitive: ...)`.  `ball` is an
  /// alias for `sphere`, matching the physics collider naming.
  const NAMES: &'static [&'static str] = &[
    "cube", "plane", "sphere", "ball", "cylinder", "capsule", "cone", "torus",
  ];

  fn load(assets: &mut AssetManager) -> Result<Self> {
    let mut meshes = HashMap::new();
    for name in Self::NAMES {
      let data = match *name {
        "cube" => MeshData::cube(),
        "plane" => MeshData::plane(),
        "sphere" | "ball" => MeshData::sphere(),
        "cylinder" => MeshData::cylinder(),
        "capsule" => MeshData::capsule(),
        "cone" => MeshData::cone(),
        "torus" => MeshData::torus(),
        other => unreachable!("`{other}` is listed in NAMES without a builder"),
      };
      meshes.insert(
        name.to_string(),
        assets.load_mesh(format!("procedural-{name}"), &data)?,
      );
    }
    Ok(Self { meshes })
  }

  fn get(&self, name: &str) -> Option<&Rc<MeshAsset>> {
    self.meshes.get(name)
  }
}

/// Resolve a node's `mesh.primitive` reference to a mesh asset.
///
/// The value is either the id of a top-level `meshes` resource (whose own
/// `primitive` names the procedural shape) or a primitive name directly.
fn resolve_mesh(
  primitive: &str,
  primitives: &Primitives,
  meshes: &[tabula::MeshDef],
) -> Option<Rc<MeshAsset>> {
  let name = match meshes.iter().find(|def| def.id == primitive) {
    Some(def) => def.primitive.as_deref().unwrap_or("cube"),
    None => primitive,
  };
  match primitives.get(name) {
    Some(asset) => Some(asset.clone()),
    None => {
      eprintln!("scene: unknown mesh primitive `{name}` for `{primitive}`");
      None
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The default scene `cargo run -p nucleus` loads must stay parseable;
  /// this is the fastest guard against RON drift after `tabula` changes.
  #[test]
  fn default_demo_scene_parses() {
    let path = basis::asset(crate::renderer::DEFAULT_SCENE_PATH);
    let document = tabula::parse_file(&path).expect("the demo scene must parse");
    assert!(!document.nodes.is_empty());
    assert!(document.environment.skybox, "demo shows the HDRI skybox");
    assert!(document.environment.lighting, "demo shows IBL lighting");
    assert!(document.environment.shadows.unwrap_or(false));
    assert!(document.materials.iter().any(|m| m.transmission.is_some()));
    assert!(document.nodes.iter().any(|n| n.light.is_some()));
    assert!(document.nodes.iter().any(|n| n.collider.is_some()));
    assert!(document.nodes.iter().any(|n| n.model.is_some()));
  }
}
