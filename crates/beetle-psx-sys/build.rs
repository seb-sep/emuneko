//! Builds Beetle PSX (the `beetle-psx` git submodule) with the cc crate as a
//! static library: software renderer, interpreter CPU, CHD and PBP images,
//! no threads (but see `rthreads` below). The file list and defines follow the upstream
//! `Makefile.common` and `Makefile` for `HAVE_HW=0 HAVE_LIGHTREC=0
//! HAVE_CHD=1 NEED_THREADING=0` on a unix target. The libretro API symbols
//! are prefixed `beetle_` by `libretro-build`, which also generates the Rust
//! side (`api_beetle.rs`).
//!
//! Requirements: a C compiler. Native targets only.

use std::{env, path::PathBuf};

/// Relative to `beetle-psx/`.
const SOURCES: &[&str] = &[
    "input.c",
    "input_compatibility.c",
    "libretro-common/compat/compat_posix_string.c",
    "libretro-common/compat/compat_strcasestr.c",
    "libretro-common/compat/compat_strl.c",
    "libretro-common/compat/fopen_utf8.c",
    "libretro-common/encodings/encoding_crc32.c",
    "libretro-common/encodings/encoding_deflate.c",
    "libretro-common/encodings/encoding_huffman.c",
    "libretro-common/encodings/encoding_rzstd.c",
    "libretro-common/encodings/encoding_utf.c",
    "libretro-common/encodings/encoding_xxh64.c",
    "libretro-common/features/features_cpu.c",
    "libretro-common/file/file_path.c",
    "libretro-common/file/file_path_io.c",
    "libretro-common/file/retro_dirent.c",
    "libretro-common/formats/7z/r7z_lzma.c",
    "libretro-common/formats/chd/rchd.c",
    "libretro-common/formats/data_transfer.c",
    "libretro-common/formats/flac/rflac.c",
    "libretro-common/formats/mp3/rmp3.c",
    "libretro-common/formats/mpeg1/rmpeg1_ps.c",
    "libretro-common/formats/mpeg1/rmpeg1_video.c",
    "libretro-common/formats/vorbis/rvorbis.c",
    "libretro-common/hash/lrc_hash.c",
    "libretro-common/lists/dir_list.c",
    "libretro-common/lists/string_list.c",
    "libretro-common/memmap/memalign.c",
    "libretro-common/memmap/memmap.c",
    "libretro-common/streams/data_transfer_file.c",
    "libretro-common/streams/file_stream.c",
    "libretro-common/streams/file_stream_transforms.c",
    "libretro-common/streams/trans_stream_rzstd.c",
    "libretro-common/string/rstrtod.c",
    "libretro-common/string/stdstring.c",
    "libretro-common/time/rtime.c",
    "libretro-common/vfs/vfs_hybrid.c",
    // Only `mc_async.c`'s memory card file writer uses these: a thread that
    // does nothing but write files, never calling back into the frontend.
    // With the memory card kept in libretro's save RAM (see Ps1Core) it
    // writes nothing at all. Everything else is built without threads.
    "libretro-common/rthreads/rthreads.c",
    "libretro-common/rthreads/retro_eventcount.c",
    "libretro-common/queues/retro_spsc.c",
    "libretro-common/queues/retro_waitable_spsc.c",
    "libretro-common/vfs/vfs_implementation.c",
    "libretro-common/vfs/vfs_prefetch.c",
    "libretro.c",
    "libretro_game_database.c",
    "mc_async.c",
    "mednafen/cdrom/CDAccess.c",
    "mednafen/cdrom/CDAccess_CCD.c",
    "mednafen/cdrom/CDAccess_CHD.c",
    "mednafen/cdrom/CDAccess_Image.c",
    "mednafen/cdrom/CDAccess_PBP.c",
    "mednafen/cdrom/CDUtility.c",
    "mednafen/cdrom/audioreader.c",
    "mednafen/cdrom/cdaccess_track.c",
    "mednafen/cdrom/cdromif.c",
    "mednafen/cdrom/edc_crc32.c",
    "mednafen/cdrom/galois.c",
    "mednafen/cdrom/l-ec.c",
    "mednafen/cdrom/lec.c",
    "mednafen/cdrom/recover-raw.c",
    "mednafen/cdstream.c",
    "mednafen/error.c",
    "mednafen/general.c",
    "mednafen/mempatcher.c",
    "mednafen/psx/cdc.c",
    "mednafen/psx/cpu.c",
    "mednafen/psx/dma.c",
    "mednafen/psx/frontio.c",
    "mednafen/psx/gpu.c",
    "mednafen/psx/gpu_polygon_sub.c",
    "mednafen/psx/gte.c",
    "mednafen/psx/irq.c",
    "mednafen/psx/mdec.c",
    "mednafen/psx/sio.c",
    "mednafen/psx/spu.c",
    "mednafen/psx/timer.c",
    "mednafen/psx/vcd.c",
    "mednafen/settings.c",
    "mednafen/state.c",
    "mednafen/video/Deinterlacer.c",
    "pgxp/pgxp_cpu.c",
    "pgxp/pgxp_gpu.c",
    "pgxp/pgxp_gte.c",
    "pgxp/pgxp_main.c",
    "pgxp/pgxp_mem.c",
    "pgxp/pgxp_value.c",
    "rhi/hdr_display.c",
    "rhi/rhi_defer.c",
    "rhi/rhi_intf.c",
];

const DEFINES: &[&str] = &[
    "NDEBUG",
    "HAVE_PBP",
    "NEED_DEINTERLACER",
    "WANT_32BPP",
    "NEED_CD",
    "HAVE_CHD",
    "HAVE_RCHD",
    "HAVE_RCHD_DEFLATE",
    "HAVE_RCHD_LZMA",
    "HAVE_RCHD_FLAC",
    "HAVE_RCHD_ZSTD",
    "HAVE_RFLAC",
    "HAVE_RZSTD",
    "STDC_HEADERS",
    "__STDC_LIMIT_MACROS",
    "__STDC_CONSTANT_MACROS",
    "__LIBRETRO__",
    "_LOW_ACCURACY_",
];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("beetle-psx");
    println!("cargo:rerun-if-changed=build.rs");
    if !src.join("libretro.c").exists() {
        panic!(
            "Beetle PSX source not found at {}.\n\
             It's a git submodule: run `git submodule update --init` \
             (or clone with `git clone --recursive`).",
            src.display()
        );
    }
    let includes = [
        src.clone(),
        src.join("mednafen"),
        src.join("mednafen/include"),
        src.join("libretro-common/include"),
    ];
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let mut core = libretro_build::Core::new("beetle")
        .root("beetle-psx")
        .c_sources(SOURCES)
        .defines(DEFINES)
        .define("MEDNAFEN_VERSION_NUMERIC", "9386")
        .define("_FILE_OFFSET_BITS", "64")
        .define(
            "GIT_VERSION",
            &format!("\"{}\"", env::var("EMUNEKO_BEETLE_REV").unwrap_or_default()),
        )
        .includes(&includes)
        // Globals of Beetle's libretro.c that another core's frontend would
        // collide with.
        .extra_renames(&[
            "log_cb",
            "retro_save_directory",
            "retro_base_directory",
            "option_defs_us",
            "option_defs_tr",
        ]);
    if arch == "aarch64" || arch == "arm" {
        core = core.define("GPU_HAVE_NEON", "1");
    }
    if arch == "x86_64" || arch == "x86" {
        core = core.define("ARCH_X86", "1");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // glibc hides CPU_SETSIZE in <sched.h> (used by rthreads.c) without _GNU_SOURCE.
        core = core.define("_GNU_SOURCE", "1");
    }
    core.build();
}
