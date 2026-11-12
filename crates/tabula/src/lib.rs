//! `tabula` — the Concordia scene format.
//!
//! Version 4 is node-oriented for authoring and component-oriented for
//! runtime data.  A scene declares nested nodes (the tree used by the editor,
//! serialization and relative transforms); each node carries component blocks
//! (`transform`, `mesh`, `model`, `collider`, `light`) that become ECS
//! components when the engine loads it.
//!
//! ```text
//! cscn 4
//!
//! scene "Cornell Box" {
//!   exposure = 1.0
//! }
//!
//! material "white" {
//!   albedo = [0.73, 0.73, 0.73]
//!   roughness = 0.85
//! }
//!
//! node "Root" {
//!   node "Floor" {
//!     transform {
//!       position = [0, -0.05, 0]
//!       scale = [5.1, 0.1, 5.1]
//!     }
//!     mesh {
//!       primitive = "cube"
//!       material = "white"
//!     }
//!   }
//! }
//! ```
//!
//! Values are numbers, booleans, quoted or bare strings, and bracketed
//! vectors: `[x, y, z]` for vectors and `[r, g, b, a]` for colours.  `#` and
//! `//` start comments.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail};
use basis::Vec3;

pub const FORMAT_VERSION: u32 = 4;

/// A single property value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
  Float(f32),
  Int(i64),
  Bool(bool),
  Str(String),
  /// Bracketed list.  Length is validated by the accessor, not the parser.
  Vector(Vec<f32>),
}

/// An unordered bag of properties with typed accessors.
#[derive(Clone, Debug, Default)]
pub struct Props {
  values: HashMap<String, Value>,
}

impl Props {
  pub fn get(&self, key: &str) -> Option<&Value> {
    self.values.get(key)
  }

  pub fn insert(&mut self, key: impl Into<String>, value: Value) {
    self.values.insert(key.into(), value);
  }

  pub fn is_empty(&self) -> bool {
    self.values.is_empty()
  }

  pub fn str(&self, key: &str) -> Option<&str> {
    match self.get(key) {
      Some(Value::Str(value)) => Some(value),
      _ => None,
    }
  }

  pub fn f32(&self, key: &str) -> Option<f32> {
    match self.get(key) {
      Some(Value::Float(value)) => Some(*value),
      Some(Value::Int(value)) => Some(*value as f32),
      _ => None,
    }
  }

  pub fn bool(&self, key: &str) -> Option<bool> {
    match self.get(key) {
      Some(Value::Bool(value)) => Some(*value),
      _ => None,
    }
  }

  pub fn vec3(&self, key: &str) -> Option<Vec3> {
    match self.get(key) {
      Some(Value::Vector(values)) if values.len() >= 3 => {
        Some(Vec3::new(values[0], values[1], values[2]))
      }
      _ => None,
    }
  }

  pub fn color(&self, key: &str) -> Option<[f32; 4]> {
    match self.get(key) {
      Some(Value::Vector(values)) => match values.as_slice() {
        [r, g, b] => Some([*r, *g, *b, 1.0]),
        [r, g, b, a] => Some([*r, *g, *b, *a]),
        _ => None,
      },
      _ => None,
    }
  }

  /// Accepts either a three- or four-component colour vector.
  pub fn vec3_or_color(&self, key: &str) -> Option<Vec3> {
    match self.get(key) {
      Some(Value::Vector(values)) if values.len() >= 3 => {
        Some(Vec3::new(values[0], values[1], values[2]))
      }
      _ => None,
    }
  }
}

/// A top-level resource definition (`material "white"`, `mesh "cube"`).
#[derive(Clone, Debug)]
pub struct Resource {
  pub id: String,
  pub props: Props,
}

/// A component block attached to a node.
#[derive(Clone, Debug)]
pub struct Component {
  pub kind: String,
  pub props: Props,
}

/// An authoring node.  Children are nested in the file.
#[derive(Clone, Debug)]
pub struct SceneNode {
  pub name: String,
  /// Node-level properties such as `visible = false`.
  pub props: Props,
  pub components: Vec<Component>,
  pub children: Vec<SceneNode>,
}

impl SceneNode {
  pub fn component(&self, kind: &str) -> Option<&Props> {
    self
      .components
      .iter()
      .find(|component| component.kind == kind)
      .map(|component| &component.props)
  }
}

/// A fully parsed scene file.
#[derive(Clone, Debug, Default)]
pub struct SceneDocument {
  pub format: u32,
  pub name: String,
  pub scene: Props,
  pub camera: Props,
  pub environment: Props,
  pub materials: Vec<Resource>,
  pub meshes: Vec<Resource>,
  pub nodes: Vec<SceneNode>,
}

impl SceneDocument {
  pub fn material(&self, id: &str) -> Option<&Resource> {
    self.materials.iter().find(|resource| resource.id == id)
  }

  pub fn mesh(&self, id: &str) -> Option<&Resource> {
    self.meshes.iter().find(|resource| resource.id == id)
  }
}

/// Parse a scene from a string.
pub fn parse_str(source: &str) -> Result<SceneDocument> {
  let mut format = 0u32;
  let mut seen_header = false;
  let mut root: Vec<Section> = Vec::new();
  let mut stack: Vec<Section> = Vec::new();

  for (index, raw_line) in source.lines().enumerate() {
    let line_number = index + 1;
    let line = strip_comment(raw_line).trim();
    if line.is_empty() {
      continue;
    }

    if !seen_header {
      let mut tokens = line.split_whitespace();
      if tokens.next() != Some("cscn") {
        bail!("line {line_number}: expected the `cscn 4` header");
      }
      format = tokens
        .next()
        .ok_or_else(|| anyhow!("line {line_number}: `cscn` needs a version"))?
        .parse::<u32>()
        .with_context(|| format!("line {line_number}: invalid scene version"))?;
      if format != FORMAT_VERSION {
        bail!("line {line_number}: unsupported scene version {format}, expected {FORMAT_VERSION}");
      }
      seen_header = true;
      continue;
    }

    if line == "}" {
      let section = stack
        .pop()
        .ok_or_else(|| anyhow!("line {line_number}: unexpected `}}`"))?;
      if let Some(parent) = stack.last_mut() {
        parent.children.push(section);
      } else {
        root.push(section);
      }
      continue;
    }

    if let Some(header) = line.strip_suffix('{') {
      let (kind, name) = parse_header(header.trim(), line_number)?;
      stack.push(Section {
        kind,
        name,
        props: Props::default(),
        children: Vec::new(),
      });
      continue;
    }

    let (key, value) = line
      .split_once('=')
      .ok_or_else(|| anyhow!("line {line_number}: expected `key = value` or a block"))?;
    let key = key.trim();
    validate_key(key, line_number)?;
    let value = parse_value(value.trim())
      .with_context(|| format!("line {line_number}: invalid value for `{key}`"))?;
    let current = stack
      .last_mut()
      .ok_or_else(|| anyhow!("line {line_number}: property outside a block"))?;
    current.props.insert(key, value);
  }

  if let Some(section) = stack.last() {
    bail!("unclosed `{}` block", section.kind);
  }
  if !seen_header {
    bail!("missing the `cscn 4` header");
  }

  build_document(format, root)
}

/// Parse a scene file from disk.
pub fn parse_file(path: impl AsRef<Path>) -> Result<SceneDocument> {
  let path = path.as_ref();
  let source = std::fs::read_to_string(path)
    .with_context(|| format!("failed to read scene {}", path.display()))?;
  parse_str(&source).with_context(|| format!("failed to parse scene {}", path.display()))
}

struct Section {
  kind: String,
  name: String,
  props: Props,
  children: Vec<Section>,
}

fn build_document(format: u32, root: Vec<Section>) -> Result<SceneDocument> {
  let mut document = SceneDocument {
    format,
    ..SceneDocument::default()
  };

  for section in root {
    match section.kind.as_str() {
      "scene" => {
        if !section.name.is_empty() {
          document.name = section.name;
        }
        if let Some(name) = section.props.str("name") {
          document.name = name.to_string();
        }
        document.scene = section.props;
      }
      "camera" => document.camera = section.props,
      "environment" => document.environment = section.props,
      "material" => {
        let id = required_name(&section, "material")?;
        document.materials.push(Resource {
          id,
          props: section.props,
        });
      }
      "mesh" => {
        let id = required_name(&section, "mesh")?;
        document.meshes.push(Resource {
          id,
          props: section.props,
        });
      }
      "node" => document.nodes.push(build_node(section)?),
      other => eprintln!("scene: ignoring unknown top-level block `{other}`"),
    }
  }

  if document.nodes.is_empty() {
    bail!("scene contains no `node` blocks");
  }

  Ok(document)
}

fn build_node(section: Section) -> Result<SceneNode> {
  let name = required_name(&section, "node")?;
  let mut components = Vec::new();
  let mut children = Vec::new();

  for child in section.children {
    match child.kind.as_str() {
      "node" => children.push(build_node(child)?),
      "transform" | "mesh" | "model" | "collider" | "light" => {
        components.push(Component {
          kind: child.kind,
          props: child.props,
        });
      }
      other => eprintln!("scene: ignoring unknown component `{other}` on node `{name}`"),
    }
  }

  Ok(SceneNode {
    name,
    props: section.props,
    components,
    children,
  })
}

fn required_name(section: &Section, kind: &str) -> Result<String> {
  if section.name.is_empty() {
    bail!("`{kind}` block needs a quoted name");
  }
  Ok(section.name.clone())
}

fn parse_header(input: &str, line: usize) -> Result<(String, String)> {
  let (kind, rest) = split_first(input);
  if kind.is_empty() || !is_identifier(kind) {
    bail!("line {line}: invalid block name `{kind}`");
  }

  let rest = rest.trim();
  let name = if rest.is_empty() {
    String::new()
  } else if rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2 {
    unescape(&rest[1..rest.len() - 1])
  } else {
    bail!("line {line}: block names must be quoted strings");
  };

  Ok((kind.to_string(), name))
}

fn split_first(input: &str) -> (&str, &str) {
  match input.find(char::is_whitespace) {
    Some(index) => (&input[..index], &input[index..]),
    None => (input, ""),
  }
}

fn validate_key(key: &str, line: usize) -> Result<()> {
  if key.is_empty() || !is_identifier(key) {
    bail!("line {line}: invalid property name `{key}`");
  }
  Ok(())
}

fn is_identifier(value: &str) -> bool {
  let mut characters = value.chars();
  matches!(characters.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
    && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Remove a `#` or `//` comment while respecting quoted strings.
fn strip_comment(line: &str) -> &str {
  let bytes = line.as_bytes();
  let mut quoted = false;
  let mut index = 0;
  while index < bytes.len() {
    match bytes[index] {
      b'"' => quoted = !quoted,
      b'#' if !quoted => return &line[..index],
      b'/' if !quoted && bytes.get(index + 1) == Some(&b'/') => return &line[..index],
      _ => {}
    }
    index += 1;
  }
  line
}

fn parse_value(raw: &str) -> Result<Value> {
  let raw = raw.trim();
  if raw.is_empty() {
    bail!("empty value");
  }

  if raw.starts_with('"') {
    if raw.len() < 2 || !raw.ends_with('"') {
      bail!("unterminated string");
    }
    return Ok(Value::Str(unescape(&raw[1..raw.len() - 1])));
  }

  if raw.starts_with('[') {
    if !raw.ends_with(']') {
      bail!("unterminated vector, expected `]`");
    }
    let inner = &raw[1..raw.len() - 1];
    let mut values = Vec::new();
    if !inner.trim().is_empty() {
      for component in inner.split(',') {
        values.push(
          component
            .trim()
            .parse::<f32>()
            .with_context(|| format!("`{}` is not a number", component.trim()))?,
        );
      }
    }
    if values.len() < 2 || values.len() > 4 {
      bail!("vectors need 2 to 4 components, found {}", values.len());
    }
    return Ok(Value::Vector(values));
  }

  if raw.eq_ignore_ascii_case("true") {
    return Ok(Value::Bool(true));
  }
  if raw.eq_ignore_ascii_case("false") {
    return Ok(Value::Bool(false));
  }

  if !raw.contains(['.', 'e', 'E'])
    && let Ok(integer) = raw.parse::<i64>()
  {
    return Ok(Value::Int(integer));
  }

  if let Ok(float) = raw.parse::<f32>() {
    return Ok(Value::Float(float));
  }

  // Bare words are strings, so `shader = pbr` and `body = static` work.
  Ok(Value::Str(raw.to_string()))
}

fn unescape(input: &str) -> String {
  let mut output = String::with_capacity(input.len());
  let mut characters = input.chars();
  while let Some(character) = characters.next() {
    if character != '\\' {
      output.push(character);
      continue;
    }
    match characters.next() {
      Some('n') => output.push('\n'),
      Some('t') => output.push('\t'),
      Some('"') => output.push('"'),
      Some('\\') => output.push('\\'),
      Some(other) => {
        output.push('\\');
        output.push(other);
      }
      None => output.push('\\'),
    }
  }
  output
}

#[cfg(test)]
mod tests {
  use super::*;

  const SAMPLE: &str = r#"
# a comment
cscn 4

scene "Cornell Box" {
  exposure = 1.25
}

camera "Main" {
  position = [0, 2.5, 2.3]
  target = [0, 2.4, 0]
  fov = 55
}

environment {
  skybox = false
  lighting = false
  gravity = [0, -9.81, 0]
}

material "white" {
  shader = pbr
  albedo = [0.73, 0.73, 0.73, 1]
  roughness = 0.85
}

mesh "cube" {
  primitive = "cube"
}

node "Root" {
  node "Floor" {
    visible = true
    transform {
      position = [0, -0.05, 0]
      scale = [5.1, 0.1, 5.1]
    }
    mesh {
      primitive = "cube"
      material = "white"
    }
    collider {
      body = static
    }
  }

  node "Light" {
    transform {
      position = [0, 4.86, 0.75]
    }
    light {
      kind = point
      color = [1, 0.95, 0.88]
      intensity = 35
    }
  }
}
"#;

  #[test]
  fn parses_nodes_components_and_values() {
    let document = parse_str(SAMPLE).unwrap();
    assert_eq!(document.format, 4);
    assert_eq!(document.name, "Cornell Box");
    assert_eq!(document.scene.f32("exposure"), Some(1.25));
    assert_eq!(
      document.camera.vec3("position"),
      Some(Vec3::new(0.0, 2.5, 2.3))
    );
    assert_eq!(document.environment.bool("lighting"), Some(false));
    assert_eq!(document.materials.len(), 1);
    assert_eq!(document.meshes.len(), 1);
    assert_eq!(document.nodes.len(), 1);

    let root = &document.nodes[0];
    assert_eq!(root.name, "Root");
    assert_eq!(root.children.len(), 2);

    let floor = &root.children[0];
    assert_eq!(floor.name, "Floor");
    assert_eq!(floor.props.bool("visible"), Some(true));
    let transform = floor.component("transform").unwrap();
    assert_eq!(transform.vec3("scale"), Some(Vec3::new(5.1, 0.1, 5.1)));
    let mesh = floor.component("mesh").unwrap();
    assert_eq!(mesh.str("material"), Some("white"));
    assert_eq!(mesh.str("primitive"), Some("cube"));
    assert_eq!(
      floor.component("collider").unwrap().str("body"),
      Some("static")
    );

    let light = &root.children[1];
    assert_eq!(
      light.component("light").unwrap().f32("intensity"),
      Some(35.0)
    );
    let material = document.material("white").unwrap();
    assert_eq!(material.props.f32("roughness"), Some(0.85));
    assert_eq!(
      material.props.color("albedo"),
      Some([0.73, 0.73, 0.73, 1.0])
    );
  }

  #[test]
  fn strips_comments_but_not_quoted_hashes() {
    let document = parse_str("cscn 4\nnode \"A#B\" {\n  visible = true # trailing\n}\n").unwrap();
    assert_eq!(document.nodes[0].name, "A#B");
    assert_eq!(document.nodes[0].props.bool("visible"), Some(true));
  }

  #[test]
  fn rejects_missing_header() {
    let error = parse_str("node \"A\" {\n}\n").unwrap_err();
    assert!(error.to_string().contains("cscn 4"));
  }

  #[test]
  fn rejects_unclosed_blocks() {
    let error = parse_str("cscn 4\nnode \"A\" {\n").unwrap_err();
    assert!(error.to_string().contains("unclosed"));
  }

  #[test]
  fn parses_the_shipped_scenes() {
    let scenes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/scenes");
    for name in ["cornell_box.cscn", "cornell_physics.cscn"] {
      let document =
        parse_file(scenes.join(name)).unwrap_or_else(|error| panic!("{name}: {error:#}"));
      assert!(!document.nodes.is_empty(), "{name} has no nodes");
      assert_eq!(document.environment.bool("lighting"), Some(false), "{name}");

      let lights: Vec<_> = document
        .nodes
        .iter()
        .flat_map(|node| node.children.iter())
        .filter_map(|node| node.component("light"))
        .collect();
      assert_eq!(lights.len(), 1, "{name} should have exactly one light");
      assert_eq!(lights[0].str("kind"), Some("point"));
      assert!(lights[0].f32("intensity").unwrap() > 0.0);
    }
  }

  #[test]
  fn rejects_properties_outside_blocks() {
    let error = parse_str("cscn 4\nexposure = 1\n").unwrap_err();
    assert!(error.to_string().contains("outside a block"));
  }
}
