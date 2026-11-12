# xtask

`crates/xtask/src/main.rs` (200 lines) — offline asset tooling for Concordia. The engine embeds already-compiled SPIR-V so a normal Cargo build never needs a shader compiler; this task is the explicit, reproducible path for regenerating that SPIR-V from the Slang sources.

## Usage

```sh
cargo run -p xtask -- shaders          # rebuild SPIR-V from assets/shaders/slang/*.slang
cargo run -p xtask -- shaders --check  # verify the committed .spv files are current
```

`help` / `--help` prints the command list; any other command is an error.

## Shader manifest

The seven shaders are declared as a static table (`SHADERS`, `crates/xtask/src/main.rs:25-54`), matching the `include_bytes!` set in `lumen`:

| Name | Stage |
| --- | --- |
| `vert` | vertex |
| `frag` | fragment |
| `unlit_frag` | fragment |
| `skybox_vert` | vertex |
| `skybox_frag` | fragment |
| `composite_vert` | vertex |
| `composite_frag` | fragment |

## Compilation

`compile_slang` invokes, per shader:

```sh
slangc <root>/assets/shaders/slang/<name>.slang \
  -I <root>/assets/shaders/slang \
  -target spirv -profile glsl_450 -emit-spirv-directly \
  -entry main -stage <stage> \
  -matrix-layout-column-major \
  -o <root>/assets/shaders/compiled/slang/<name>.spv
```

Notes:

- **Column-major matrix layout** is forced explicitly, matching the shader's expectation of `glam` matrices uploaded as column-major arrays.
- `-emit-spirv-directly` keeps Slang from going through a GLSL round trip.
- The shared `common.slang` include lives next to the sources; `-I` makes it resolvable.

## Compiler lookup (`find_slangc`, main.rs:183-200)

1. `$SLANGC` environment variable (a path to the binary).
2. `slangc` found on `PATH` (verified by running `slangc -v`).
3. Fallback: `/tmp/opencode/slang/bin/slangc` if it exists.
4. Otherwise: error suggesting `set $SLANGC to a compiler path`.

## `--check` mode

`check_shaders` recompiles every shader into a per-process temporary directory (`env::temp_dir()/concordia-shaders-<pid>`), byte-compares each result with the committed `assets/shaders/compiled/slang/<name>.spv`, cleans up, and reports the stale files (or success). This is what CI-style verification would use to keep the committed binaries honest.

## Interactions

- Produces the `.spv` files that `lumen` embeds with `include_bytes!` — nothing in the runtime depends on this crate.
- Reads only `assets/shaders/`; it writes nothing into `crates/`.

## Constraints

- `#![forbid(unsafe_code)]`; no dependencies at all beyond std (`[dependencies]` is empty).
