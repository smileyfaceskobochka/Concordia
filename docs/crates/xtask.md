# xtask

`crates/xtask/src/main.rs` (278 lines) — offline asset tooling for Concordia. Its only job is the shader pipeline: compile the Slang sources under `assets/shaders/` into the SPIR-V under `assets/spv/`, or verify that the SPIR-V in the tree matches those sources. The runtime never needs a compiler because `lumen` embeds the `.spv` files with `include_bytes!`. `crates/xtask/build.rs` (7 lines) only adds a linker rpath.

## Purpose

- Reproducible, scriptable regeneration of the committed shader binaries.
- A `--check` mode that fails when a shader source has drifted from the SPIR-V next to it.
- Keep the compiler out of `cargo build`: `xtask` is not a build dependency of anything.

## Commands

```sh
cargo run -p xtask -- shaders          # compile all 10 entry points into assets/spv/
cargo run -p xtask -- shaders --check  # compile to a temp dir, byte-compare, report stale files
cargo run -p xtask -- help             # also --help, -h, or no arguments at all
```

| Invocation | Behaviour |
| --- | --- |
| `shaders` | `build_shaders`: creates `assets/spv/` if missing, compiles every manifest entry straight into it, prints `compiled 10 Slang shaders`. |
| `shaders --check` | `check_shaders`: compiles into a temp directory and byte-compares each result with `assets/spv/`; exits with the list of stale paths, or prints `all committed shaders are up to date`. |
| `help` / `--help` / `-h` / *(none)* | `print_help`, exit 0. |
| anything else | `Err(format!("unknown xtask command: {command}"))` → `Error: "unknown xtask command: …"`, exit 1. |

Argument handling is intentionally minimal: after `shaders`, `args.any(|arg| arg == "--check")` decides the mode and **every other argument is ignored** (`shaders --foo` performs a full rebuild). There are no flags for selecting a shader, an output directory or a target profile.

## Shader manifest

`SHADERS: &[Shader]` (lines 39–100) is the single source of truth, mirroring the `include_bytes!` set in `crates/lumen/src/lib.rs`. `Shader` holds `source` (path under `assets/shaders/`, without extension), `entry`, `stage` and `name`; the output file is `<name>.<stage>.spv`.

| `source` | entry | stage | output (`assets/spv/`) |
| --- | --- | --- | --- |
| `passes/forward` | `main` | vertex | `forward.vertex.spv` |
| `passes/forward` | `FSMain` | fragment | `forward.fragment.spv` |
| `passes/unlit` | `main` | fragment | `unlit.fragment.spv` |
| `passes/sky` | `main` | vertex | `sky.vertex.spv` |
| `passes/sky` | `FSMain` | fragment | `sky.fragment.spv` |
| `fullscreen` | `main` | vertex | `fullscreen.vertex.spv` |
| `passes/tonemap` | `FSMain` | fragment | `tonemap.fragment.spv` |
| `passes/ui_composite` | `FSMain` | fragment | `ui_composite.fragment.spv` |
| `passes/shadow` | `main` | vertex | `shadow.vertex.spv` |
| `passes/shadow` | `FSMain` | fragment | `shadow.fragment.spv` |

Ten entry points from seven sources: `forward`, `sky` and `shadow` each contribute a vertex and a fragment entry, and each is loaded and linked separately. `fullscreen.slang` sits at the root of `assets/shaders/`, everything else under `passes/`.

The rest of the tree is **import-only and never compiled on its own**: `core/` (`bindless`, `color`, `frame`, `math`, `types`), `lighting/` (`brdf`, `ibl`, `pbr`, `shadows`), `materials/standard` and `environment/sky`. For example `passes/forward.slang` imports `core.frame`, `core.math`, `core.types`, `lighting.{pbr,brdf,ibl,shadows}`, `materials.standard` and `environment.sky`.

## Compilation

Compilation is **in process** through the [`shader-slang`](https://crates.io/crates/shader-slang) bindings (`shader-slang = "0.1.0"`, the crate's only dependency), talking to the Slang compiler library bundled at `tools/slang/`.

`Compiler::new` (lines 202–239) builds one session for the whole run:

- `slang::GlobalSession::new()` — fails with `failed to create the Slang global session (is SLANG_DIR set to a Slang installation?)` if the library cannot be loaded.
- Search path: the absolute `<workspace>/assets/shaders` (rejected if not valid UTF-8) so `import core.frame;` style module imports resolve.
- Target: `TargetDesc::default().format(CompileTarget::Spirv).profile(global_session.find_profile("glsl_450"))`.
- Options: `CompilerOptions::default().emit_spirv_directly(true).matrix_layout_column(true)` — no GLSL round trip, and column-major matrices to match the `glam` matrices uploaded by `nucleus`.
- `SessionDesc::default().targets(..).search_paths(..).options(..)` → `create_session`.

`Compiler::compile` (lines 241–277) per manifest entry:

1. `session.load_module("<source>.slang")` (e.g. `"passes/forward.slang"`).
2. `module.find_entry_point_by_name(entry)`.
3. `session.create_composite_component_type(&[module, entry_point])`, then `.link()`.
4. `linked.entry_point_code(0, 0)` → the SPIR-V blob.
5. `fs::write(output, code.as_slice())`.

Every failure carries the module path and stage, e.g. ``failed to load …/assets/shaders/passes/forward.slang (fragment): …``, ``entry point `FSMain` not found in passes/sky.slang``, then `failed to assemble …`, `failed to link …`, `failed to compile …`, `failed to write …`.

The workspace root is derived from `env!("CARGO_MANIFEST_DIR")` (two parents up), so the task works from any working directory.

## Compiler lookup

`xtask` itself reads no environment variables — only `env::args`, `env!("CARGO_MANIFEST_DIR")` and `env::temp_dir()`. The lookup happens in two other places:

| Stage | Mechanism |
| --- | --- |
| Build of `shader-slang-sys` | Its `build.rs` needs an include dir (`SLANG_INCLUDE_DIR`, else `$SLANG_DIR/include`, else `$VULKAN_SDK/include/slang`) and a lib dir (`SLANG_LIB_DIR`, else `$SLANG_DIR/lib`, else `$VULKAN_SDK/lib`), and links `-lslang`. It panics if none of the three variables is set. |
| Runtime of the `xtask` binary | `crates/xtask/build.rs` prints `cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../../tools/slang/lib`, so `target/{debug,release}/xtask` finds the shared libraries next to `tools/slang/lib`. |

`.cargo/config.toml` supplies the bundled path to every Cargo-spawned process (build scripts and `cargo run`):

```toml
[env]
SLANG_DIR = { value = "tools/slang", relative = true }
```

`relative = true` makes the value relative to the config file's directory, i.e. the workspace root. Consequence: shader builds go through `cargo run -p xtask -- shaders` (or at least a build spawned by Cargo); invoking a copied binary elsewhere will not find the libraries unless `LD_LIBRARY_PATH` or a Slang installation is provided.

The bundle under `tools/slang/lib` is Slang 2026.22. The unversioned names the linker asks for are **tiny text linker scripts**, not shared objects — `libslang.so`, `libgfx.so` and `libslang-rt.so` each contain one `INPUT ( … )` line naming the real `*.so.0.2026.22` file, so `-lslang` resolves to the versioned library. `tools/slang/` is git-ignored; only users regenerating shaders need it.

## `--check` mode

`check_shaders` (lines 154–189):

1. Creates `env::temp_dir()/concordia-shaders-<pid>/spv`.
2. Compiles all ten entry points into it.
3. Reads each generated file and the corresponding `assets/spv/<name>.<stage>.spv`, and collects mismatches.
4. `let _ = fs::remove_dir_all(&temp)` — cleanup errors are ignored.
5. On a clean run: `all committed shaders are up to date`. Otherwise returns
   ``stale shader binaries (run `cargo run -p xtask -- shaders`):`` followed by one indented path per stale file.

The comparison is byte-exact, so it also catches a compiler or Slang version change, not just source edits. A compile or read error inside the loop returns early with `?`, leaving the temp directory behind.

## Interactions

- `lumen` embeds exactly these ten files via `include_bytes!` (`VERT`, `FRAG`, `UNLIT_FRAG`, `SKYBOX_VERT`, `SKYBOX_FRAG`, `COMPOSITE_VERT`, `COMPOSITE_FRAG`, `UI_COMPOSITE_FRAG`, `SHADOW_VERT`, `SHADOW_FRAG`). Adding an entry to `SHADERS` without adding a matching `include_bytes!` (or vice versa) will not be caught by `xtask`.
- Nothing in the runtime depends on this crate; it is a workspace member with `publish = false`.
- `README.md` documents the same two commands for end users.

## Constraints

- `#![forbid(unsafe_code)]`; the FFI lives inside `shader-slang` / `shader-slang-sys`.
- Single dependency (`shader-slang`), no CLI parser, no config file — the manifest is Rust source.
- `shaders` writes in place with no staging: a failure part-way leaves a mixed old/new set in `assets/spv/`, which only `--check` will detect.
- Rebuilds are not incremental: every entry is recompiled on every run, and the three two-stage sources are loaded twice each.
- Writes only `assets/spv/` (plus the temp directory during `--check`); nothing under `crates/` is written. Paths are derived from the workspace root, not through `basis::asset`, so `CONCORDIA_ASSETS_DIR` has no effect on this task.
