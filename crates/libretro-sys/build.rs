//! Generates the Rust types and constants of the vendored `libretro.h`.
//! Needs libclang. Native targets only.

use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-changed=vendor/libretro.h");
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        panic!("libretro-sys is native only; build the web app without the libretro cores");
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let bindings = bindgen::Builder::default()
        .header(manifest.join("wrapper.h").to_string_lossy())
        .allowlist_type("retro_.*")
        .allowlist_var("RETRO_.*")
        .layout_tests(false)
        .derive_default(true)
        .generate()
        .expect("bindgen failed (is libclang installed?)");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    bindings
        .write_to_file(out.join("bindings.rs"))
        .expect("writing bindings.rs");
}
