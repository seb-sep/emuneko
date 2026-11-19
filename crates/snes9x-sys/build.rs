//! Builds Snes9x (the `snes9x` git submodule, pinned to 1.63) with the cc
//! crate as a static library: the emulator core plus its bundled libretro
//! frontend (`libretro/libretro.cpp`), the same file list as upstream's
//! `libretro/Makefile.common`. No cmake, no optional dependencies. The
//! libretro API symbols are prefixed `snes9x_` by `libretro-build`, which
//! also generates the Rust side (`api.rs`).
//!
//! Requirements: a C++17 compiler. Native targets only.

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
    if !src.join("libretro/libretro.cpp").exists() {
        panic!(
            "Snes9x source not found at {}.\n\
             It's a git submodule: run `git submodule update --init` \
             (or clone with `git clone --recursive`).",
            src.display()
        );
    }
    let includes = [
        src.join("libretro"),
        src.join("libretro/libretro-common/include"),
        src.clone(),
        src.join("apu"),
        src.join("apu/bapu"),
    ];
    let mut core = libretro_build::Core::new("snes9x")
        .root("snes9x")
        .cpp_sources(SOURCES)
        .c_sources(&["filter/snes_ntsc.c"])
        .defines(DEFINES)
        .includes(&includes)
        .std_cpp("c++17")
        // Globals of Snes9x's libretro.cpp and option tables that another
        // core's frontend (they all have the same ones) would collide with.
        .extra_renames(&[
            "log_cb",
            "retro_save_directory",
            "retro_system_directory",
            "option_defs_us",
            "option_defs_tr",
            "option_defs_intl",
        ])
        .cxx_flags(&["-fno-rtti", "-fno-exceptions"]);
    if env::var("CARGO_CFG_TARGET_ENDIAN").as_deref() == Ok("big") {
        core = core.define("BLARGG_BIG_ENDIAN", "1");
    }
    core.build();
}
