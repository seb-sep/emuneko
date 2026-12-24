//! Builds upstream melonDS's `core` static library with CMake (software
//! renderer only, no Qt/SDL, no OpenGL, no GDB stub, no JIT) and compiles
//! `shim.cpp` against its headers.

use std::{env, fs, path::PathBuf};

fn main() {
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        panic!("melonds-sys is native only (disable the `nds` feature for wasm32)");
    }

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("melonds");
    if !src.join("CMakeLists.txt").exists() {
        panic!(
            "melonDS source not found at {}.\n\
             It's a git submodule: run `git submodule update --init` \
             (or clone with `git clone --recursive`).",
            src.display()
        );
    }

    println!("cargo:rerun-if-changed=shim.cpp");
    println!("cargo:rerun-if-changed=melonds/CMakeLists.txt");
    println!("cargo:rerun-if-changed=melonds/src");

    // Read project(melonDS VERSION x.y ...) from CMakeLists.txt for VERSION.
    let cm = fs::read_to_string(src.join("CMakeLists.txt")).expect("melonds/CMakeLists.txt");
    let version = cm
        .lines()
        .find_map(|l| l.trim().strip_prefix("VERSION "))
        .map(str::trim)
        .unwrap_or("1.1");
    println!("cargo:rustc-env=EMUNEKO_MELONDS_VERSION={version}");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    // Prefix melonDS's bundled blip_buf symbols so they don't collide with
    // mGBA's bundled blip_buf when both cores link into the same binary.
    let blip_rename = out_dir.join("blip_rename.h");
    fs::write(
        &blip_rename,
        "#pragma once\n\
         #define blip_new melonds_blip_new\n\
         #define blip_set_rates melonds_blip_set_rates\n\
         #define blip_clear melonds_blip_clear\n\
         #define blip_add_delta melonds_blip_add_delta\n\
         #define blip_add_delta_fast melonds_blip_add_delta_fast\n\
         #define blip_clocks_needed melonds_blip_clocks_needed\n\
         #define blip_end_frame melonds_blip_end_frame\n\
         #define blip_samples_avail melonds_blip_samples_avail\n\
         #define blip_read_samples melonds_blip_read_samples\n\
         #define blip_delete melonds_blip_delete\n",
    )
    .expect("writing blip_rename.h");
    let include_flag = format!("-include {}", blip_rename.display());

    let dst = cmake::Config::new(&src)
        .profile("Release")
        .build_target("core")
        .define("BUILD_QT_SDL", "OFF")
        .define("ENABLE_OGLRENDERER", "OFF")
        .define("ENABLE_GDBSTUB", "OFF")
        .define("ENABLE_JIT", "OFF")
        .define("ENABLE_LTO", "OFF")
        .define("ENABLE_LTO_RELEASE", "OFF")
        .cflag(&include_flag)
        .cxxflag(&include_flag)
        .build();

    let build_src = dst.join("build").join("src");
    println!("cargo:rustc-link-search=native={}", build_src.display());
    println!(
        "cargo:rustc-link-search=native={}",
        build_src.join("teakra").join("src").display()
    );

    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .opt_level(2)
        .debug(false)
        .warnings(false)
        .file(manifest.join("shim.cpp"))
        .include(src.join("src"))
        .include(&build_src)
        .compile("melonds_shim");

    // Link order: shim depends on core, core depends on teakra.
    println!("cargo:rustc-link-lib=static=core");
    println!("cargo:rustc-link-lib=static=teakra");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
    }
}
