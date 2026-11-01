//! Builds mGBA (the terminal emulator's `crates/mgba-sys/mgba` submodule)
//! and `shim.c` for WebAssembly, against wasi-libc, and links them in.
//!
//! Needs Homebrew's `llvm` (a clang that targets wasm32) and `wasi-libc`;
//! override the paths with `LLVM_PREFIX` / `WASI_SYSROOT`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let target = env::var("TARGET").unwrap();
    if !target.starts_with("wasm32") {
        panic!("emuneko-web only builds for wasm32-unknown-unknown (run ./build.sh)");
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let src = manifest.join("../crates/mgba-sys/mgba");
    if !src.join("CMakeLists.txt").exists() {
        panic!("mGBA source not found at {}: run `git submodule update --init`", src.display());
    }
    let llvm = PathBuf::from(env::var("LLVM_PREFIX").unwrap_or("/opt/homebrew/opt/llvm".into()));
    let sysroot = env::var("WASI_SYSROOT").unwrap_or("/opt/homebrew/share/wasi-sysroot".into());
    let clang = llvm.join("bin/clang");
    for p in [&clang, Path::new(&sysroot)] {
        if !p.exists() {
            panic!("{} not found (brew install llvm wasi-libc)", p.display());
        }
    }
    println!("cargo:rerun-if-changed=shim.c");
    println!("cargo:rerun-if-env-changed=LLVM_PREFIX");
    println!("cargo:rerun-if-env-changed=WASI_SYSROOT");

    // mGBA's "Generic" platform: no OS ports, threads or dependencies.
    let toolchain = out.join("wasm.cmake");
    fs::write(
        &toolchain,
        format!(
            r#"set(CMAKE_SYSTEM_NAME Generic)
set(CMAKE_SYSTEM_PROCESSOR wasm32)
set(CMAKE_C_COMPILER {clang})
set(CMAKE_C_COMPILER_TARGET wasm32-wasip1)
set(CMAKE_CXX_COMPILER {clang}++)
set(CMAKE_CXX_COMPILER_TARGET wasm32-wasip1)
set(CMAKE_SYSROOT {sysroot})
set(CMAKE_AR {llvm}/bin/llvm-ar)
set(CMAKE_RANLIB {llvm}/bin/llvm-ranlib)
# Compile-only checks: there's no wasm linker needed at configure time.
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
set(CMAKE_C_FLAGS_INIT "-D_GNU_SOURCE -D_WASI_EMULATED_SIGNAL -DDISABLE_THREADING")
"#,
            clang = clang.display(),
            llvm = llvm.display(),
        ),
    )
    .unwrap();

    // Compile-only checks can't tell whether a function exists, so say
    // what wasi-libc has.
    let have = [
        "STRDUP", "STRLCPY", "STRNDUP", "VASPRINTF", "FREELOCALE", "NEWLOCALE", "SETLOCALE",
        "USELOCALE", "FUTIMENS", "LOCALTIME_R", "STRTOF_L",
    ];
    let lack = ["SNPRINTF_L", "POPCOUNT32", "FUTIMES", "CRC32"];
    let build = out.join("mgba");
    let mut cmake = Command::new("cmake");
    cmake.arg("-S").arg(&src).arg("-B").arg(&build);
    cmake.arg(format!("-DCMAKE_TOOLCHAIN_FILE={}", toolchain.display()));
    for f in have {
        cmake.arg(format!("-DHAVE_{f}=1"));
    }
    for f in lack {
        cmake.arg(format!("-DHAVE_{f}=0"));
    }
    for (k, v) in [
        ("CMAKE_BUILD_TYPE", "Release"),
        ("CMAKE_POLICY_VERSION_MINIMUM", "3.5"),
        ("BUILD_STATIC", "ON"),
        ("BUILD_SHARED", "OFF"),
        ("M_CORE_GBA", "ON"),
        ("M_CORE_GB", "OFF"),
        ("DISABLE_DEPS", "ON"),
        ("USE_DEBUGGERS", "OFF"),
        ("USE_GDB_STUB", "OFF"),
        ("ENABLE_SCRIPTING", "OFF"),
        ("USE_EDITLINE", "OFF"),
        ("BUILD_LTO", "OFF"),
        ("BUILD_GL", "OFF"),
        ("BUILD_GLES2", "OFF"),
        ("BUILD_GLES3", "OFF"),
    ] {
        cmake.arg(format!("-D{k}={v}"));
    }
    run(&mut cmake);
    run(Command::new("cmake").arg("--build").arg(&build).args(["--target", "mgba", "-j", "8"]));

    // The shim must see the same -D flags as libmgba: some change the
    // layout of struct mCore.
    let flags = fs::read_to_string(build.join("CMakeFiles/mgba.dir/flags.make")).unwrap();
    let mut shim = cc::Build::new();
    shim.compiler(&clang)
        .no_default_flags(true)
        .flag("--target=wasm32-wasip1")
        .flag(format!("--sysroot={sysroot}"))
        .flag("-O2")
        .file(manifest.join("shim.c"))
        .warnings(false);
    for line in flags.lines() {
        let Some((key, value)) = line.split_once(" = ") else { continue };
        if !matches!(key, "C_DEFINES" | "C_INCLUDES" | "C_FLAGS") {
            continue;
        }
        for f in value.split_whitespace() {
            if f.starts_with("-D") || f.starts_with("-I") || f.starts_with("-std=") {
                shim.flag(f);
            }
        }
    }
    shim.compile("emushim");

    println!("cargo:rustc-link-search=native={}", build.display());
    println!("cargo:rustc-link-lib=static=mgba");
    println!("cargo:rustc-link-search=native={sysroot}/lib/wasm32-wasip1");
    println!("cargo:rustc-link-lib=static=c");
}

fn run(cmd: &mut Command) {
    let status = cmd.status().unwrap_or_else(|e| panic!("running {cmd:?}: {e}"));
    assert!(status.success(), "{cmd:?} failed");
}
