//! The one place that knows which core runs which console.
//!
//! A frontend's main loop is generic over [`Core`]; [`open`] picks the core
//! for a ROM at runtime and hands it to that generic code through
//! [`WithCore`]. Adding a console means a [`Console`] variant, its button
//! enum and core, and an arm here; frontends don't change.

use std::path::PathBuf;

use anyhow::{Result, bail};

use super::Core;
use crate::rom::{Console, Rom};
use crate::saves::Battery;

/// Load-time settings. Each applies to one console; setting it for another
/// console's ROM is an error rather than silently ignored.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// NES: tetanes' NTSC composite filter instead of raw palette colors.
    pub ntsc: bool,
    /// GBA: boot this BIOS image instead of mGBA's built-in HLE BIOS. (PS1:
    /// the frontend uses it to make the [`system_dir`](Self::system_dir).)
    pub bios: Option<PathBuf>,
    /// PS1: the directory holding the PlayStation BIOS under the names
    /// the core looks for (`scph5501.bin`, ...).
    pub system_dir: Option<PathBuf>,
}

impl Options {
    /// Refuse settings that don't apply to `rom`'s console.
    fn check(&self, rom: &Rom) -> Result<()> {
        let name = &rom.name;
        let label = rom.console.label();
        let a = if rom.console == Console::Nes {
            "an"
        } else {
            "a"
        };
        if self.bios.is_some() && !matches!(rom.console, Console::Gba | Console::Ps1) {
            bail!("a BIOS only applies to GBA and PS1 games, and {name} is {a} {label} ROM");
        }
        if self.ntsc && rom.console != Console::Nes {
            bail!("the NTSC filter only applies to NES games, and {name} is {a} {label} ROM");
        }
        Ok(())
    }
}

/// Code generic over [`Core`], run with whichever core [`open`] picks.
pub trait WithCore {
    type Output;
    fn with<C: Core + 'static>(self, core: C) -> Result<Self::Output>;
}

/// Load `rom` into its console's core, with `battery` as its save, and
/// run `f` with it. Errors if this build left that console's core out.
pub fn open<F: WithCore>(rom: Rom, battery: Battery, opts: &Options, f: F) -> Result<F::Output> {
    opts.check(&rom)?;
    match rom.console {
        Console::Nes => nes(rom, battery, opts, f),
        Console::Gba => gba(rom, battery, opts, f),
        Console::Snes => snes(rom, battery, opts, f),
        Console::Ps1 => ps1(rom, battery, opts, f),
        Console::Nds => nds(rom, battery, opts, f),
        Console::Genesis => genesis(rom, battery, opts, f),
    }
}

#[cfg(feature = "nes")]
fn nes<F: WithCore>(rom: Rom, battery: Battery, opts: &Options, f: F) -> Result<F::Output> {
    let core = super::nes::TetanesCore::load(&rom.name, &rom.data, opts.ntsc, battery)?;
    drop(rom);
    f.with(core)
}

#[cfg(feature = "gba")]
fn gba<F: WithCore>(rom: Rom, battery: Battery, opts: &Options, f: F) -> Result<F::Output> {
    let name = rom.name;
    let core = super::gba::GbaCore::load(rom.data, battery, opts.bios.as_deref())
        .map_err(|e| e.context(format!("loading GBA ROM {name}")))?;
    f.with(core)
}

#[cfg(any(feature = "snes", feature = "snes9x"))]
fn snes<F: WithCore>(rom: Rom, battery: Battery, _: &Options, f: F) -> Result<F::Output> {
    let name = rom.name;
    let core = super::snes::SnesCore::load(rom.data, battery)
        .map_err(|e| e.context(format!("loading SNES ROM {name}")))?;
    f.with(core)
}

#[cfg(feature = "ps1")]
fn ps1<F: WithCore>(rom: Rom, battery: Battery, opts: &Options, f: F) -> Result<F::Output> {
    let Some(system_dir) = opts.system_dir.clone() else {
        bail!("{} needs a PlayStation BIOS, and none was given", rom.name);
    };
    let Some(file) = rom.file.as_deref() else {
        bail!("{} isn't a file on disk, which discs must be", rom.name);
    };
    let core = super::ps1::Ps1Core::load(file, battery, super::ps1::Ps1Options { system_dir })
        .map_err(|e| e.context(format!("loading PS1 game {}", rom.name)))?;
    f.with(core)
}

#[cfg(feature = "nds")]
fn nds<F: WithCore>(rom: Rom, battery: Battery, _: &Options, f: F) -> Result<F::Output> {
    let core = super::nds::NdsCore::load(&rom.name, &rom.data, battery)
        .map_err(|e| e.context(format!("loading NDS ROM {}", rom.name)))?;
    drop(rom);
    f.with(core)
}

#[cfg(feature = "genesis")]
fn genesis<F: WithCore>(rom: Rom, battery: Battery, _: &Options, f: F) -> Result<F::Output> {
    let name = rom.name;
    let core = super::genesis::GenesisCore::load(rom.data, battery)
        .map_err(|e| e.context(format!("loading Genesis ROM {name}")))?;
    f.with(core)
}

#[cfg(not(feature = "nes"))]
fn nes<F: WithCore>(rom: Rom, _: Battery, _: &Options, _: F) -> Result<F::Output> {
    left_out(&rom, "nes")
}

#[cfg(not(feature = "gba"))]
fn gba<F: WithCore>(rom: Rom, _: Battery, _: &Options, _: F) -> Result<F::Output> {
    left_out(&rom, "gba")
}

#[cfg(not(any(feature = "snes", feature = "snes9x")))]
fn snes<F: WithCore>(rom: Rom, _: Battery, _: &Options, _: F) -> Result<F::Output> {
    left_out(&rom, "snes")
}

#[cfg(not(feature = "ps1"))]
fn ps1<F: WithCore>(rom: Rom, _: Battery, _: &Options, _: F) -> Result<F::Output> {
    left_out(&rom, "ps1")
}

#[cfg(not(feature = "nds"))]
fn nds<F: WithCore>(rom: Rom, _: Battery, _: &Options, _: F) -> Result<F::Output> {
    left_out(&rom, "nds")
}

#[cfg(not(feature = "genesis"))]
fn genesis<F: WithCore>(rom: Rom, _: Battery, _: &Options, _: F) -> Result<F::Output> {
    left_out(&rom, "genesis")
}

#[cfg(not(all(
    feature = "nes",
    feature = "gba",
    any(feature = "snes", feature = "snes9x"),
    feature = "ps1",
    feature = "nds",
    feature = "genesis"
)))]
fn left_out<T>(rom: &Rom, feature: &str) -> Result<T> {
    bail!(
        "{} is a{} {} ROM, but this emuneko was built without {} support \
         (the `{feature}` cargo feature)",
        rom.name,
        if matches!(rom.console, Console::Nes | Console::Nds) {
            "n"
        } else {
            ""
        },
        rom.console.label(),
        rom.console.label(),
    )
}

/// Whether this build has `console`'s core.
pub fn supported(console: Console) -> bool {
    match console {
        Console::Nes => cfg!(feature = "nes"),
        Console::Gba => cfg!(feature = "gba"),
        Console::Snes => cfg!(any(feature = "snes", feature = "snes9x")),
        Console::Ps1 => cfg!(feature = "ps1"),
        Console::Nds => cfg!(feature = "nds"),
        Console::Genesis => cfg!(feature = "genesis"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::Frame;
    use crate::saves::Detached;

    struct Size;

    impl WithCore for Size {
        type Output = (usize, usize);
        fn with<C: Core + 'static>(self, mut core: C) -> Result<(usize, usize)> {
            let f: Frame = core.frame();
            Ok((f.width(), f.height()))
        }
    }

    fn rom(console: Console, data: Vec<u8>) -> Rom {
        Rom {
            console,
            file: None,
            name: format!("t.{}", console.extension()),
            data,
        }
    }

    #[test]
    fn options_for_the_wrong_console() {
        let bios = Options {
            bios: Some("bios.bin".into()),
            ..Options::default()
        };
        let e = open(
            rom(Console::Nes, vec![]),
            Battery::open(Detached).unwrap(),
            &bios,
            Size,
        );
        assert!(format!("{:#}", e.unwrap_err()).contains("BIOS only applies to GBA"));
        let ntsc = Options {
            ntsc: true,
            ..Options::default()
        };
        let e = open(
            rom(Console::Gba, vec![]),
            Battery::open(Detached).unwrap(),
            &ntsc,
            Size,
        );
        assert!(format!("{:#}", e.unwrap_err()).contains("NTSC filter only applies to NES"));
        let e = open(
            rom(Console::Snes, vec![]),
            Battery::open(Detached).unwrap(),
            &bios,
            Size,
        );
        let e = format!("{:#}", e.unwrap_err());
        assert!(
            e.contains("BIOS only applies to GBA") && e.contains("a SNES ROM"),
            "{e}"
        );
    }

    #[cfg(feature = "nes")]
    #[test]
    fn opens_nes() {
        // A minimal NROM header plus empty PRG/CHR banks.
        let mut data = vec![0x4E, 0x45, 0x53, 0x1A, 1, 1];
        data.resize(16 + 0x4000 + 0x2000, 0);
        let got = open(
            rom(Console::Nes, data),
            Battery::open(Detached).unwrap(),
            &Options::default(),
            Size,
        );
        assert_eq!(got.unwrap(), (256, 240));
    }

    #[cfg(not(feature = "gba"))]
    #[test]
    fn left_out_console() {
        let e = open(
            rom(Console::Gba, vec![]),
            Battery::open(Detached).unwrap(),
            &Options::default(),
            Size,
        );
        let e = format!("{:#}", e.err().unwrap());
        assert!(e.contains("built without GBA support"), "{e}");
    }

    #[cfg(not(any(feature = "snes", feature = "snes9x")))]
    #[test]
    fn left_out_snes() {
        let e = open(
            rom(Console::Snes, vec![]),
            Battery::open(Detached).unwrap(),
            &Options::default(),
            Size,
        );
        let e = format!("{:#}", e.err().unwrap());
        assert!(
            e.contains("a SNES ROM, but this emuneko was built without SNES support"),
            "{e}"
        );
    }
}
