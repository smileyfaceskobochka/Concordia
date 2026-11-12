//! `vigil` — the egui debug overlay and scene inspector.
//!
//! Replaces the SDL3 + ImGui overlay with `egui-winit` for input and
//! `egui-ash-renderer` for rendering.  The layout of both windows follows the
//! original: performance stats top-left, inspector and hierarchy top-right.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use anyhow::{Context as _, Result};
use basis::Vec3;
use egui_ash_renderer::allocator::DefaultAllocator;
use egui_ash_renderer::{Options, RenderMode, Renderer};
use machina::{CommandBuffer, Context, ImageView, RenderTarget, vk};
use memoria::{AlphaMode, Material};
use petra::winit::window::Window;
use scaena::{Entity, Scene, Transform};

/// Per-frame values shown by the stats window.
pub struct DebugStats<'a> {
  pub fps: f32,
  pub frame_time: f32,
  pub draw_calls: u32,
  pub vertex_count: u32,
  pub camera_pos: Vec3,
  pub camera_front: Vec3,
  pub gpu_name: &'a str,
  /// Human-readable description of the active swapchain output path.
  pub output: &'a str,
  pub camera_speed: &'a mut f32,
  pub camera_sensitivity: &'a mut f32,
  pub exposure: &'a mut f32,
  pub capture_mouse: &'a mut bool,
}

/// Owns the egui context, the winit bridge and the Vulkan renderer.
pub struct Overlay {
  egui: egui::Context,
  state: egui_winit::State,
  renderer: Renderer<DefaultAllocator>,
  /// Offscreen sRGB target; the composite pass copies it into the swapchain.
  target: RenderTarget,
  primitives: Vec<egui::ClippedPrimitive>,
  pixels_per_point: f32,
  pending_free: Vec<egui::TextureId>,
  selected_entity: Option<usize>,
  property_search: String,
  hierarchy_search: String,
  /// First transform seen for an entity, used by the per-property reset arrows.
  transform_defaults: HashMap<usize, Transform>,
  material_defaults: HashMap<usize, MaterialDefaults>,
}

#[derive(Clone, Copy)]
struct MaterialDefaults {
  base_color: [f32; 4],
  roughness: f32,
  metallic: f32,
  normal_scale: f32,
  transmission: f32,
  emissive_factor: [f32; 3],
  emissive_strength: f32,
  clearcoat: f32,
  clearcoat_roughness: f32,
  alpha_mode: AlphaMode,
  alpha_cutoff: f32,
  double_sided: bool,
}

impl Overlay {
  pub fn new(context: &Context, window: &Window) -> Result<Self> {
    let egui = egui::Context::default();
    install_fonts(&egui);

    let state = egui_winit::State::new(
      egui.clone(),
      egui::ViewportId::ROOT,
      window,
      Some(window.scale_factor() as f32),
      window.theme(),
      Some(8192),
    );

    let extent = context.swapchain_extent();
    let target = RenderTarget::new(
      &context.gpu_arc(),
      extent.width,
      extent.height,
      vk::Format::R8G8B8A8_SRGB,
      None,
    )
    .context("failed to create the overlay target")?;

    let renderer = Renderer::with_default_allocator(
      context.instance(),
      context.physical_device(),
      context.device_clone(),
      RenderMode::RenderPass(target.render_pass()),
      Options {
        in_flight_frames: 2,
        enable_depth_test: false,
        enable_depth_write: false,
        // The target is sRGB, so the shader writes linear colour.
        srgb_framebuffer: true,
      },
    )
    .context("failed to create the egui renderer")?;

    Ok(Self {
      egui,
      state,
      renderer,
      target,
      primitives: Vec::new(),
      pixels_per_point: 1.0,
      pending_free: Vec::new(),
      selected_entity: None,
      property_search: String::new(),
      hierarchy_search: String::new(),
      transform_defaults: HashMap::new(),
      material_defaults: HashMap::new(),
    })
  }

  /// Forward a winit event to egui.  Returns `true` when egui consumed it.
  pub fn on_window_event(
    &mut self,
    window: &Window,
    event: &petra::winit::event::WindowEvent,
  ) -> bool {
    self.state.on_window_event(window, event).consumed
  }

  /// Build the UI and upload any texture deltas.
  pub fn run(
    &mut self,
    context: &Context,
    window: &Window,
    mut stats: DebugStats<'_>,
    scene: &mut Scene,
  ) -> Result<()> {
    // Textures queued last frame are complete now that the frame fence has
    // been waited on.
    for id in self.pending_free.drain(..) {
      self.renderer.free_texture(id)?;
    }

    let raw_input = self.state.take_egui_input(window);
    let egui = self.egui.clone();
    let show_ui = std::env::var_os("CONCORDIA_NO_UI").is_none();
    let output = egui.run_ui(raw_input, |ui| {
      if show_ui {
        self.stats_window(ui, &mut stats);
        self.inspector_window(ui, scene, stats.gpu_name);
      }
    });

    self
      .state
      .handle_platform_output(window, output.platform_output);

    self.pixels_per_point = output.pixels_per_point;
    self.primitives = egui.tessellate(output.shapes, output.pixels_per_point);

    let mut textures_delta = output.textures_delta;
    for (id, deltas) in textures_delta.set.drain() {
      for delta in deltas {
        self.renderer.set_texture(
          context.graphics_queue(),
          context.command_pool_raw(),
          id,
          &delta,
        )?;
      }
    }
    self.pending_free.extend(textures_delta.free.drain());
    textures_delta.clear();

    Ok(())
  }

  /// Resize the offscreen UI target.
  pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
    self.target.resize(width, height)
  }

  /// The sRGB UI texture consumed by the composite pass.
  pub fn ui_view(&self) -> &ImageView {
    self.target.color_view()
  }

  /// Record the tessellated UI into its own offscreen sRGB pass.
  pub fn record_ui(&mut self, command_buffer: &CommandBuffer) -> Result<()> {
    let extent = self.target.extent();
    command_buffer.begin_render_pass_color(
      self.target.render_pass(),
      self.target.framebuffer(),
      extent,
      [0.0, 0.0, 0.0, 0.0],
    );
    command_buffer.set_viewport(extent);
    command_buffer.set_scissor(extent);

    if !self.primitives.is_empty() {
      self.renderer.cmd_draw(
        command_buffer.raw(),
        extent,
        self.pixels_per_point,
        &self.primitives,
      )?;
      self.primitives.clear();
    }

    command_buffer.end_render_pass();
    Ok(())
  }

  fn stats_window(&mut self, ui: &mut egui::Ui, stats: &mut DebugStats<'_>) {
    egui::Window::new("Concordia Engine Stats")
      .fixed_pos(egui::pos2(10.0, 10.0))
      .title_bar(false)
      .resizable(false)
      .collapsible(false)
      .show(ui.ctx(), |ui| {
        ui.colored_label(egui::Color32::from_rgb(0, 204, 255), "CONCORDIA ENGINE");
        ui.separator();

        ui.label("Performance:");
        ui.label(format!("  FPS: {:.1}", stats.fps));
        ui.label(format!("  FT:  {:.3} ms", stats.frame_time));
        ui.label(format!("  DC:  {}", stats.draw_calls));
        ui.label(format!("  Vtx: {}", stats.vertex_count));

        ui.separator();
        ui.label("Camera:");
        ui.label(format!(
          "  Pos:   ({:.1}, {:.1}, {:.1})",
          stats.camera_pos.x, stats.camera_pos.y, stats.camera_pos.z
        ));
        ui.label(format!(
          "  Front: ({:.2}, {:.2}, {:.2})",
          stats.camera_front.x, stats.camera_front.y, stats.camera_front.z
        ));

        ui.label("Graphics:");
        ui.label(format!("  GPU: {}", stats.gpu_name));
        ui.label(format!("  Out: {}", stats.output));
        ui.add(
          egui::Slider::new(stats.exposure, 0.05..=4.0)
            .logarithmic(true)
            .text("Exposure"),
        );

        ui.separator();
        ui.label("Controls:");
        ui.add(egui::Slider::new(stats.camera_speed, 0.1..=50.0).text("Move Speed"));
        ui.add(egui::Slider::new(stats.camera_sensitivity, 0.01..=1.0).text("Sensitivity"));

        if !*stats.capture_mouse {
          if ui
            .button("Enter Viewing Mode (Press ESC to exit)")
            .clicked()
          {
            *stats.capture_mouse = true;
          }
        } else {
          ui.colored_label(
            egui::Color32::from_rgb(255, 128, 0),
            "VIEWING MODE ACTIVE (ESC TO EXIT)",
          );
        }
      });
  }

  fn inspector_window(&mut self, ui: &mut egui::Ui, scene: &mut Scene, gpu_name: &str) {
    let _ = gpu_name;
    egui::Window::new("Scene Inspector")
      .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-10.0, 10.0))
      .default_width(390.0)
      .min_width(330.0)
      .resizable(true)
      .show(ui.ctx(), |ui| {
        ui.horizontal(|ui| {
          ui.label(
            egui::RichText::new("DETAILS")
              .strong()
              .size(12.0)
              .color(egui::Color32::from_rgb(0, 163, 224)),
          );
          ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
              .small_button("✕")
              .on_hover_text("Clear selection")
              .clicked()
            {
              self.selected_entity = None;
            }
          });
        });

        ui.add(
          egui::TextEdit::singleline(&mut self.property_search)
            .hint_text("Search properties…")
            .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);

        let property_search = self.property_search.clone();
        let hierarchy_search = self.hierarchy_search.clone();

        egui::CollapsingHeader::new(egui::RichText::new("World Outliner").strong())
          .id_salt("world_outliner")
          .default_open(true)
          .show(ui, |ui| {
            ui.add(
              egui::TextEdit::singleline(&mut self.hierarchy_search)
                .hint_text("Search actors…")
                .desired_width(f32::INFINITY),
            );
            egui::ScrollArea::vertical()
              .id_salt("outliner_scroll")
              .max_height(170.0)
              .show(ui, |ui| {
                for index in 0..scene.len() {
                  if scene.entities()[index].parent.is_none() {
                    draw_node(
                      ui,
                      scene,
                      index,
                      &mut self.selected_entity,
                      &hierarchy_search,
                      false,
                    );
                  }
                }
              });
          });

        ui.separator();

        let Some(index) = self.selected_entity.filter(|&index| index < scene.len()) else {
          ui.add_space(10.0);
          ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new("Nothing selected").strong());
            ui.label(
              egui::RichText::new("Select an actor in the World Outliner to edit its details.")
                .small()
                .weak(),
            );
          });
          return;
        };

        let default_transform = *self
          .transform_defaults
          .entry(index)
          .or_insert_with(|| scene.entities()[index].transform);

        let material_defaults = scene.entities()[index].material.clone().map(|material| {
          let key = Rc::as_ptr(&material) as usize;
          *self.material_defaults.entry(key).or_insert_with(|| {
            let material = material.borrow();
            MaterialDefaults {
              base_color: material.base_color,
              roughness: material.roughness,
              metallic: material.metallic,
              normal_scale: material.normal_scale,
              transmission: material.transmission,
              emissive_factor: material.emissive_factor,
              emissive_strength: material.emissive_strength,
              clearcoat: material.clearcoat,
              clearcoat_roughness: material.clearcoat_roughness,
              alpha_mode: material.alpha_mode,
              alpha_cutoff: material.alpha_cutoff,
              double_sided: material.double_sided,
            }
          })
        });

        let (mut name, mesh_summary) = {
          let entity = &scene.entities()[index];
          (
            entity.name.clone(),
            entity
              .mesh
              .as_ref()
              .map(|mesh| (mesh.vertex_count, mesh.index_count)),
          )
        };
        let is_visible = scene.entities()[index].visible;

        egui::Frame::new()
          .fill(egui::Color32::from_rgb(42, 42, 46))
          .inner_margin(8)
          .corner_radius(4)
          .show(ui, |ui| {
            ui.horizontal(|ui| {
              let icon = if is_visible { "👁" } else { "—" };
              if ui
                .small_button(icon)
                .on_hover_text(if is_visible {
                  "Hide actor"
                } else {
                  "Show actor"
                })
                .clicked()
                && let Some(entity) = scene.entity_mut(index)
              {
                entity.visible = !entity.visible;
              }
              ui.label(
                egui::RichText::new("▣")
                  .size(18.0)
                  .color(egui::Color32::from_rgb(0, 163, 224)),
              );
              ui.vertical(|ui| {
                if ui
                  .add(
                    egui::TextEdit::singleline(&mut name)
                      .desired_width(230.0)
                      .hint_text("Actor name"),
                  )
                  .changed()
                  && let Some(entity) = scene.entity_mut(index)
                {
                  entity.name = name.clone();
                }
                ui.label(
                  egui::RichText::new(match mesh_summary {
                    Some(_) => "Static Mesh Actor",
                    None => "Actor",
                  })
                  .small()
                  .color(egui::Color32::from_rgb(168, 168, 172)),
                );
              });
            });
          });

        ui.add_space(4.0);
        animation_section(ui, scene, &property_search, index);
        ui.separator();

        let mut deselect = false;
        if let Some(entity) = scene.entity_mut(index) {
          deselect = draw_inspector(
            ui,
            entity,
            default_transform,
            material_defaults,
            &property_search,
            mesh_summary,
          );
        }
        if deselect {
          self.selected_entity = None;
        }
      });
  }
}

fn draw_node(
  ui: &mut egui::Ui,
  scene: &mut Scene,
  index: usize,
  selected: &mut Option<usize>,
  query: &str,
  ancestor_matched: bool,
) {
  let entity = &scene.entities()[index];
  let children = entity.children.clone();
  let name = entity.name.clone();
  let query = query.trim().to_ascii_lowercase();
  let self_matched = name.to_ascii_lowercase().contains(&query);
  let matches = ancestor_matched
    || query.is_empty()
    || self_matched
    || children
      .iter()
      .any(|&child| node_matches(scene, child, &query));

  if !matches {
    return;
  }

  let is_selected = *selected == Some(index);
  let is_visible = scene.is_visible(index);
  let label = if is_selected {
    egui::RichText::new(format!("▶ {name}"))
      .strong()
      .color(egui::Color32::from_rgb(0, 163, 224))
  } else if is_visible {
    egui::RichText::new(name)
  } else {
    egui::RichText::new(name).weak().italics()
  };

  let state = egui::collapsing_header::CollapsingState::load_with_default_open(
    ui.ctx(),
    egui::Id::new(("outliner_node", index)),
    true,
  );

  let header = state.show_header(ui, |ui| {
    let icon = if is_visible { "👁" } else { "—" };
    if ui
      .small_button(icon)
      .on_hover_text(if is_visible {
        "Hide actor"
      } else {
        "Show actor"
      })
      .clicked()
      && let Some(entity) = scene.entity_mut(index)
    {
      entity.visible = !entity.visible;
    }

    if ui.selectable_label(is_selected, label).clicked() {
      *selected = Some(index);
    }
  });

  header.body(|ui| {
    for child in children {
      draw_node(
        ui,
        scene,
        child,
        selected,
        &query,
        ancestor_matched || self_matched,
      );
    }
  });
}

fn node_matches(scene: &Scene, index: usize, query: &str) -> bool {
  let entity = &scene.entities()[index];
  entity.name.to_ascii_lowercase().contains(query)
    || entity
      .children
      .iter()
      .any(|&child| node_matches(scene, child, query))
}

/// Sorted, de-duplicated keyframe times for the selected actor (falling back to
/// every channel when the actor itself is not animated).
fn keyframe_times(scene: &Scene, selected: usize) -> Vec<f32> {
  let Some(clip) = scene.active_animation() else {
    return Vec::new();
  };
  let mut times: Vec<f32> = clip
    .channels
    .iter()
    .filter(|channel| channel.node == selected)
    .flat_map(|channel| channel.times.iter().copied())
    .collect();
  if times.is_empty() {
    times = clip
      .channels
      .iter()
      .flat_map(|channel| channel.times.iter().copied())
      .collect();
  }
  times.sort_by(f32::total_cmp);
  times.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
  times
}

fn animation_section(ui: &mut egui::Ui, scene: &mut Scene, search: &str, selected: usize) {
  if scene.animations.is_empty()
    || !section_visible(
      search,
      "Animation",
      &["Clip", "Playback", "Time", "Speed", "Loop"],
    )
  {
    return;
  }

  let names: Vec<String> = scene
    .animations
    .iter()
    .map(|clip| clip.name.clone())
    .collect();
  let mut active = scene.animation.clip.unwrap_or(0).min(names.len() - 1);

  egui::CollapsingHeader::new(egui::RichText::new("Animation").strong())
    .id_salt("animation")
    .default_open(true)
    .show(ui, |ui| {
      if visible(search, "Animation", "Clip") {
        ui.horizontal(|ui| {
          ui.label(egui::RichText::new("Clip").color(egui::Color32::from_rgb(168, 168, 172)));
          egui::ComboBox::from_id_salt("animation_clip")
            .selected_text(names.get(active).cloned().unwrap_or_default())
            .width(190.0)
            .show_ui(ui, |ui| {
              for (index, name) in names.iter().enumerate() {
                ui.selectable_value(&mut active, index, name);
              }
            });
        });
        if Some(active) != scene.animation.clip {
          scene.play_animation(active);
        }
      }

      let duration = scene
        .active_animation()
        .map(|clip| clip.duration)
        .unwrap_or(0.0);
      let duration = duration.max(0.001);
      let key_times = keyframe_times(scene, selected);

      ui.horizontal(|ui| {
        if ui
          .button("⏮")
          .on_hover_text("Restart from the first keyframe")
          .clicked()
        {
          scene.animation.time = 0.0;
          scene.animation.playing = true;
        }

        if !key_times.is_empty() {
          let previous = key_times
            .iter()
            .rev()
            .find(|&&time| time < scene.animation.time - 1e-4)
            .copied()
            .unwrap_or(key_times[0]);
          let next = key_times
            .iter()
            .find(|&&time| time > scene.animation.time + 1e-4)
            .copied()
            .unwrap_or(*key_times.last().unwrap());

          if ui.button("⏪").on_hover_text("Previous keyframe").clicked() {
            scene.animation.time = previous;
            scene.animation.playing = false;
          }

          let playing = scene.animation.playing;
          if ui
            .button(if playing { "⏸" } else { "▶" })
            .on_hover_text(if playing { "Pause" } else { "Play" })
            .clicked()
          {
            if !playing && scene.animation.time >= duration {
              scene.animation.time = 0.0;
            }
            scene.animation.playing = !playing;
          }

          if ui.button("⏩").on_hover_text("Next keyframe").clicked() {
            scene.animation.time = next;
            scene.animation.playing = false;
          }

          let key = key_times
            .iter()
            .position(|&time| (time - scene.animation.time).abs() < 1e-3)
            .map(|index| index + 1)
            .unwrap_or(0);
          ui.label(format!("{:.2} / {:.2} s", scene.animation.time, duration));
          ui.label(
            egui::RichText::new(format!("Key {key}/{}", key_times.len()))
              .small()
              .weak(),
          );
        } else {
          let playing = scene.animation.playing;
          if ui
            .button(if playing { "⏸" } else { "▶" })
            .on_hover_text(if playing { "Pause" } else { "Play" })
            .clicked()
          {
            if !playing && scene.animation.time >= duration {
              scene.animation.time = 0.0;
            }
            scene.animation.playing = !playing;
          }

          ui.label(format!("{:.2} / {:.2} s", scene.animation.time, duration));
        }
      });

      if visible(search, "Animation", "Time") {
        let mut time = scene.animation.time;
        if ui
          .add(
            egui::Slider::new(&mut time, 0.0..=duration)
              .show_value(false)
              .trailing_fill(true),
          )
          .changed()
        {
          scene.animation.time = time;
        }
      }

      ui.horizontal(|ui| {
        if visible(search, "Animation", "Speed") {
          ui.label("Speed");
          ui.add(
            egui::DragValue::new(&mut scene.animation.speed)
              .range(0.0..=4.0)
              .speed(0.01)
              .fixed_decimals(2),
          );
        }
        if visible(search, "Animation", "Loop") {
          ui.checkbox(&mut scene.animation.looping, "Loop");
        }
      });

      if let Some(clip) = scene.active_animation() {
        let targets = clip
          .channels
          .iter()
          .filter(|channel| channel.node == selected)
          .count();
        ui.label(
          egui::RichText::new(format!(
            "{} channels · {targets} on this actor",
            clip.channels.len()
          ))
          .small()
          .weak(),
        );
      }
    });
}

fn draw_inspector(
  ui: &mut egui::Ui,
  entity: &mut Entity,
  defaults: Transform,
  material_defaults: Option<MaterialDefaults>,
  search: &str,
  mesh_summary: Option<(u32, u32)>,
) -> bool {
  let mut deselect = false;

  if section_visible(
    search,
    "Transform",
    &["Position", "Rotation", "Scale", "Angular Velocity"],
  ) {
    egui::CollapsingHeader::new(egui::RichText::new("Transform").strong())
      .id_salt("transform")
      .default_open(true)
      .show(ui, |ui| {
        egui::Grid::new("transform_grid")
          .num_columns(3)
          .spacing([8.0, 4.0])
          .striped(true)
          .show(ui, |ui| {
            if visible(search, "Transform", "Position") {
              vector_row(
                ui,
                "Position",
                &mut entity.transform.position,
                0.1,
                defaults.position,
                1.0,
              );
            }
            if visible(search, "Transform", "Rotation") {
              vector_row(
                ui,
                "Rotation",
                &mut entity.transform.rotation,
                1.0,
                defaults.rotation,
                f32::to_degrees(1.0),
              );
            }
            if visible(search, "Transform", "Scale") {
              vector_row(
                ui,
                "Scale",
                &mut entity.transform.scale,
                0.05,
                defaults.scale,
                1.0,
              );
            }
            if visible(search, "Transform", "Angular Velocity") {
              vector_row(
                ui,
                "Angular Velocity",
                &mut entity.transform.angular_velocity,
                5.0,
                defaults.angular_velocity,
                f32::to_degrees(1.0),
              );
            }
          });
      });
  }

  if section_visible(search, "Mesh", &["Vertices", "Indices"]) {
    egui::CollapsingHeader::new(egui::RichText::new("Mesh").strong())
      .id_salt("mesh")
      .default_open(false)
      .show(ui, |ui| {
        egui::Grid::new("mesh_grid")
          .num_columns(2)
          .spacing([8.0, 4.0])
          .striped(true)
          .show(ui, |ui| match mesh_summary {
            Some((vertices, indices)) => {
              if visible(search, "Mesh", "Vertices") {
                ui.label("Vertices");
                ui.label(format!("{vertices}"));
                ui.end_row();
              }
              if visible(search, "Mesh", "Indices") {
                ui.label("Indices");
                ui.label(format!("{indices}"));
                ui.end_row();
              }
            }
            None => {
              ui.label(egui::RichText::new("No mesh attached").small().weak());
              ui.end_row();
            }
          });
      });
  }

  if let Some(light) = entity.light.as_mut()
    && section_visible(search, "Light", &["Color", "Intensity"])
  {
    egui::CollapsingHeader::new(egui::RichText::new("Point Light").strong())
      .id_salt("point_light")
      .default_open(true)
      .show(ui, |ui| {
        egui::Grid::new("point_light_grid")
          .num_columns(3)
          .spacing([8.0, 4.0])
          .striped(true)
          .show(ui, |ui| {
            if visible(search, "Light", "Color") {
              ui.label(egui::RichText::new("Color").color(egui::Color32::from_rgb(168, 168, 172)));
              let mut rgb = light.color.to_array();
              if ui.color_edit_button_rgb(&mut rgb).changed() {
                light.color = Vec3::from_array(rgb);
              }
              reset_cell(ui, false);
              ui.end_row();
            }
            if visible(search, "Light", "Intensity") {
              ui.label(
                egui::RichText::new("Intensity").color(egui::Color32::from_rgb(168, 168, 172)),
              );
              ui.add(
                egui::DragValue::new(&mut light.intensity)
                  .range(0.0..=500.0)
                  .speed(0.5)
                  .fixed_decimals(1),
              );
              reset_cell(ui, light.intensity == 1.0);
              ui.end_row();
            }
          });
      });
  }

  if section_visible(
    search,
    "Material",
    &[
      "Shader",
      "Base Color",
      "Opacity",
      "Roughness",
      "Metallic",
      "Alpha Mode",
      "Alpha Cutoff",
      "Double Sided",
      "Transmission",
      "Normal Scale",
      "Emissive Color",
      "Emissive Strength",
      "Clearcoat",
      "Clearcoat Roughness",
      "Textures",
    ],
  ) {
    egui::CollapsingHeader::new(egui::RichText::new("Material").strong())
      .id_salt("material")
      .default_open(true)
      .show(ui, |ui| {
        let Some(material) = entity.material.clone() else {
          ui.label(
            egui::RichText::new("This actor has no material.")
              .small()
              .weak(),
          );
          return;
        };
        let defaults = material_defaults.unwrap_or(MaterialDefaults {
          base_color: [1.0, 1.0, 1.0, 1.0],
          roughness: 0.5,
          metallic: 0.0,
          normal_scale: 1.0,
          transmission: 0.0,
          emissive_factor: [0.0, 0.0, 0.0],
          emissive_strength: 1.0,
          clearcoat: 0.0,
          clearcoat_roughness: 0.0,
          alpha_mode: AlphaMode::Opaque,
          alpha_cutoff: 0.5,
          double_sided: false,
        });
        draw_material(ui, &material, defaults, search);
      });
  }

  ui.add_space(4.0);
  ui.horizontal(|ui| {
    ui.label(
      egui::RichText::new(format!(
        "World Position  ({:.2}, {:.2}, {:.2})",
        entity.global_transform.w_axis.x,
        entity.global_transform.w_axis.y,
        entity.global_transform.w_axis.z
      ))
      .small()
      .color(egui::Color32::from_rgb(150, 150, 155)),
    );
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
      if ui
        .small_button("Deselect")
        .on_hover_text("Clear the current selection")
        .clicked()
      {
        deselect = true;
      }
    });
  });

  deselect
}

fn draw_material(
  ui: &mut egui::Ui,
  material: &Rc<RefCell<Material>>,
  defaults: MaterialDefaults,
  search: &str,
) {
  let mut material = material.borrow_mut();

  if visible(search, "Material", "Shader") {
    ui.horizontal(|ui| {
      ui.label(egui::RichText::new("Shader").color(egui::Color32::from_rgb(168, 168, 172)));
      egui::ComboBox::from_id_salt("material_shader")
        .selected_text(material.shader_name.clone())
        .width(150.0)
        .show_ui(ui, |ui| {
          for name in ["pbr", "unlit", "skybox"] {
            ui.selectable_value(&mut material.shader_name, name.to_string(), name);
          }
        });
    });
  }

  let material_name = if material.name.is_empty() {
    "<unnamed>"
  } else {
    material.name.as_str()
  };
  ui.label(
    egui::RichText::new(material_name)
      .small()
      .color(egui::Color32::from_rgb(140, 140, 145)),
  );

  egui::Grid::new("material_grid")
    .num_columns(3)
    .spacing([8.0, 4.0])
    .striped(true)
    .show(ui, |ui| {
      if visible(search, "Material", "Base Color") {
        ui.label(egui::RichText::new("Base Color").color(egui::Color32::from_rgb(168, 168, 172)));
        let mut rgb = [
          material.base_color[0],
          material.base_color[1],
          material.base_color[2],
        ];
        if ui.color_edit_button_rgb(&mut rgb).changed() {
          material.base_color[0] = rgb[0];
          material.base_color[1] = rgb[1];
          material.base_color[2] = rgb[2];
        }
        let is_default = rgb
          != [
            defaults.base_color[0],
            defaults.base_color[1],
            defaults.base_color[2],
          ];
        if reset_cell(ui, is_default) {
          material.base_color[0] = defaults.base_color[0];
          material.base_color[1] = defaults.base_color[1];
          material.base_color[2] = defaults.base_color[2];
        }
        ui.end_row();
      }

      if visible(search, "Material", "Opacity") {
        ui.label(egui::RichText::new("Opacity").color(egui::Color32::from_rgb(168, 168, 172)));
        let mut alpha = material.base_color[3];
        if ui
          .add(
            egui::DragValue::new(&mut alpha)
              .range(0.0..=1.0)
              .speed(0.005)
              .fixed_decimals(2),
          )
          .changed()
        {
          material.base_color[3] = alpha;
          if alpha < 0.999 && material.alpha_mode == AlphaMode::Opaque {
            material.alpha_mode = AlphaMode::Blend;
          } else if alpha >= 0.999
            && material.alpha_mode == AlphaMode::Blend
            && material.transmission <= 0.0
          {
            material.alpha_mode = AlphaMode::Opaque;
          }
        }
        if reset_cell(ui, (alpha - defaults.base_color[3]).abs() > 0.001) {
          material.base_color[3] = defaults.base_color[3];
          if defaults.base_color[3] < 0.999 || material.transmission > 0.0 {
            material.alpha_mode = AlphaMode::Blend;
          } else {
            material.alpha_mode = AlphaMode::Opaque;
          }
        }
        ui.end_row();
      }

      if visible(search, "Material", "Roughness") {
        ui.label(egui::RichText::new("Roughness").color(egui::Color32::from_rgb(168, 168, 172)));
        ui.add(
          egui::DragValue::new(&mut material.roughness)
            .range(0.04..=1.0)
            .speed(0.005)
            .fixed_decimals(2),
        )
        .on_hover_text("Blurs specular reflections. Try Metallic = 1.0 to see it clearly.");
        let changed = reset_cell(ui, (material.roughness - defaults.roughness).abs() > 0.001);
        if changed {
          material.roughness = defaults.roughness;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Metallic") {
        ui.label(egui::RichText::new("Metallic").color(egui::Color32::from_rgb(168, 168, 172)));
        ui.add(
          egui::DragValue::new(&mut material.metallic)
            .range(0.0..=1.0)
            .speed(0.005)
            .fixed_decimals(2),
        )
        .on_hover_text("0 = dielectric, 1 = metal.");
        let changed = reset_cell(ui, (material.metallic - defaults.metallic).abs() > 0.001);
        if changed {
          material.metallic = defaults.metallic;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Alpha Mode") {
        ui.label(egui::RichText::new("Alpha Mode").color(egui::Color32::from_rgb(168, 168, 172)));
        let mut mode = material.alpha_mode;
        egui::ComboBox::from_id_salt("material_alpha_mode")
          .selected_text(format!("{mode:?}"))
          .width(120.0)
          .show_ui(ui, |ui| {
            for option in [AlphaMode::Opaque, AlphaMode::Mask, AlphaMode::Blend] {
              ui.selectable_value(&mut mode, option, format!("{option:?}"));
            }
          });
        if mode != material.alpha_mode {
          material.alpha_mode = mode;
          if mode == AlphaMode::Blend
            && material.base_color[3] >= 0.999
            && material.transmission <= 0.0
          {
            material.base_color[3] = 0.5;
          }
        }
        if reset_cell(ui, material.alpha_mode != defaults.alpha_mode) {
          material.alpha_mode = defaults.alpha_mode;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Alpha Cutoff") {
        ui.label(egui::RichText::new("Alpha Cutoff").color(egui::Color32::from_rgb(168, 168, 172)));
        ui.add_enabled(
          material.alpha_mode == AlphaMode::Mask,
          egui::DragValue::new(&mut material.alpha_cutoff)
            .range(0.0..=1.0)
            .speed(0.005)
            .fixed_decimals(2),
        )
        .on_hover_text("Only used by the Mask alpha mode.");
        if reset_cell(
          ui,
          (material.alpha_cutoff - defaults.alpha_cutoff).abs() > 0.001,
        ) {
          material.alpha_cutoff = defaults.alpha_cutoff;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Double Sided") {
        ui.label(egui::RichText::new("Double Sided").color(egui::Color32::from_rgb(168, 168, 172)));
        let mut double_sided = material.double_sided;
        if ui.checkbox(&mut double_sided, "").changed() {
          material.double_sided = double_sided;
        }
        if reset_cell(ui, material.double_sided != defaults.double_sided) {
          material.double_sided = defaults.double_sided;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Transmission") {
        ui.label(egui::RichText::new("Transmission").color(egui::Color32::from_rgb(168, 168, 172)));
        ui.add(
          egui::DragValue::new(&mut material.transmission)
            .range(0.0..=1.0)
            .speed(0.005)
            .fixed_decimals(2),
        )
        .on_hover_text("KHR_materials_transmission. Approximated with alpha blending.");
        if reset_cell(
          ui,
          (material.transmission - defaults.transmission).abs() > 0.001,
        ) {
          material.transmission = defaults.transmission;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Normal Scale") {
        ui.label(egui::RichText::new("Normal Scale").color(egui::Color32::from_rgb(168, 168, 172)));
        ui.add(
          egui::DragValue::new(&mut material.normal_scale)
            .range(0.0..=2.0)
            .speed(0.005)
            .fixed_decimals(2),
        )
        .on_hover_text(
          "glTF normalTexture.scale: 0 flattens the normal map, 1 keeps it at full strength.",
        );
        if reset_cell(
          ui,
          (material.normal_scale - defaults.normal_scale).abs() > 0.001,
        ) {
          material.normal_scale = defaults.normal_scale;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Clearcoat") {
        ui.label(egui::RichText::new("Clearcoat").color(egui::Color32::from_rgb(168, 168, 172)));
        ui.add(
          egui::DragValue::new(&mut material.clearcoat)
            .range(0.0..=1.0)
            .speed(0.005)
            .fixed_decimals(2),
        )
        .on_hover_text("KHR_materials_clearcoat layer intensity.");
        if reset_cell(ui, (material.clearcoat - defaults.clearcoat).abs() > 0.001) {
          material.clearcoat = defaults.clearcoat;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Clearcoat Roughness") {
        ui.label(
          egui::RichText::new("Clearcoat Roughness").color(egui::Color32::from_rgb(168, 168, 172)),
        );
        ui.add(
          egui::DragValue::new(&mut material.clearcoat_roughness)
            .range(0.0..=1.0)
            .speed(0.005)
            .fixed_decimals(2),
        )
        .on_hover_text("KHR_materials_clearcoat layer roughness.");
        if reset_cell(
          ui,
          (material.clearcoat_roughness - defaults.clearcoat_roughness).abs() > 0.001,
        ) {
          material.clearcoat_roughness = defaults.clearcoat_roughness;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Emissive Color") {
        ui.label(
          egui::RichText::new("Emissive Color").color(egui::Color32::from_rgb(168, 168, 172)),
        );
        let mut rgb = material.emissive_factor;
        if ui.color_edit_button_rgb(&mut rgb).changed() {
          material.emissive_factor = rgb;
        }
        let is_default = rgb
          != [
            defaults.emissive_factor[0],
            defaults.emissive_factor[1],
            defaults.emissive_factor[2],
          ];
        if reset_cell(ui, is_default) {
          material.emissive_factor = defaults.emissive_factor;
        }
        ui.end_row();
      }

      if visible(search, "Material", "Emissive Strength") {
        ui.label(
          egui::RichText::new("Emissive Strength").color(egui::Color32::from_rgb(168, 168, 172)),
        );
        ui.add(
          egui::DragValue::new(&mut material.emissive_strength)
            .range(0.0..=10.0)
            .speed(0.01)
            .fixed_decimals(2),
        )
        .on_hover_text("KHR_materials_emissive_strength multiplier.");
        if reset_cell(
          ui,
          (material.emissive_strength - defaults.emissive_strength).abs() > 0.001,
        ) {
          material.emissive_strength = defaults.emissive_strength;
        }
        ui.end_row();
      }
    });

  if visible(search, "Material", "Textures") {
    ui.add_space(4.0);
    ui.label(
      egui::RichText::new("Textures")
        .small()
        .color(egui::Color32::from_rgb(140, 140, 145)),
    );
    egui::Grid::new("texture_grid")
      .num_columns(2)
      .spacing([8.0, 2.0])
      .show(ui, |ui| {
        for (label, texture) in [
          ("Albedo", material.albedo.as_ref()),
          ("Normal", material.normal.as_ref()),
          ("Metal/Rough", material.metallic_roughness.as_ref()),
          ("Ambient Occlusion", material.ao.as_ref()),
          ("Emissive", material.emissive.as_ref()),
        ] {
          ui.label(label);
          if let Some(texture) = texture {
            ui.colored_label(
              egui::Color32::from_rgb(120, 210, 120),
              format!("{}×{}", texture.image.width, texture.image.height),
            );
          } else {
            ui.colored_label(egui::Color32::GRAY, "default");
          }
          ui.end_row();
        }
      });
  }
}

fn section_visible(query: &str, section: &str, rows: &[&str]) -> bool {
  query.trim().is_empty()
    || query_matches(query, section)
    || rows.iter().any(|row| query_matches(query, row))
}

fn visible(query: &str, section: &str, row: &str) -> bool {
  query.trim().is_empty() || query_matches(query, section) || query_matches(query, row)
}

fn query_matches(query: &str, text: &str) -> bool {
  let query = query.trim().to_ascii_lowercase();
  query.is_empty() || text.to_ascii_lowercase().contains(&query)
}

fn vector_row(
  ui: &mut egui::Ui,
  label: &str,
  value: &mut Vec3,
  speed: f64,
  default: Vec3,
  display_scale: f32,
) {
  ui.label(egui::RichText::new(label).color(egui::Color32::from_rgb(168, 168, 172)));

  let mut shown = value.to_array().map(|component| component * display_scale);
  ui.horizontal(|ui| {
    for component in &mut shown {
      ui.add(
        egui::DragValue::new(component)
          .speed(speed)
          .fixed_decimals(3),
      );
    }
  });
  *value = Vec3::from_array(shown.map(|component| component / display_scale));

  let default_shown = default
    .to_array()
    .map(|component| component * display_scale);
  if reset_cell(ui, shown != default_shown) {
    *value = default;
  }
  ui.end_row();
}

fn reset_cell(ui: &mut egui::Ui, enabled: bool) -> bool {
  ui.add_enabled(
    enabled,
    egui::Button::new(egui::RichText::new("↺").size(11.0)).frame(false),
  )
  .on_hover_text("Reset to default")
  .clicked()
}

fn install_fonts(ctx: &egui::Context) {
  let path = basis::asset("fonts/JetBrainsMonoNF/JetBrainsMonoNerdFont-Regular.ttf");
  let Ok(bytes) = std::fs::read(path) else {
    return;
  };

  let mut fonts = egui::FontDefinitions::default();
  fonts.font_data.insert(
    "jetbrains".to_owned(),
    std::sync::Arc::new(egui::FontData::from_owned(bytes)),
  );
  for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
    fonts
      .families
      .entry(family)
      .or_default()
      .insert(0, "jetbrains".to_owned());
  }
  ctx.set_fonts(fonts);
}
