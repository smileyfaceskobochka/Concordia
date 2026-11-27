//! `xtask` — offline asset tooling for Concordia.
//!
//! The engine embeds already-compiled SPIR-V so a normal Cargo build never
//! needs a shader compiler.  This task is the explicit, reproducible path for
//! regenerating that SPIR-V from the Slang shader sources:
//!
//! ```text
//! cargo run -p xtask -- shaders
//! cargo run -p xtask -- shaders --check
//! ```

#![forbid(unsafe_code)]

use std::env;
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};

use shader_slang as slang;
use slang::Downcast;

/// One shader entry point: a Slang source file, its entry function, the
/// pipeline stage, and the `.spv` output name under `assets/spv/`.
struct Shader {
  /// Source path relative to `assets/shaders/` (without extension).
  source: &'static str,
  entry: &'static str,
  stage: &'static str,
  /// Output file stem under `assets/spv/`.
  name: &'static str,
}

impl Shader {
  fn output_name(&self) -> String {
    format!("{}.{}.spv", self.name, self.stage)
  }
}

const SHADERS: &[Shader] = &[
  Shader {
    source: "passes/forward",
    entry: "main",
    stage: "vertex",
    name: "forward",
  },
  Shader {
    source: "passes/forward",
    entry: "FSMain",
    stage: "fragment",
    name: "forward",
  },
  Shader {
    source: "passes/unlit",
    entry: "main",
    stage: "fragment",
    name: "unlit",
  },
  Shader {
    source: "passes/sky",
    entry: "main",
    stage: "vertex",
    name: "sky",
  },
  Shader {
    source: "passes/sky",
    entry: "FSMain",
    stage: "fragment",
    name: "sky",
  },
  Shader {
    source: "fullscreen",
    entry: "main",
    stage: "vertex",
    name: "fullscreen",
  },
  Shader {
    source: "passes/tonemap",
    entry: "FSMain",
    stage: "fragment",
    name: "tonemap",
  },
  Shader {
    source: "passes/ui_composite",
    entry: "FSMain",
    stage: "fragment",
    name: "ui_composite",
  },
  Shader {
    source: "passes/shadow",
    entry: "main",
    stage: "vertex",
    name: "shadow",
  },
  Shader {
    source: "passes/shadow",
    entry: "FSMain",
    stage: "fragment",
    name: "shadow",
  },
];

fn main() -> Result<(), String> {
  let mut args = env::args().skip(1);
  match args.next().as_deref() {
    Some("shaders") => {
      let check = args.any(|arg| arg == "--check");
      if check {
        check_shaders()
      } else {
        build_shaders()
      }
    }
    Some("help" | "--help" | "-h") | None => {
      print_help();
      Ok(())
    }
    Some(command) => Err(format!("unknown xtask command: {command}")),
  }
}

fn print_help() {
  println!("Concordia xtask");
  println!();
  println!("  cargo run -p xtask -- shaders          Rebuild Slang SPIR-V");
  println!("  cargo run -p xtask -- shaders --check  Verify committed SPIR-V is current");
  println!();
  println!("Compiler lookup (`shader-slang` bindings):");
  println!("  SLANG_DIR            Slang installation (defaults to the bundled tools/slang");
  println!("                       via .cargo/config.toml; VULKAN_SDK also works)");
}

fn workspace_root() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .parent()
    .and_then(Path::parent)
    .expect("xtask must live in <workspace>/crates/xtask")
    .to_path_buf()
}

fn build_shaders() -> Result<(), String> {
  let root = workspace_root();
  let spv_out = root.join("assets/spv");
  fs::create_dir_all(&spv_out).map_err(|error| format!("failed to create {spv_out:?}: {error}"))?;

  let compiler = Compiler::new(&root)?;
  for shader in SHADERS {
    compiler.compile(&root, shader, &spv_out.join(shader.output_name()))?;
  }

  println!("compiled {} Slang shaders", SHADERS.len());
  Ok(())
}

fn check_shaders() -> Result<(), String> {
  let root = workspace_root();
  let temp = env::temp_dir().join(format!("concordia-shaders-{}", std::process::id()));
  let spv_out = temp.join("spv");
  fs::create_dir_all(&spv_out).map_err(|error| format!("failed to create {spv_out:?}: {error}"))?;

  let compiler = Compiler::new(&root)?;
  let mut stale = Vec::new();
  for shader in SHADERS {
    let out = spv_out.join(shader.output_name());
    let committed = root.join(format!("assets/spv/{}", shader.output_name()));
    compiler.compile(&root, shader, &out)?;
    let generated = fs::read(&out).map_err(|error| format!("failed to read {out:?}: {error}"))?;
    let current =
      fs::read(&committed).map_err(|error| format!("failed to read {committed:?}: {error}"))?;
    if generated != current {
      stale.push(committed);
    }
  }

  let _ = fs::remove_dir_all(&temp);

  if stale.is_empty() {
    println!("all committed shaders are up to date");
    Ok(())
  } else {
    Err(format!(
      "stale shader binaries (run `cargo run -p xtask -- shaders`):\n{}",
      stale
        .iter()
        .map(|path| format!("  {}", path.display()))
        .collect::<Vec<_>>()
        .join("\n")
    ))
  }
}

/// In-process Slang compiler front end, backed by the `shader-slang` bindings
/// talking to the bundled `tools/slang` library (see `.cargo/config.toml`).
/// Equivalent to the previous `slangc -target spirv -profile glsl_450
/// -emit-spirv-directly -matrix-layout-column-major -I assets/shaders` call.
struct Compiler {
  _global_session: slang::GlobalSession,
  _search_path: CString,
  session: slang::Session,
}

impl Compiler {
  fn new(root: &Path) -> Result<Self, String> {
    let global_session = slang::GlobalSession::new().ok_or(
      "failed to create the Slang global session (is SLANG_DIR set to a Slang installation?)",
    )?;

    let shader_dir = root.join("assets/shaders");
    let search_path = CString::new(
      shader_dir
        .to_str()
        .ok_or("shader directory path is not valid UTF-8")?,
    )
    .map_err(|error| format!("shader directory path: {error}"))?;
    let search_paths = [search_path.as_ptr()];

    let target_desc = slang::TargetDesc::default()
      .format(slang::CompileTarget::Spirv)
      .profile(global_session.find_profile("glsl_450"));

    let session_options = slang::CompilerOptions::default()
      .emit_spirv_directly(true)
      .matrix_layout_column(true);

    let targets = [target_desc];
    let session_desc = slang::SessionDesc::default()
      .targets(&targets)
      .search_paths(&search_paths)
      .options(&session_options);

    let session = global_session
      .create_session(&session_desc)
      .ok_or("failed to create the Slang compile session")?;

    Ok(Self {
      _global_session: global_session,
      _search_path: search_path,
      session,
    })
  }

  fn compile(&self, root: &Path, shader: &Shader, output: &Path) -> Result<(), String> {
    let module_name = format!("{}.slang", shader.source);
    let load = |error: slang::Error| {
      format!(
        "failed to load {} ({}): {error}",
        root.join("assets/shaders").join(&module_name).display(),
        shader.stage
      )
    };
    let module = self.session.load_module(&module_name).map_err(load)?;
    let entry_point = module
      .find_entry_point_by_name(shader.entry)
      .ok_or_else(|| format!("entry point `{}` not found in {module_name}", shader.entry))?;

    let program = self
      .session
      .create_composite_component_type(&[module.downcast().clone(), entry_point.downcast().clone()])
      .map_err(|error| {
        format!(
          "failed to assemble {module_name} ({}): {error}",
          shader.stage
        )
      })?;
    let linked = program
      .link()
      .map_err(|error| format!("failed to link {module_name} ({}): {error}", shader.stage))?;

    let code = linked.entry_point_code(0, 0).map_err(|error| {
      format!(
        "failed to compile {module_name} ({}): {error}",
        shader.stage
      )
    })?;
    fs::write(output, code.as_slice())
      .map_err(|error| format!("failed to write {output:?}: {error}"))?;
    Ok(())
  }
}
