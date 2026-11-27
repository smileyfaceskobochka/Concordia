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
use egui_ash_renderer::{DynamicRendering, Options, RenderMode, Renderer};
use machina::{CommandBuffer, Context, ImageView, RenderTarget, vk};
use memoria::{AlphaMode, Material};
use petra::winit::window::Window;
use scaena::{Entity, Light, LightKind, Scene, Transform};

/// Per-frame values shown by the stats window.
pub struct DebugStats<'a> {
  pub fps: f32,
  pub frame_time: f32,
  pub draw_calls: u32,
  pub vertex_count: u32,
  /// Per-pass GPU milliseconds from the previous frame's timestamp queries:
  /// `[shadow, scene, ui, composite]`.
  pub gpu_pass_ms: &'a [f32; 4],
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
  /// Result of the last save action, shown next to the save buttons.
  save_status: Option<Result<String, String>>,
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
    apply_editor_theme(&egui);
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
      RenderMode::DynamicRendering(DynamicRendering {
        color_attachment_format: vk::Format::R8G8B8A8_SRGB,
        depth_attachment_format: None,
        stencil_attachment_format: None,
      }),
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
      save_status: None,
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

    // egui re-runs every frame so the readouts stay live.  Its texture
    // deltas (font-atlas glyph uploads) go through a synchronous queue drain,
    // which is only affordable because the fonts disable subpixel binning:
    // without new glyph bitmap variants the atlas never rebuilds and deltas
    // are rare (see `install_fonts`).
    {
      let raw_input = self.state.take_egui_input(window);
      let egui = self.egui.clone();
      let show_ui = std::env::var_os("CONCORDIA_NO_UI").is_none();
      let output = egui.run_ui(raw_input, |ui| {
        if show_ui {
          self.stats_window(ui, &mut stats);
          if std::env::var_os("CONCORDIA_NO_INSPECTOR").is_none() {
            self.inspector_window(ui, scene, stats.gpu_name, *stats.exposure);
          }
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
    }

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
  ///
  /// Dynamic rendering: the caller transitions the target's colour image
  /// into `COLOR_ATTACHMENT_OPTIMAL` (and back) around this call.
  pub fn record_ui(&mut self, command_buffer: &CommandBuffer) -> Result<()> {
    let extent = self.target.extent();
    command_buffer.begin_rendering(
      Some(self.target.color_view().raw()),
      [0.0, 0.0, 0.0, 0.0],
      None,
      0.0,
      extent,
    );
    command_buffer.set_viewport(extent);
    command_buffer.set_scissor(extent);

    // The primitives are kept: drawing the last tessellation again on any
    // frame that skipped a re-run keeps the UI target from sampling empty
    // (which would blink the overlay off).
    if !self.primitives.is_empty() {
      self.renderer.cmd_draw(
        command_buffer.raw(),
        extent,
        self.pixels_per_point,
        &self.primitives,
      )?;
    }

    command_buffer.end_rendering();
    Ok(())
  }

  fn stats_window(&mut self, ui: &mut egui::Ui, stats: &mut DebugStats<'_>) {
    egui::Window::new("Concordia Telemetry")
      .fixed_pos(egui::pos2(10.0, 10.0))
      .title_bar(false)
      .resizable(false)
      .collapsible(false)
      .show(ui.ctx(), |ui| {
        ui.set_min_width(330.0);
        ui.horizontal(|ui| {
          ui.label(
            egui::RichText::new("CONCORDIA")
              .strong()
              .color(egui::Color32::from_rgb(86, 205, 190)),
          );
          ui.label(egui::RichText::new("LIVE TELEMETRY").small().weak());
          ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (state, color) = if *stats.capture_mouse {
              ("FLY", egui::Color32::from_rgb(239, 177, 86))
            } else {
              ("EDIT", egui::Color32::from_rgb(132, 190, 210))
            };
            ui.label(egui::RichText::new(state).small().strong().color(color));
          });
        });

        ui.add_space(7.0);
        ui.horizontal(|ui| {
          telemetry_metric(ui, "FPS", &format!("{:.0}", stats.fps));
          telemetry_metric(ui, "FRAME", &format!("{:.2} ms", stats.frame_time));
          telemetry_metric(ui, "DRAWS", &stats.draw_calls.to_string());
        });

        egui::CollapsingHeader::new("Frame diagnostics")
          .id_salt("telemetry_frame_diagnostics")
          .default_open(false)
          .show(ui, |ui| {
            egui::Grid::new("telemetry_frame_grid")
              .num_columns(2)
              .spacing([18.0, 4.0])
              .show(ui, |ui| {
                ui.label("Vertices");
                ui.monospace(stats.vertex_count.to_string());
                ui.end_row();
                for (name, value) in [
                  ("Shadow", stats.gpu_pass_ms[0]),
                  ("Scene", stats.gpu_pass_ms[1]),
                  ("UI", stats.gpu_pass_ms[2]),
                  ("Composite", stats.gpu_pass_ms[3]),
                ] {
                  ui.label(name);
                  ui.monospace(format!("{value:.2} ms"));
                  ui.end_row();
                }
              });
          });

        egui::CollapsingHeader::new("Camera & display")
          .id_salt("telemetry_camera_display")
          .default_open(true)
          .show(ui, |ui| {
            ui.horizontal(|ui| {
              ui.label("Position");
              ui.monospace(format!(
                "{:.1}  {:.1}  {:.1}",
                stats.camera_pos.x, stats.camera_pos.y, stats.camera_pos.z
              ));
            });
            ui.horizontal(|ui| {
              ui.label("GPU");
              ui.label(egui::RichText::new(stats.gpu_name).small().weak());
            });
            ui.horizontal(|ui| {
              ui.label("Output");
              ui.label(egui::RichText::new(stats.output).small().weak());
            });
            ui.add(
              egui::Slider::new(stats.exposure, 0.05..=4.0)
                .logarithmic(true)
                .text("Exposure"),
            );
          });

        egui::CollapsingHeader::new("Navigation")
          .id_salt("telemetry_navigation")
          .default_open(false)
          .show(ui, |ui| {
            ui.add(egui::Slider::new(stats.camera_speed, 0.1..=50.0).text("Move speed"));
            ui.add(egui::Slider::new(stats.camera_sensitivity, 0.01..=1.0).text("Sensitivity"));
            if !*stats.capture_mouse {
              if ui.button("Enter fly mode").clicked() {
                *stats.capture_mouse = true;
              }
            } else {
              ui.colored_label(
                egui::Color32::from_rgb(239, 177, 86),
                "Fly mode active · Esc to release",
              );
            }
          });
      });
  }

  fn inspector_window(
    &mut self,
    ui: &mut egui::Ui,
    scene: &mut Scene,
    gpu_name: &str,
    exposure: f32,
  ) {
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

        ui.add_space(2.0);
        ui.horizontal(|ui| {
          let save = ui
            .add_enabled(
              !scene.is_empty(),
              egui::Button::new(egui::RichText::new("Save scene").small()),
            )
            .on_hover_text("Write the current scene to assets/scenes/<name>.scn.ron as pretty RON")
            .clicked();
          if save {
            self.save_status =
              Some(save_scene_now(scene, exposure).map_err(|error| format!("{error:#}")));
          }
          self.save_status_label(ui);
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
            &mut self.save_status,
          );
        }
        if deselect {
          self.selected_entity = None;
        }
      });
  }

  /// Show the result of the last save action, if any.
  fn save_status_label(&self, ui: &mut egui::Ui) {
    let Some(status) = &self.save_status else {
      return;
    };
    let (text, color) = match status {
      Ok(path) => (path.clone(), egui::Color32::from_rgb(120, 210, 120)),
      Err(error) => (error.clone(), egui::Color32::from_rgb(230, 120, 120)),
    };
    ui.label(egui::RichText::new(text).small().color(color));
  }
}

fn apply_editor_theme(context: &egui::Context) {
  context.set_theme(egui::Theme::Dark);
  context.style_mut_of(egui::Theme::Dark, |style| {
    let visuals = &mut style.visuals;
    visuals.dark_mode = true;
    visuals.override_text_color = Some(egui::Color32::from_rgb(224, 232, 234));
    visuals.weak_text_color = Some(egui::Color32::from_rgb(135, 151, 156));
    visuals.window_fill = egui::Color32::from_rgb(21, 29, 33);
    visuals.panel_fill = egui::Color32::from_rgb(21, 29, 33);
    visuals.extreme_bg_color = egui::Color32::from_rgb(13, 19, 22);
    visuals.faint_bg_color = egui::Color32::from_rgb(34, 45, 50);
    visuals.window_corner_radius = egui::CornerRadius::same(5);
    visuals.window_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(55, 74, 80));
    visuals.selection.bg_fill = egui::Color32::from_rgb(40, 100, 103);
    visuals.selection.stroke.color = egui::Color32::from_rgb(220, 241, 238);
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(35, 48, 53);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(45, 66, 70);
    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(37, 100, 101);
    visuals.widgets.open.bg_fill = egui::Color32::from_rgb(37, 100, 101);
    visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(21, 29, 33);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(3);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(3);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(3);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(3);
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.visuals.striped = true;
  });
}

fn telemetry_metric(ui: &mut egui::Ui, label: &str, value: &str) {
  egui::Frame::new()
    .fill(egui::Color32::from_rgb(29, 41, 46))
    .inner_margin(egui::Margin::symmetric(8, 5))
    .corner_radius(3)
    .show(ui, |ui| {
      ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).small().weak());
        ui.label(egui::RichText::new(value).monospace().strong());
      });
    });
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
  save_status: &mut Option<Result<String, String>>,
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
        draw_material(ui, &material, defaults, search, save_status);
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
  save_status: &mut Option<Result<String, String>>,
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

  ui.add_space(2.0);
  ui.horizontal(|ui| {
    if ui
      .small_button("Save material")
      .on_hover_text("Write this material to assets/materials/<id>.mat.ron as pretty RON")
      .clicked()
    {
      *save_status = Some(save_material_now(&material).map_err(|error| format!("{error:#}")));
    }
  });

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

/// The name given to saved scenes; the runtime scene graph carries no
/// scene-level name, so saved files always start from this one.
const SAVED_SCENE_NAME: &str = "Saved Scene";

/// Serialize the runtime scene into a `tabula::SceneDocument` and write it to
/// `assets/scenes/<name>.scn.ron`; returns the path for the status line.
fn save_scene_now(scene: &Scene, exposure: f32) -> Result<String> {
  let document = scene_document(scene, exposure);
  let path = basis::asset(format!(
    "scenes/{}.scn.ron",
    sanitize_file_name(&document.name)
  ));
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent)
      .with_context(|| format!("failed to create {}", parent.display()))?;
  }
  tabula::save_file(&document, &path)?;
  Ok(path.display().to_string())
}

/// Write one runtime material to `assets/materials/<id>.mat.ron`; returns the
/// path for the status line.
fn save_material_now(material: &Material) -> Result<String> {
  let id = if material.name.is_empty() {
    "material"
  } else {
    material.name.as_str()
  };
  let path = basis::asset(format!("materials/{}.mat.ron", sanitize_file_name(id)));
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent)
      .with_context(|| format!("failed to create {}", parent.display()))?;
  }
  tabula::save_material_file(&path, &material_def(material, id.to_string()))?;
  Ok(path.display().to_string())
}

/// Build a `tabula::SceneDocument` from the runtime scene graph.
///
/// What can be reconstructed: node names, transforms (rotations are stored in
/// radians at runtime and saved back in degrees), visibility, mesh/material
/// references, lights and the material registry (one entry per unique
/// material, named after the material).  What cannot: colliders (they live in
/// `physica`, outside the scene graph), glTF model imports (they were already
/// expanded into plain nodes) and texture paths (not retained at runtime), so
/// saved meshes reference the `cube` primitive and saved materials carry
/// factors only.
fn scene_document(scene: &Scene, exposure: f32) -> tabula::SceneDocument {
  let mut materials = MaterialCollector::default();
  for entity in scene.entities() {
    if let Some(material) = &entity.material {
      materials.record(material);
    }
  }

  let nodes = (0..scene.len())
    .filter(|&index| scene.entities()[index].parent.is_none())
    .map(|index| node_def(scene, index, &materials))
    .collect();

  tabula::SceneDocument {
    name: SAVED_SCENE_NAME.to_string(),
    scene: tabula::SceneSettings {
      exposure: Some(exposure),
      background: None,
    },
    camera: tabula::CameraDef::default(),
    environment: tabula::EnvironmentDef::default(),
    materials: materials.defs,
    meshes: Vec::new(),
    nodes,
  }
}

/// Recursively turn a runtime node into its scene-format definition.
fn node_def(scene: &Scene, index: usize, materials: &MaterialCollector) -> tabula::NodeDef {
  let entity = &scene.entities()[index];
  let transform = &entity.transform;
  let to_degrees = |value: Vec3| value.to_array().map(f32::to_degrees);

  tabula::NodeDef {
    name: entity.name.clone(),
    visible: entity.visible,
    transform: tabula::TransformDef {
      // Identity values are omitted so saved scenes stay readable.
      position: (transform.position != Vec3::ZERO).then_some(transform.position.to_array()),
      rotation: (transform.rotation != Vec3::ZERO).then(|| to_degrees(transform.rotation)),
      scale: (transform.scale != Vec3::ONE).then_some(transform.scale.to_array()),
      angular_velocity: (transform.angular_velocity != Vec3::ZERO)
        .then(|| to_degrees(transform.angular_velocity)),
    },
    mesh: entity.mesh.as_ref().map(|_| tabula::MeshRefDef {
      // Runtime meshes carry no name, and the text loader only re-creates
      // procedural primitives; glTF meshes cannot round-trip.  Saved meshes
      // therefore fall back to the `cube` primitive — see `scene_document`
      // for the limitations.
      primitive: Some("cube".to_string()),
      material: entity
        .material
        .as_ref()
        .map(|material| materials.ids[&(Rc::as_ptr(material) as usize)].clone()),
      cast_shadows: Some(entity.cast_shadows),
    }),
    model: None,
    light: entity.light.as_ref().map(light_def),
    collider: None,
    children: entity
      .children
      .iter()
      .map(|&child| node_def(scene, child, materials))
      .collect(),
  }
}

/// Convert a runtime light into its scene-format definition.
fn light_def(light: &Light) -> tabula::LightDef {
  let spot = light.kind == LightKind::Spot;
  tabula::LightDef {
    kind: Some(match light.kind {
      LightKind::Directional => tabula::LightKindDef::Directional,
      LightKind::Point => tabula::LightKindDef::Point,
      LightKind::Spot => tabula::LightKindDef::Spot,
    }),
    color: Some(light.color.to_array()),
    intensity: Some(light.intensity),
    range: Some(light.range),
    // Cone angles only apply to spot lights; zero elsewhere is noise.
    inner: spot.then_some(light.inner_degrees),
    outer: spot.then_some(light.outer_degrees),
    cast_shadows: light.cast_shadows,
    shadow_far: (light.shadow_far != 0.0).then_some(light.shadow_far),
    shadow_angular_size: (light.shadow_angular_size != 0.0)
      .then_some(light.shadow_angular_size),
    shadow_penumbra_max: (light.shadow_penumbra_max != 0.0)
      .then_some(light.shadow_penumbra_max),
  }
}

/// Convert a runtime material into its scene-format definition.
fn material_def(material: &Material, id: String) -> tabula::MaterialDef {
  tabula::MaterialDef {
    id,
    shader: Some(material.shader_name.clone()),
    albedo: Some(material.base_color),
    // Texture paths are not retained by the runtime assets.
    albedo_map: None,
    normal_map: None,
    metallic_roughness_map: None,
    ao_map: None,
    emissive_map: None,
    emissive: Some(material.emissive_factor),
    emissive_power: Some(material.emissive_strength),
    roughness: Some(material.roughness),
    metallic: Some(material.metallic),
    normal_scale: Some(material.normal_scale),
    transmission: Some(material.transmission),
    clearcoat: Some(material.clearcoat),
    clearcoat_roughness: Some(material.clearcoat_roughness),
    double_sided: Some(material.double_sided),
    alpha_cutoff: Some(material.alpha_cutoff),
    alpha: Some(match material.alpha_mode {
      AlphaMode::Opaque => tabula::AlphaModeDef::Opaque,
      AlphaMode::Mask => tabula::AlphaModeDef::Mask,
      AlphaMode::Blend => tabula::AlphaModeDef::Blend,
    }),
  }
}

/// Collects the unique materials of a scene, assigning fallback ids to
/// unnamed ones and de-duplicating the names.
#[derive(Default)]
struct MaterialCollector {
  /// Shared-pointer address -> saved material id.
  ids: HashMap<usize, String>,
  defs: Vec<tabula::MaterialDef>,
}

impl MaterialCollector {
  fn record(&mut self, material: &Rc<RefCell<Material>>) {
    let key = Rc::as_ptr(material) as usize;
    if self.ids.contains_key(&key) {
      return;
    }
    let borrowed = material.borrow();
    let id = unique_material_id(&borrowed, &self.ids, self.defs.len());
    self.ids.insert(key, id.clone());
    self.defs.push(material_def(&borrowed, id));
  }
}

/// The material's own name, or `material_<index>` when unnamed, with a
/// numeric suffix when the name is already taken by another material.
fn unique_material_id(material: &Material, taken: &HashMap<usize, String>, index: usize) -> String {
  let base = if material.name.is_empty() {
    format!("material_{index}")
  } else {
    material.name.clone()
  };
  let mut id = base.clone();
  let mut suffix = 2;
  while taken.values().any(|value| *value == id) {
    id = format!("{base}_{suffix}");
    suffix += 1;
  }
  id
}

/// Lowercase a name and replace everything outside `[a-z0-9-]` with `_`,
/// collapsing repeats, for use in generated file names.
fn sanitize_file_name(name: &str) -> String {
  let mut sanitized = String::new();
  for character in name.chars() {
    let character = character.to_ascii_lowercase();
    if character.is_ascii_alphanumeric() || character == '-' {
      sanitized.push(character);
    } else if !sanitized.is_empty() && !sanitized.ends_with('_') {
      sanitized.push('_');
    }
  }
  let trimmed = sanitized.trim_matches('_');
  if trimmed.is_empty() {
    "scene".to_string()
  } else {
    trimmed.to_string()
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

  // Disable egui's subpixel glyph binning: binned glyphs cache up to four
  // bitmaps per glyph, and readouts that change every frame (FPS, camera
  // position while flying) churn new bins until the font atlas crosses the
  // 80% fill ratio — at which point egui rebuilds the whole atlas
  // (re-rasterizing every glyph) and the full re-upload stalls the queue.
  // One bitmap per glyph keeps the atlas static, so moving readouts reuse
  // the same cached bitmaps and emit no texture deltas at all.
  let mut tweak = egui::FontTweak::default();
  tweak.subpixel_binning = Some(false);

  let mut fonts = egui::FontDefinitions::default();
  // egui's built-in defaults first (cheap Cow clones), then ours.
  for font in fonts.font_data.values_mut() {
    *font = std::sync::Arc::new(egui::FontData {
      tweak: tweak.clone(),
      ..font.as_ref().clone()
    });
  }
  fonts.font_data.insert(
    "jetbrains".to_owned(),
    std::sync::Arc::new(egui::FontData::from_owned(bytes).tweak(tweak)),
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
