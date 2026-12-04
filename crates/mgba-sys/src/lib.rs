//! Raw bindings to mGBA 0.10.5's GBA core, built from source (the `mgba`
//! submodule) as a static library. See `build.rs` for the cmake options.
//!
//! mGBA is licensed under the MPL-2.0 (see `mgba/LICENSE`); so is this crate.
//!
//! Call [`check_layout`] once before using any struct: it compares bindgen's
//! layout against the C compiler's, under the flags libmgba was built with.
//! Then [`check_core`] on each core from `GBACoreCreate`, before calling
//! through it.
//!
//! On wasm32, [`wasm`] supplies what the C side needs in a browser; call
//! [`wasm::init`] before anything else.

#![allow(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code,
    improper_ctypes,
    clippy::all
)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// The mGBA version built, e.g. "0.10.5" (from `mgba/version.cmake`).
pub const VERSION: &str = env!("EMUNEKO_MGBA_VERSION");

#[cfg(target_arch = "wasm32")]
pub mod wasm;

extern "C" {
    static emuneko_mgba_layout: [usize; LAYOUT_LEN];
    static emuneko_mgba_layout_len: usize;
}

macro_rules! layout {
    ($($name:literal => $e:expr,)*) => {
        const LAYOUT_LEN: usize = [$($name),*].len();
        /// (what, bindgen's value), in the order of `layout.c`.
        fn rust_layout() -> [(&'static str, usize); LAYOUT_LEN] {
            [$(($name, $e)),*]
        }
    };
}

layout! {
    "sizeof(mCore)" => std::mem::size_of::<mCore>(),
    "mCore.board" => std::mem::offset_of!(mCore, board),
    "mCore.opts" => std::mem::offset_of!(mCore, opts),
    "mCore.init" => std::mem::offset_of!(mCore, init),
    "mCore.deinit" => std::mem::offset_of!(mCore, deinit),
    "mCore.setVideoBuffer" => std::mem::offset_of!(mCore, setVideoBuffer),
    "mCore.setAudioBufferSize" => std::mem::offset_of!(mCore, setAudioBufferSize),
    "mCore.getAudioChannel" => std::mem::offset_of!(mCore, getAudioChannel),
    "mCore.reset" => std::mem::offset_of!(mCore, reset),
    "mCore.runFrame" => std::mem::offset_of!(mCore, runFrame),
    "mCore.setKeys" => std::mem::offset_of!(mCore, setKeys),
    "mCore.loadROM" => std::mem::offset_of!(mCore, loadROM),
    "mCore.loadSave" => std::mem::offset_of!(mCore, loadSave),
    "mCore.loadBIOS" => std::mem::offset_of!(mCore, loadBIOS),
    "mCore.config" => std::mem::offset_of!(mCore, config),
    "mCore.busRead8" => std::mem::offset_of!(mCore, busRead8),
    "mCore.busRead32" => std::mem::offset_of!(mCore, busRead32),
    "mCore.rawRead8" => std::mem::offset_of!(mCore, rawRead8),
    "mCore.rawRead32" => std::mem::offset_of!(mCore, rawRead32),
    "sizeof(GBA)" => std::mem::size_of::<GBA>(),
    "GBA.memory" => std::mem::offset_of!(GBA, memory),
    "GBA.audio" => std::mem::offset_of!(GBA, audio),
    "GBAMemory.savedata" => std::mem::offset_of!(GBAMemory, savedata),
    "GBASavedata.type" => std::mem::offset_of!(GBASavedata, type_),
    "GBAAudio.sampleInterval" => std::mem::offset_of!(GBAAudio, sampleInterval),
    "sizeof(VFile)" => std::mem::size_of::<VFile>(),
    "VFile.close" => std::mem::offset_of!(VFile, close),
    "VFile.seek" => std::mem::offset_of!(VFile, seek),
    "VFile.read" => std::mem::offset_of!(VFile, read),
    "VFile.readline" => std::mem::offset_of!(VFile, readline),
    "VFile.write" => std::mem::offset_of!(VFile, write),
    "VFile.map" => std::mem::offset_of!(VFile, map),
    "VFile.unmap" => std::mem::offset_of!(VFile, unmap),
    "VFile.truncate" => std::mem::offset_of!(VFile, truncate),
    "VFile.size" => std::mem::offset_of!(VFile, size),
    "VFile.sync" => std::mem::offset_of!(VFile, sync),
    "sizeof(GBACartridgeOverride)" => std::mem::size_of::<GBACartridgeOverride>(),
    "GBACartridgeOverride.savetype" => std::mem::offset_of!(GBACartridgeOverride, savetype),
    "GBACartridgeOverride.hardware" => std::mem::offset_of!(GBACartridgeOverride, hardware),
    "GBACartridgeOverride.idleLoop" => std::mem::offset_of!(GBACartridgeOverride, idleLoop),
    "GBACartridgeOverride.mirroring" => std::mem::offset_of!(GBACartridgeOverride, mirroring),
    "GBASavedata.data" => std::mem::offset_of!(GBASavedata, data),
    "GBASavedata.vf" => std::mem::offset_of!(GBASavedata, vf),
    "GBASavedata.realVf" => std::mem::offset_of!(GBASavedata, realVf),
    "GBASavedata.mapMode" => std::mem::offset_of!(GBASavedata, mapMode),
    "GBASavedata.maskWriteback" => std::mem::offset_of!(GBASavedata, maskWriteback),
    "GBASavedata.dirty" => std::mem::offset_of!(GBASavedata, dirty),
    "GBAMemory.hw" => std::mem::offset_of!(GBAMemory, hw),
    "GBACartridgeHardware.rtc" => std::mem::offset_of!(GBACartridgeHardware, rtc),
    "GBARTC.time" => std::mem::offset_of!(GBARTC, time),
    "GBARTC.control" => std::mem::offset_of!(GBARTC, control),
    "mCore.runLoop" => std::mem::offset_of!(mCore, runLoop),
    "mCore.frameCounter" => std::mem::offset_of!(mCore, frameCounter),
    "GBA.sio" => std::mem::offset_of!(GBA, sio),
    "GBA.timing" => std::mem::offset_of!(GBA, timing),
    "GBASIO.mode" => std::mem::offset_of!(GBASIO, mode),
    "sizeof(mLockstep)" => std::mem::size_of::<mLockstep>(),
    "mLockstep.signal" => std::mem::offset_of!(mLockstep, signal),
    "mLockstep.context" => std::mem::offset_of!(mLockstep, context),
    "sizeof(GBASIOLockstep)" => std::mem::size_of::<GBASIOLockstep>(),
    "GBASIOLockstep.players" => std::mem::offset_of!(GBASIOLockstep, players),
    "sizeof(GBASIOLockstepNode)" => std::mem::size_of::<GBASIOLockstepNode>(),
    "GBASIOLockstepNode.nextEvent" => std::mem::offset_of!(GBASIOLockstepNode, nextEvent),
    "GBASIOLockstepNode.eventDiff" => std::mem::offset_of!(GBASIOLockstepNode, eventDiff),
    "GBASIOLockstepNode.mode" => std::mem::offset_of!(GBASIOLockstepNode, mode),
}

/// Compare the struct layout bindgen generated with what the C compiler
/// produces under libmgba's own compile flags. An error means the bindings
/// don't match the library and nothing else in this crate is safe to use.
pub fn check_layout() -> Result<(), String> {
    // SAFETY: plain constant data defined in layout.c.
    let (c, len) = unsafe { (&emuneko_mgba_layout, emuneko_mgba_layout_len) };
    if len != LAYOUT_LEN {
        return Err(format!("layout.c has {len} entries, lib.rs {LAYOUT_LEN}"));
    }
    let bad: Vec<String> = rust_layout()
        .iter()
        .zip(c)
        .filter(|((_, r), c)| r != *c)
        .map(|((name, r), c)| format!("{name}: bindgen {r}, C {c}"))
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "mGBA bindings don't match libmgba: {}",
            bad.join(", ")
        ))
    }
}

/// The `mCore` callbacks emuneko calls. Keep in sync with its GBA core.
macro_rules! callbacks {
    ($($f:ident),* $(,)?) => {
        fn missing_callbacks(core: &mCore) -> Vec<&'static str> {
            let mut v = Vec::new();
            $(if core.$f.is_none() { v.push(stringify!($f)); })*
            v
        }
    };
}

callbacks!(
    init,
    deinit,
    setVideoBuffer,
    setAudioBufferSize,
    getAudioChannel,
    reset,
    runFrame,
    setKeys,
    loadROM,
    loadSave,
    loadBIOS,
    busRead32,
    runLoop,
    frameCounter,
);

/// Check that a core from `GBACoreCreate` fills in every callback emuneko
/// calls. [`check_layout`] can't catch everything: it compares bindgen
/// against the C compiler under the same headers, so a header that
/// disagrees with libmgba's own build config (e.g. `flags.h` vs the cmake
/// options) passes it, and shows up as callbacks in the wrong slots,
/// usually null ones. This turns that into an error rather than a crash.
///
/// # Safety
/// `core` must point to an `mCore`, as `GBACoreCreate` returns it.
pub unsafe fn check_core(core: *const mCore) -> Result<(), String> {
    // SAFETY: the caller's.
    let missing = missing_callbacks(unsafe { &*core });
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "mGBA's core is missing callbacks: {} (bindings and libmgba \
             disagree on mCore's layout?)",
            missing.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn layout_matches_c() {
        super::check_layout().unwrap();
    }

    #[test]
    fn core_has_callbacks() {
        // SAFETY: plain create/check/free; never initialized.
        unsafe {
            let core = super::GBACoreCreate();
            assert!(!core.is_null());
            super::check_core(core).unwrap();
            let mut blank: super::mCore = std::mem::zeroed();
            blank.init = (*core).init;
            let e = super::check_core(&blank).unwrap_err();
            assert!(e.contains(": deinit, setVideoBuffer"), "{e}");
            libc_free(core.cast());
        }
    }

    unsafe extern "C" {
        #[link_name = "free"]
        fn libc_free(p: *mut std::ffi::c_void);
    }
}
