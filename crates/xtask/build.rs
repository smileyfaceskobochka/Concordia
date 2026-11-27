//! Embeds an rpath pointing at the bundled Slang libraries so the compiled
//! `xtask` binary finds `libslang-compiler.so` etc. at runtime (the binary
//! sits in `target/{debug,release}/`, two levels below the workspace root).

fn main() {
  println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../../tools/slang/lib");
}
