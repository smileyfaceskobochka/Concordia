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
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One Slang shader source and pipeline stage.
struct Shader {
  name: &'static str,
  stage: &'static str,
}

const SHADERS: &[Shader] = &[
  Shader {
    name: "vert",
    stage: "vertex",
  },
  Shader {
    name: "frag",
    stage: "fragment",
  },
  Shader {
    name: "unlit_frag",
    stage: "fragment",
  },
  Shader {
    name: "skybox_vert",
    stage: "vertex",
  },
  Shader {
    name: "skybox_frag",
    stage: "fragment",
  },
  Shader {
    name: "composite_vert",
    stage: "vertex",
  },
  Shader {
    name: "composite_frag",
    stage: "fragment",
  },
  Shader {
    name: "shadow_vert",
    stage: "vertex",
  },
  Shader {
    name: "shadow_frag",
    stage: "fragment",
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
  println!("Compiler lookup:");
  println!("  slangc  $SLANGC  (otherwise PATH)");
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
  let slang_out = root.join("assets/shaders/compiled/slang");
  fs::create_dir_all(&slang_out)
    .map_err(|error| format!("failed to create {slang_out:?}: {error}"))?;

  for shader in SHADERS {
    compile_slang(
      &root,
      shader,
      &slang_out.join(format!("{}.spv", shader.name)),
    )?;
  }

  println!("compiled {} Slang shaders", SHADERS.len());
  Ok(())
}

fn check_shaders() -> Result<(), String> {
  let root = workspace_root();
  let temp = env::temp_dir().join(format!("concordia-shaders-{}", std::process::id()));
  let slang_out = temp.join("slang");
  fs::create_dir_all(&slang_out)
    .map_err(|error| format!("failed to create {slang_out:?}: {error}"))?;

  let mut stale = Vec::new();
  for shader in SHADERS {
    let out = slang_out.join(format!("{}.spv", shader.name));
    let committed = root.join(format!("assets/shaders/compiled/slang/{}.spv", shader.name));
    compile_slang(&root, shader, &out)?;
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

fn compile_slang(root: &Path, shader: &Shader, output: &Path) -> Result<(), String> {
  let compiler = find_slangc()?;
  let shader_dir = root.join("assets/shaders/slang");
  let source = shader_dir.join(format!("{}.slang", shader.name));
  let status = Command::new(&compiler)
    .arg(&source)
    .arg("-I")
    .arg(&shader_dir)
    .args([
      "-target",
      "spirv",
      "-profile",
      "glsl_450",
      "-emit-spirv-directly",
      "-entry",
      "main",
      "-stage",
      shader.stage,
      "-matrix-layout-column-major",
      "-o",
    ])
    .arg(output)
    .status()
    .map_err(|error| format!("failed to run {}: {error}", compiler.display()))?;
  if status.success() {
    Ok(())
  } else {
    Err(format!(
      "slangc failed for {} with {status}",
      source.display()
    ))
  }
}

/// Resolve `slangc` from `$SLANGC`, `PATH`, or `/tmp/opencode/slang/bin/slangc`.
fn find_slangc() -> Result<PathBuf, String> {
  if let Some(path) = env::var_os("SLANGC").filter(|value| !value.is_empty()) {
    return Ok(PathBuf::from(path));
  }

  if let Ok(output) = Command::new("slangc").arg("-v").output()
    && output.status.success()
  {
    return Ok(PathBuf::from("slangc"));
  }

  let fallback = PathBuf::from("/tmp/opencode/slang/bin/slangc");
  if fallback.is_file() {
    return Ok(fallback);
  }

  Err("could not find `slangc` in PATH; set $SLANGC to a compiler path".to_string())
}
