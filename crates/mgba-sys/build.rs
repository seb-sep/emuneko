//! Builds mGBA (the `mgba` git submodule, pinned to 0.10.5) as a static
//! library with cmake, GBA core only and no optional dependencies, then
//! generates bindings with bindgen.
//!
//! Requirements: cmake, a C compiler, and libclang (for bindgen).

use std::{
    env,
    path::{Path, PathBuf},
};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("mgba");
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-changed=layout.c");
    println!("cargo:rerun-if-changed=mgba/CMakeLists.txt");
    println!("cargo:rerun-if-changed=mgba/include");
    println!("cargo:rerun-if-changed=mgba/src");
    if !src.join("CMakeLists.txt").exists() {
        panic!(
            "mGBA source not found at {}.\n\
             It's a git submodule: run `git submodule update --init` \
             (or clone with `git clone --recursive`).",
            src.display()
        );
    }

    let mut cfg = cmake::Config::new(&src);
    for (k, v) in [
        ("BUILD_STATIC", "ON"),
        ("BUILD_SHARED", "OFF"),
        // No frontends or tools.
        ("BUILD_QT", "OFF"),
        ("BUILD_SDL", "OFF"),
        ("BUILD_LIBRETRO", "OFF"),
        ("BUILD_PERF", "OFF"),
        ("BUILD_TEST", "OFF"),
        ("BUILD_SUITE", "OFF"),
        ("BUILD_CINEMA", "OFF"),
        ("BUILD_HEADLESS", "OFF"),
        ("BUILD_EXAMPLE", "OFF"),
        ("BUILD_PYTHON", "OFF"),
        ("BUILD_DOCGEN", "OFF"),
        ("BUILD_MAINTAINER_TOOLS", "OFF"),
        // No GL renderers.
        ("BUILD_GL", "OFF"),
        ("BUILD_GLES2", "OFF"),
        ("BUILD_GLES3", "OFF"),
        // No debugger, GDB stub or scripting. 0.10.x spells the first two
        // USE_*, newer versions ENABLE_*; set both.
        ("USE_DEBUGGERS", "OFF"),
        ("USE_GDB_STUB", "OFF"),
        ("ENABLE_DEBUGGERS", "OFF"),
        ("ENABLE_GDB_STUB", "OFF"),
        ("ENABLE_SCRIPTING", "OFF"),
        ("USE_EDITLINE", "OFF"),
        ("USE_DISCORD_RPC", "OFF"),
        // No external libraries at all.
        ("DISABLE_DEPS", "ON"),
        ("USE_ZLIB", "OFF"),
        ("USE_PNG", "OFF"),
        ("USE_LIBZIP", "OFF"),
        ("USE_MINIZIP", "OFF"),
        ("USE_LZMA", "OFF"),
        ("USE_SQLITE3", "OFF"),
        ("USE_ELF", "OFF"),
        ("USE_LUA", "OFF"),
        ("USE_JSON_C", "OFF"),
        ("USE_FREETYPE", "OFF"),
        ("USE_FFMPEG", "OFF"),
        ("USE_EPOXY", "OFF"),
        ("M_CORE_GBA", "ON"),
        ("M_CORE_GB", "OFF"),
        // LTO would put LLVM bitcode in the archive; keep plain objects.
        ("BUILD_LTO", "OFF"),
        // 0.10.x declares cmake_minimum_required(3.1); CMake 4 refuses < 3.5
        // without this.
        ("CMAKE_POLICY_VERSION_MINIMUM", "3.5"),
    ] {
        cfg.define(k, v);
    }
    cfg.profile("Release");
    let dst = cfg.build();

    println!("cargo:rustc-link-search=native={}/lib", dst.display());
    println!("cargo:rustc-link-lib=static=mgba");
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => println!("cargo:rustc-link-lib=framework=CoreFoundation"),
        Ok("windows") => {}
        _ => {
            println!("cargo:rustc-link-lib=pthread");
            println!("cargo:rustc-link-lib=m");
        }
    }

    // struct mCore's layout depends on -D flags that cmake passes on the
    // command line and that are NOT all in the generated mgba/flags.h (e.g.
    // ENABLE_DIRECTORIES, ENABLE_VFS, USE_DEBUGGERS). Give bindgen and the
    // layout probe the exact defines and include paths libmgba was compiled
    // with, or the vtable offsets silently shift.
    let flags = CompileFlags::read(&dst.join("build/CMakeFiles/mgba.dir/flags.make"));

    let mut probe = cc::Build::new();
    probe
        .file(manifest.join("layout.c"))
        .include(&manifest)
        .includes(&flags.includes)
        .warnings(false);
    for f in &flags.other {
        probe.flag(f);
    }
    for (k, v) in &flags.defines {
        probe.define(k, v.as_deref());
    }
    probe.compile("mgba_layout");

    let mut clang_args: Vec<String> = flags
        .defines
        .iter()
        .map(|(k, v)| match v {
            Some(v) => format!("-D{k}={v}"),
            None => format!("-D{k}"),
        })
        .collect();
    clang_args.extend(flags.includes.iter().map(|i| format!("-I{}", i.display())));
    clang_args.extend(flags.other.iter().cloned());

    let bindings = bindgen::Builder::default()
        .header(manifest.join("wrapper.h").to_string_lossy())
        .clang_args(&clang_args)
        .allowlist_function("(mCore|GBA|VFile|mLog|blip_).*")
        .allowlist_type("(mCore|GBA|VFile|mLog|mColor|blip_|SavedataType|SavestateFlags).*")
        .allowlist_var("(SAVEDATA_|SAVESTATE_|SIZE_CART_|VIDEO_|GBA_|HW_).*")
        .layout_tests(false)
        .derive_default(true)
        .generate()
        .expect("bindgen failed (is libclang installed?)");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    bindings
        .write_to_file(out.join("bindings.rs"))
        .expect("writing bindings.rs");
}

/// The parts of a cmake `flags.make` that affect how headers parse.
struct CompileFlags {
    defines: Vec<(String, Option<String>)>,
    includes: Vec<PathBuf>,
    /// Language-standard flags (`-std=...`).
    other: Vec<String>,
}

impl CompileFlags {
    fn read(path: &Path) -> Self {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        let var = |name: &str| -> Vec<String> {
            text.lines()
                .find_map(|l| l.strip_prefix(name)?.trim_start().strip_prefix('='))
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_owned)
                .collect()
        };
        let defines = var("C_DEFINES")
            .iter()
            .filter_map(|d| d.strip_prefix("-D"))
            .map(|d| match d.split_once('=') {
                Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
                None => (d.to_owned(), None),
            })
            .collect::<Vec<_>>();
        assert!(
            defines.iter().any(|(k, _)| k == "M_CORE_GBA"),
            "no C_DEFINES with M_CORE_GBA in {}",
            path.display()
        );
        let includes = var("C_INCLUDES")
            .iter()
            .filter_map(|i| i.strip_prefix("-I"))
            .map(PathBuf::from)
            .collect();
        let other = var("C_FLAGS")
            .into_iter()
            .filter(|f| f.starts_with("-std="))
            .collect();
        CompileFlags {
            defines,
            includes,
            other,
        }
    }
}
