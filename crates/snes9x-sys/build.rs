//! Builds Snes9x (the `snes9x` git submodule, pinned to 1.63) with the cc
//! crate as a static library: the emulator core plus its bundled libretro
//! frontend (`libretro/libretro.cpp`), the same file list as upstream's
//! `libretro/Makefile.common`. No cmake, no optional dependencies. Then
//! generates bindings to the libretro API with bindgen.
//!
//! Requirements: a C++17 compiler and libclang (for bindgen). Native
//! targets only.

use std::{env, path::PathBuf};

/// `libretro/Makefile.common`'s SOURCES_CXX, relative to `snes9x/`.
const SOURCES: &[&str] = &[
    "apu/apu.cpp",
    "apu/bapu/dsp/sdsp.cpp",
    "apu/bapu/smp/smp.cpp",
    "apu/bapu/smp/smp_state.cpp",
    "bsx.cpp",
    "c4.cpp",
    "c4emu.cpp",
    "cheats.cpp",
    "cheats2.cpp",
    "clip.cpp",
    "conffile.cpp",
    "controls.cpp",
    "cpu.cpp",
    "cpuexec.cpp",
    "cpuops.cpp",
    "crosshairs.cpp",
    "dma.cpp",
    "dsp.cpp",
    "dsp1.cpp",
    "dsp2.cpp",
    "dsp3.cpp",
    "dsp4.cpp",
    "fxinst.cpp",
    "fxemu.cpp",
    "gfx.cpp",
    "globals.cpp",
    "memmap.cpp",
    "obc1.cpp",
    "msu1.cpp",
    "ppu.cpp",
    "stream.cpp",
    "sa1.cpp",
    "sa1cpu.cpp",
    "screenshot.cpp",
    "sdd1.cpp",
    "sdd1emu.cpp",
    "seta.cpp",
    "seta010.cpp",
    "seta011.cpp",
    "seta018.cpp",
    "snapshot.cpp",
    "snes9x.cpp",
    "spc7110.cpp",
    "srtc.cpp",
    "tile.cpp",
    "tileimpl-n1x1.cpp",
    "tileimpl-n2x1.cpp",
    "tileimpl-h2x1.cpp",
    "sha256.cpp",
    "bml.cpp",
    "movie.cpp",
    "fscompat.cpp",
    "libretro/libretro.cpp",
];

/// `libretro/Makefile`'s defines for a unix build.
const DEFINES: &[&str] = &[
    "RIGHTSHIFT_IS_SAR",
    "__LIBRETRO__",
    "ALLOW_CPU_OVERCLOCK",
    "HAVE_STDINT_H",
    "HAVE_STRINGS_H",
];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("snes9x");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=wrapper.h");
    // Snes9x's version, for `snes9x_sys::VERSION`.
    println!("cargo:rerun-if-changed=snes9x/snes9x.h");
    let h = std::fs::read_to_string("snes9x/snes9x.h").expect("snes9x/snes9x.h");
    let version = h
        .lines()
        .find_map(|l| {
            let rest = l.trim().strip_prefix("#define")?.trim_start();
            let v = rest.strip_prefix("VERSION")?.trim();
            v.strip_prefix('"')?.strip_suffix('"').map(str::to_string)
        })
        .expect("no #define VERSION in snes9x/snes9x.h");
    println!("cargo:rustc-env=EMUNEKO_SNES9X_VERSION={version}");
    println!("cargo:rerun-if-changed=shim.h");
    println!("cargo:rerun-if-changed=shim.c");
    if !src.join("libretro/libretro.cpp").exists() {
        panic!(
            "Snes9x source not found at {}.\n\
             It's a git submodule: run `git submodule update --init` \
             (or clone with `git clone --recursive`).",
            src.display()
        );
    }
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        panic!("snes9x-sys is native only; build the web app without the `snes` feature");
    }
    let big_endian = env::var("CARGO_CFG_TARGET_ENDIAN").as_deref() == Ok("big");
    let shim = manifest.join("shim.h");
    let includes = [
        src.join("libretro"),
        src.join("libretro/libretro-common/include"),
        src.clone(),
        src.join("apu"),
        src.join("apu/bapu"),
    ];

    // Always optimized: at -O0 (a debug `cargo test`) Snes9x is too slow
    // to play, and nobody debugs it from here.
    let base = |b: &mut cc::Build| {
        b.includes(&includes)
            .flag("-include")
            .flag(shim.to_str().unwrap())
            .opt_level(2)
            .debug(false)
            .warnings(false);
        for d in DEFINES {
            b.define(d, None);
        }
        if big_endian {
            b.define("BLARGG_BIG_ENDIAN", "1");
        }
    };

    let mut cxx = cc::Build::new();
    base(&mut cxx);
    cxx.cpp(true)
        .std("c++17")
        .flag_if_supported("-fno-rtti")
        .flag_if_supported("-fno-exceptions");
    for s in SOURCES {
        let p = src.join(s);
        println!("cargo:rerun-if-changed={}", p.display());
        cxx.file(p);
    }
    cxx.compile("snes9x");

    let mut c = cc::Build::new();
    base(&mut c);
    c.file(src.join("filter/snes_ntsc.c"))
        .file(manifest.join("shim.c"));
    c.compile("snes9x_c");

    let bindings = bindgen::Builder::default()
        .header(manifest.join("wrapper.h").to_string_lossy())
        .clang_arg(format!("-I{}", src.join("libretro").display()))
        .clang_arg(format!("-I{}", manifest.display()))
        .allowlist_function("(retro_|emuneko_snes9x_).*")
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
