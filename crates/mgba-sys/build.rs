//! Builds mGBA (the `mgba` git submodule, pinned to 0.10.5) as a static
//! library with cmake, GBA core only and no optional dependencies, then
//! generates bindings with bindgen.
//!
//! Requirements: cmake, a C compiler, and libclang (for bindgen).
//!
//! For `wasm32-*` targets mGBA is cross-compiled against wasi-libc with a
//! clang that targets wasm32 (Homebrew's `llvm` and `wasi-libc` by default;
//! override with `LLVM_PREFIX` / `WASI_SYSROOT`), as mGBA's "Generic"
//! platform: no OS ports, threads or files. `wasm.c` fills in the little
//! that platform lacks. The final wasm binary still has to answer
//! wasi-libc's few WASI imports and run the C constructors; see `web/`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("mgba");
    println!("cargo:rerun-if-changed=wrapper.h");
    // mGBA's version, from the file its CMake reads it from, for
    // `mgba_sys::VERSION`.
    println!("cargo:rerun-if-changed=mgba/version.cmake");
    let vc = std::fs::read_to_string("mgba/version.cmake").expect("mgba/version.cmake");
    let part = |name: &str| {
        vc.lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix(&format!("set({name} "))?
                    .strip_suffix(')')
            })
            .unwrap_or_else(|| panic!("no {name} in mgba/version.cmake"))
            .to_string()
    };
    println!(
        "cargo:rustc-env=EMUNEKO_MGBA_VERSION={}.{}.{}",
        part("LIB_VERSION_MAJOR"),
        part("LIB_VERSION_MINOR"),
        part("LIB_VERSION_PATCH")
    );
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

    let wasm = env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    let (flags, wasm_tools) = if wasm {
        let tools = WasmTools::find();
        (build_wasm(&src, &tools), Some(tools))
    } else {
        (build_host(&src), None)
    };

    // struct mCore's layout depends on -D flags that cmake passes on the
    // command line and that are NOT all in the generated mgba/flags.h (e.g.
    // ENABLE_DIRECTORIES, ENABLE_VFS, USE_DEBUGGERS). Give bindgen and the
    // layout probe the exact defines and include paths libmgba was compiled
    // with, or the vtable offsets silently shift.
    let mut probe = cc::Build::new();
    if let Some(t) = &wasm_tools {
        t.configure(&mut probe);
        // What the "Generic" platform lacks, built with the same flags.
        probe.file(manifest.join("wasm.c"));
        println!("cargo:rerun-if-changed=wasm.c");
    }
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
    if let Some(t) = &wasm_tools {
        clang_args.extend(t.target_args());
        // clang's wasm targets default to hidden visibility, and bindgen
        // skips hidden functions: without this the bindings have types only.
        clang_args.push("-fvisibility=default".into());
    }

    let bindings = bindgen::Builder::default()
        .header(manifest.join("wrapper.h").to_string_lossy())
        .clang_args(&clang_args)
        .allowlist_function("(mCore|GBA|VFile|mLog|mLockstep|mTiming|blip_).*")
        .allowlist_type(
            "(mCore|GBA|VFile|mLog|mLockstep|mTiming|mColor|blip_|SavedataType|SavestateFlags).*",
        )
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

/// The cmake options for both targets: GBA core only, nothing optional.
const OPTIONS: &[(&str, &str)] = &[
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
];

/// mGBA for the host, via the cmake crate. Returns its compile flags.
fn build_host(src: &Path) -> CompileFlags {
    let mut cfg = cmake::Config::new(src);
    for (k, v) in OPTIONS {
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
    CompileFlags::read(&dst.join("build/CMakeFiles/mgba.dir/flags.make"))
}

/// wasm32: clang, its archiver and the wasi-libc sysroot.
struct WasmTools {
    llvm: PathBuf,
    sysroot: PathBuf,
}

impl WasmTools {
    fn find() -> Self {
        println!("cargo:rerun-if-env-changed=LLVM_PREFIX");
        println!("cargo:rerun-if-env-changed=WASI_SYSROOT");
        let llvm =
            PathBuf::from(env::var("LLVM_PREFIX").unwrap_or("/opt/homebrew/opt/llvm".into()));
        let sysroot = PathBuf::from(
            env::var("WASI_SYSROOT").unwrap_or("/opt/homebrew/share/wasi-sysroot".into()),
        );
        let tools = WasmTools { llvm, sysroot };
        for p in [&tools.clang(), &tools.sysroot] {
            if !p.exists() {
                panic!(
                    "{} not found: building mGBA for wasm needs a wasm32 clang and wasi-libc \
                     (brew install llvm wasi-libc, or set LLVM_PREFIX / WASI_SYSROOT)",
                    p.display()
                );
            }
        }
        tools
    }

    fn clang(&self) -> PathBuf {
        self.llvm.join("bin/clang")
    }

    /// For clang (and so bindgen): the wasi-libc target and headers.
    fn target_args(&self) -> [String; 2] {
        [
            "--target=wasm32-wasip1".into(),
            format!("--sysroot={}", self.sysroot.display()),
        ]
    }

    /// A cc build compiling for wasm32 with this clang, and nothing else.
    fn configure(&self, b: &mut cc::Build) {
        b.compiler(self.clang())
            .archiver(self.llvm.join("bin/llvm-ar"))
            .no_default_flags(true)
            .flag("-O2");
        for a in self.target_args() {
            b.flag(a);
        }
    }
}

/// Defines every wasm32 compile gets: wasi-libc's GNU and emulated-signal
/// headers, and mGBA without threads.
const WASM_DEFINES: &str = "-D_GNU_SOURCE -D_WASI_EMULATED_SIGNAL -DDISABLE_THREADING";

/// mGBA for wasm32 against wasi-libc, with cmake run directly (the cmake
/// crate would add host-target flags). Returns its compile flags.
fn build_wasm(src: &Path, t: &WasmTools) -> CompileFlags {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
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
# Compile-only checks: no wasm linker is needed at configure time.
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
set(CMAKE_C_FLAGS_INIT "{WASM_DEFINES}")
"#,
            clang = t.clang().display(),
            sysroot = t.sysroot.display(),
            llvm = t.llvm.display(),
        ),
    )
    .unwrap();

    // Compile-only checks can't tell whether a function exists, so say
    // what wasi-libc has.
    let have = [
        "STRDUP",
        "STRLCPY",
        "STRNDUP",
        "VASPRINTF",
        "FREELOCALE",
        "NEWLOCALE",
        "SETLOCALE",
        "USELOCALE",
        "FUTIMENS",
        "LOCALTIME_R",
        "STRTOF_L",
    ];
    let lack = ["SNPRINTF_L", "POPCOUNT32", "FUTIMES", "CRC32"];
    let build = out.join("mgba-wasm");
    let mut cmake = Command::new("cmake");
    cmake.arg("-S").arg(src).arg("-B").arg(&build);
    cmake.arg(format!("-DCMAKE_TOOLCHAIN_FILE={}", toolchain.display()));
    cmake.arg("-DCMAKE_BUILD_TYPE=Release");
    for f in have {
        cmake.arg(format!("-DHAVE_{f}=1"));
    }
    for f in lack {
        cmake.arg(format!("-DHAVE_{f}=0"));
    }
    for (k, v) in OPTIONS {
        cmake.arg(format!("-D{k}={v}"));
    }
    run(&mut cmake);
    let jobs = env::var("NUM_JOBS").unwrap_or("8".into());
    run(Command::new("cmake")
        .arg("--build")
        .arg(&build)
        .args(["--target", "mgba", "-j", &jobs]));

    println!("cargo:rustc-link-search=native={}", build.display());
    println!("cargo:rustc-link-lib=static=mgba");
    // mGBA's libc. Its WASI imports are the final binary's to answer.
    println!(
        "cargo:rustc-link-search=native={}/lib/wasm32-wasip1",
        t.sysroot.display()
    );
    println!("cargo:rustc-link-lib=static=c");

    let mut flags = CompileFlags::read(&build.join("CMakeFiles/mgba.dir/flags.make"));
    // The toolchain's defines are in C_FLAGS, not C_DEFINES; they change
    // what the headers declare, so the probe and bindgen need them too.
    flags.defines.extend(
        WASM_DEFINES
            .split_whitespace()
            .filter_map(|d| d.strip_prefix("-D"))
            .map(|d| (d.to_owned(), None)),
    );
    flags
}

fn run(cmd: &mut Command) {
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("running {cmd:?}: {e}"));
    assert!(status.success(), "{cmd:?} failed");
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
