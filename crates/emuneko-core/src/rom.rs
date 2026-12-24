//! Finding out what a ROM file is: which console (from the extension, the
//! header, or the caller), and its bytes, including from inside a `.zip` (the first
//! `.nes`/`.gba`/`.sfc`/`.smc` entry). SNES ROMs lose any 512-byte copier
//! header here, so cores and the library only ever see the bare image. Zip support is a small reader for the common case
//! (stored or deflated entries, no ZIP64, no encryption) on top of `flate2`.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::cores::gba::GbaButton;
use crate::cores::genesis::GenesisButton;
use crate::cores::nds::NdsButton;
use crate::cores::nes::NesButton;
use crate::cores::ps1::Ps1Button;
use crate::cores::snes::SnesButton;
use crate::named::{Named, named_enum};
use crate::pad::PadButton;

named_enum! {
    /// The consoles emuneko knows. Every one is always here (ROM detection,
    /// the library, config sections); [`cores::open`](crate::cores::open)
    /// reports one whose core this build left out.
    pub enum Console {
        /// Nintendo Entertainment System (.nes).
        Nes = "nes",
        /// Game Boy Advance (.gba).
        Gba = "gba",
        /// Super Nintendo / Super Famicom (.sfc, .smc).
        Snes = "snes",
        /// Sony PlayStation (.cue, .m3u, .chd, .pbp).
        Ps1 = "ps1",
        /// Nintendo DS (.nds).
        Nds = "nds",
        /// Sega Genesis / Mega Drive (.md, .gen, .smd).
        Genesis = "genesis",
    }
}

impl Console {
    /// Short display name: `NES`, `GBA`, `SNES`, `PS1`, `NDS`, `Genesis`.
    pub fn label(self) -> &'static str {
        match self {
            Console::Nes => "NES",
            Console::Gba => "GBA",
            Console::Snes => "SNES",
            Console::Ps1 => "PS1",
            Console::Nds => "NDS",
            Console::Genesis => "Genesis",
        }
    }

    /// Whether games are discs: several files, played from where they
    /// are, not a ROM image read into memory.
    pub fn is_disc(self) -> bool {
        self == Console::Ps1
    }

    /// The console's folder in the library (`~/.emuneko/roms/<dir>`).
    pub fn dir_name(self) -> &'static str {
        self.name()
    }

    /// The extension a ROM for this console gets in the library.
    pub fn extension(self) -> &'static str {
        match self {
            Console::Nes | Console::Gba | Console::Nds => self.name(),
            Console::Snes => "sfc",
            Console::Ps1 => "m3u",
            Console::Genesis => "md",
        }
    }

    /// The console a file name's extension belongs to.
    pub fn from_file_name(name: &str) -> Option<Console> {
        let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "nes" => Some(Console::Nes),
            "gba" | "agb" => Some(Console::Gba),
            "sfc" | "smc" => Some(Console::Snes),
            // Not `.bin`: that's a track, named by a `.cue`.
            "cue" | "m3u" | "chd" | "pbp" => Some(Console::Ps1),
            "nds" => Some(Console::Nds),
            "md" | "gen" | "smd" => Some(Console::Genesis),
            _ => None,
        }
    }

    /// Hand `f` this console's button enum (see [`WithButtons`]).
    pub fn with_buttons<F: WithButtons>(self, f: F) -> F::Output {
        match self {
            Console::Nes => f.with::<NesButton>(self),
            Console::Gba => f.with::<GbaButton>(self),
            Console::Snes => f.with::<SnesButton>(self),
            Console::Ps1 => f.with::<Ps1Button>(self),
            Console::Nds => f.with::<NdsButton>(self),
            Console::Genesis => f.with::<GenesisButton>(self),
        }
    }
}

/// Code generic over a console's button enum, run for one picked at
/// runtime by [`Console::with_buttons`] (e.g. to list every console's
/// bindings).
pub trait WithButtons {
    type Output;
    fn with<B: PadButton>(self, console: Console) -> Self::Output;
}

/// A ROM image ready for a core.
pub struct Rom {
    pub console: Console,
    /// The ROM file itself, if it isn't inside an archive. For a disc
    /// game (see [`Console::is_disc`]) the `.cue`, `.chd`, `.pbp` or `.m3u`.
    pub file: Option<PathBuf>,
    /// File name of the ROM (the zip entry's name for zips).
    pub name: String,
    /// The ROM's bytes; empty for a disc game, which stays on disk.
    pub data: Vec<u8>,
}

/// The save file for `rom_path`: same directory and stem, `.sav` (for a
/// zip, next to the zip).
pub fn save_path(rom_path: &Path) -> PathBuf {
    rom_path.with_extension("sav")
}

/// Read `path` and work out its console. `force` overrides the extension.
pub fn load(path: &Path, force: Option<Console>) -> Result<Rom> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let console = force.or(Console::from_file_name(&name));
    if console.is_some_and(Console::is_disc) {
        ensure!(path.is_file(), "reading {}: not a file", path.display());
        return Ok(Rom {
            console: console.expect("checked"),
            file: Some(path.to_path_buf()),
            name,
            data: Vec::new(),
        });
    }
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let label = path.display().to_string();
    let mut rom = identify(
        &label,
        name,
        data,
        force,
        " (or pass --console nes|gba|snes|ps1|nds|genesis)",
        false,
    )?;
    if !rom.from_zip {
        rom.rom.file = Some(path.to_path_buf());
    }
    Ok(rom.rom)
}

/// Work out the console of a ROM already in memory (e.g. a file picked in a
/// browser), named `name`: by extension, then by header for an unknown
/// one. A `.zip` is opened and its first ROM taken.
pub fn from_bytes(name: &str, data: Vec<u8>, force: Option<Console>) -> Result<Rom> {
    if force
        .or(Console::from_file_name(name))
        .is_some_and(Console::is_disc)
    {
        bail!("{name}: disc games can't be played from memory (the terminal app has PS1)");
    }
    Ok(identify(name, name.to_owned(), data, force, "", true)?.rom)
}

impl Console {
    /// The console a ROM image is for, from its header: the iNES magic
    /// (`NES` 0x1A), the GBA header's fixed 0x96 at 0xB2, or the Genesis
    /// `SEGA ` header at 0x100.
    pub fn sniff(data: &[u8]) -> Option<Console> {
        if data.starts_with(b"NES\x1a") {
            Some(Console::Nes)
        } else if data.get(0xB2) == Some(&0x96) && data.len() >= 0xC0 {
            Some(Console::Gba)
        } else if data.get(0x100..0x105) == Some(b"SEGA ") {
            Some(Console::Genesis)
        } else {
            None
        }
    }
}

struct Identified {
    rom: Rom,
    from_zip: bool,
}

/// `label` names the file in messages, `hint` follows the "can't tell"
/// error, and `sniff` allows header detection for unknown extensions.
fn identify(
    label: &str,
    name: String,
    data: Vec<u8>,
    force: Option<Console>,
    hint: &str,
    sniff: bool,
) -> Result<Identified> {
    let is_zip = Path::new(&name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        || (sniff && Console::from_file_name(&name).is_none() && data.starts_with(b"PK\x03\x04"));
    if is_zip {
        let zip = Zip::parse(&data).with_context(|| format!("reading zip {label}"))?;
        let names: Vec<&str> = zip.entries.iter().map(|e| e.name.as_str()).collect();
        let pick = zip
            .entries
            .iter()
            .find(|e| match (force, Console::from_file_name(&e.name)) {
                (_, Some(c)) if c.is_disc() => false,
                (Some(f), Some(c)) => f == c,
                (None, Some(_)) => true,
                (_, None) => false,
            });
        let Some(entry) = pick else {
            bail!(
                "{label} has no {} ROM inside (entries: {})",
                match force {
                    Some(Console::Nes) => ".nes",
                    Some(Console::Gba) => ".gba",
                    Some(Console::Snes) => ".sfc or .smc",
                    Some(Console::Ps1) => "cartridge",
                    Some(Console::Nds) => ".nds",
                    Some(Console::Genesis) => ".md, .gen or .smd",
                    None => ".nes, .gba, .sfc, .smc, .nds, .md, .gen or .smd",
                },
                if names.is_empty() {
                    "none".into()
                } else {
                    names.join(", ")
                }
            );
        };
        let console = force
            .or(Console::from_file_name(&entry.name))
            .expect("picked");
        let mut rom = zip
            .extract(entry)
            .with_context(|| format!("extracting {} from {label}", entry.name))?;
        strip_copier_header(console, &mut rom);
        return Ok(Identified {
            rom: Rom {
                console,
                file: None,
                name: entry.name.rsplit('/').next().unwrap_or(&entry.name).into(),
                data: rom,
            },
            from_zip: true,
        });
    }
    let found = force
        .or(Console::from_file_name(&name))
        .or_else(|| sniff.then(|| Console::sniff(&data)).flatten());
    let Some(console) = found else {
        bail!(
            "can't tell which console {label} is for: \
             expected a .nes, .gba, .sfc, .smc, .cue, .m3u, .chd, .pbp or .zip file{hint}"
        );
    };
    let mut data = data;
    strip_copier_header(console, &mut data);
    Ok(Identified {
        rom: Rom {
            console,
            file: None,
            name,
            data,
        },
        from_zip: false,
    })
}

/// Drop the 512-byte header old SNES copiers (Super Magicom, Super Wild
/// Card, ...) put in front of the ROM. Real images are a multiple of 1 KiB
/// (in practice of 32 KiB), so 512 left over is the header.
fn strip_copier_header(console: Console, data: &mut Vec<u8>) {
    if console == Console::Snes && data.len() % 1024 == 512 {
        data.drain(..512);
    }
}

// --------------------------------------------------------------------------
// Minimal zip reader
// --------------------------------------------------------------------------

struct Zip<'a> {
    data: &'a [u8],
    entries: Vec<Entry>,
}

struct Entry {
    name: String,
    method: u16,
    flags: u16,
    crc: u32,
    comp_size: usize,
    size: usize,
    local_offset: usize,
}

fn u16_at(d: &[u8], at: usize) -> Result<u16> {
    let b = d.get(at..at + 2).context("truncated zip")?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], at: usize) -> Result<u32> {
    let b = d.get(at..at + 4).context("truncated zip")?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> Zip<'a> {
    fn parse(data: &'a [u8]) -> Result<Self> {
        // End of central directory: 22 bytes + up to 64 KiB of comment.
        let lo = data.len().saturating_sub(22 + 0xFFFF);
        let eocd = (lo..=data.len().saturating_sub(22))
            .rev()
            .find(|&i| data[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
            .context("not a zip file (no end-of-central-directory record)")?;
        let count = usize::from(u16_at(data, eocd + 10)?);
        let mut at = u32_at(data, eocd + 16)? as usize;
        ensure!(
            at != 0xFFFF_FFFF && count != 0xFFFF,
            "ZIP64 archives aren't supported"
        );
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            ensure!(
                u32_at(data, at)? == 0x0201_4b50,
                "corrupt zip central directory"
            );
            let name_len = usize::from(u16_at(data, at + 28)?);
            let extra_len = usize::from(u16_at(data, at + 30)?);
            let comment_len = usize::from(u16_at(data, at + 32)?);
            let name = data
                .get(at + 46..at + 46 + name_len)
                .context("truncated zip")?;
            let e = Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                flags: u16_at(data, at + 8)?,
                method: u16_at(data, at + 10)?,
                crc: u32_at(data, at + 16)?,
                comp_size: u32_at(data, at + 20)? as usize,
                size: u32_at(data, at + 24)? as usize,
                local_offset: u32_at(data, at + 42)? as usize,
            };
            // Skip directories and macOS resource forks.
            if !e.name.ends_with('/') && !e.name.starts_with("__MACOSX/") {
                entries.push(e);
            }
            at += 46 + name_len + extra_len + comment_len;
        }
        Ok(Zip { data, entries })
    }

    fn extract(&self, e: &Entry) -> Result<Vec<u8>> {
        ensure!(e.flags & 1 == 0, "encrypted zip entries aren't supported");
        let d = self.data;
        let at = e.local_offset;
        ensure!(u32_at(d, at)? == 0x0403_4b50, "corrupt zip local header");
        let start = at + 30 + usize::from(u16_at(d, at + 26)?) + usize::from(u16_at(d, at + 28)?);
        let comp = d
            .get(start..start + e.comp_size)
            .context("truncated zip entry")?;
        let out = match e.method {
            0 => comp.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(e.size);
                flate2::read::DeflateDecoder::new(comp)
                    .read_to_end(&mut out)
                    .context("inflating")?;
                out
            }
            m => bail!("unsupported zip compression method {m} (only stored and deflate)"),
        };
        ensure!(
            out.len() == e.size,
            "size mismatch ({} != {})",
            out.len(),
            e.size
        );
        let mut crc = flate2::Crc::new();
        crc.update(&out);
        ensure!(crc.sum() == e.crc, "CRC mismatch");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Build a zip with the given (name, data, deflate?) entries.
    fn make_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut out, mut central) = (Vec::new(), Vec::new());
        for &(name, data, deflate) in entries {
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let comp = if deflate {
                let mut z = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
                z.write_all(data).unwrap();
                z.finish().unwrap()
            } else {
                data.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            let common = |v: &mut Vec<u8>| {
                v.extend(20u16.to_le_bytes()); // version needed
                v.extend(0u16.to_le_bytes()); // flags
                v.extend(method.to_le_bytes());
                v.extend([0; 4]); // time, date
                v.extend(crc.sum().to_le_bytes());
                v.extend((comp.len() as u32).to_le_bytes());
                v.extend((data.len() as u32).to_le_bytes());
                v.extend((name.len() as u16).to_le_bytes());
                v.extend(0u16.to_le_bytes()); // extra
            };
            out.extend(0x0403_4b50u32.to_le_bytes());
            common(&mut out);
            out.extend(name.as_bytes());
            out.extend(&comp);
            central.extend(0x0201_4b50u32.to_le_bytes());
            central.extend(20u16.to_le_bytes()); // version made by
            common(&mut central);
            central.extend([0; 8]); // comment len, disk, int attrs, ext attrs (part)
            central.extend([0; 2]);
            central.extend(offset.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let cd_at = out.len() as u32;
        let n = entries.len() as u16;
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0; 4]);
        out.extend(n.to_le_bytes());
        out.extend(n.to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(cd_at.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    fn tmp(name: &str, data: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("emuneko-rom-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn console_from_extension() {
        assert_eq!(Console::from_file_name("a.nes"), Some(Console::Nes));
        assert_eq!(Console::from_file_name("A.GBA"), Some(Console::Gba));
        assert_eq!(Console::from_file_name("x.agb"), Some(Console::Gba));
        assert_eq!(Console::from_file_name("x.sfc"), Some(Console::Snes));
        assert_eq!(Console::from_file_name("x.SMC"), Some(Console::Snes));
        assert_eq!(Console::from_file_name("x.bin"), None);
        assert_eq!(Console::from_file_name("gba"), None);
    }

    #[test]
    fn snes_copier_header_is_stripped() {
        let bare: Vec<u8> = (0..0x8000u32).map(|i| (i % 253) as u8).collect();
        let mut headered = vec![0u8; 512];
        headered.extend(&bare);
        let rom = from_bytes("g.smc", headered.clone(), None).unwrap();
        assert_eq!((rom.console, rom.data.len()), (Console::Snes, 0x8000));
        assert_eq!(rom.data, bare);
        assert_eq!(from_bytes("g.sfc", bare.clone(), None).unwrap().data, bare);
        // Inside a zip too.
        let z = make_zip(&[("Game.smc", &headered, true)]);
        assert_eq!(from_bytes("g.zip", z, None).unwrap().data, bare);
        // Other consoles' ROMs are left alone.
        assert_eq!(
            from_bytes("g.nes", headered.clone(), None)
                .unwrap()
                .data
                .len(),
            0x8200
        );
        assert_eq!(Console::Snes.extension(), "sfc");
        assert_eq!(Console::Snes.dir_name(), "snes");
    }

    #[test]
    fn save_next_to_rom() {
        assert_eq!(
            save_path(Path::new("/r/Game.gba")),
            Path::new("/r/Game.sav")
        );
        assert_eq!(
            save_path(Path::new("/r/Mega Man (USA, Europe).zip")),
            Path::new("/r/Mega Man (USA, Europe).sav")
        );
    }

    #[test]
    fn zip_picks_first_rom() {
        let big: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let z = make_zip(&[
            ("readme.txt", b"hi", false),
            ("dir/Game.gba", &big, true),
            ("other.nes", b"NES\x1a", false),
        ]);
        let p = tmp("pick.zip", &z);
        let rom = load(&p, None).unwrap();
        assert_eq!(rom.console, Console::Gba);
        assert_eq!(rom.name, "Game.gba");
        assert!(rom.file.is_none());
        assert_eq!(rom.data, big);
        // --console picks the first entry for that console.
        let rom = load(&p, Some(Console::Nes)).unwrap();
        assert_eq!(
            (rom.console, rom.data.as_slice()),
            (Console::Nes, &b"NES\x1a"[..])
        );
    }

    #[test]
    fn errors_are_clear() {
        let e = |p: &Path, f| format!("{:#}", load(p, f).err().unwrap());
        let p = tmp("none.zip", &make_zip(&[("a.txt", b"x", false)]));
        assert!(
            e(&p, None)
                .contains("no .nes, .gba, .sfc, .smc, .nds, .md, .gen or .smd ROM inside (entries: a.txt)")
        );
        let p = tmp("bad.zip", b"not a zip at all, just some bytes here");
        assert!(e(&p, None).contains("not a zip file"));
        let p = tmp("game.bin", b"x");
        let msg = e(&p, None);
        assert!(
            msg.contains("can't tell which console") && msg.contains("--console"),
            "{msg}"
        );
        assert_eq!(load(&p, Some(Console::Gba)).unwrap().console, Console::Gba);
        // CRC is checked.
        let mut z = make_zip(&[("g.gba", b"abcdef", false)]);
        let pos = z.windows(6).position(|w| w == b"abcdef").unwrap();
        z[pos] = b'X';
        let p = tmp("crc.zip", &z);
        assert!(e(&p, None).contains("CRC mismatch"));
        assert!(e(Path::new("/nonexistent/x.gba"), None).contains("reading /nonexistent/x.gba"));
    }

    #[test]
    fn from_bytes_by_extension_header_or_zip() {
        let mut gba = vec![0u8; 0xC0];
        gba[0xB2] = 0x96;
        let nes = b"NES\x1a\x01\x01\0\0".to_vec();
        assert_eq!(
            from_bytes("x.gba", vec![1, 2], None).unwrap().console,
            Console::Gba
        );
        assert_eq!(
            from_bytes("x.nes", vec![1, 2], None).unwrap().console,
            Console::Nes
        );
        // An unknown extension falls back to the header.
        let r = from_bytes("download.bin", gba.clone(), None).unwrap();
        assert_eq!((r.console, r.name.as_str()), (Console::Gba, "download.bin"));
        assert_eq!(
            from_bytes("noext", nes.clone(), None).unwrap().console,
            Console::Nes
        );
        let e = from_bytes("what.bin", vec![0; 300], None)
            .err()
            .unwrap()
            .to_string();
        assert!(
            e.contains("can't tell which console what.bin is for"),
            "{e}"
        );
        assert!(!e.contains("--console"), "{e}");
        // A zip, by name or by its magic.
        let zip = make_zip(&[("readme.txt", b"hi", false), ("Game (USA).nes", &nes, true)]);
        for name in ["g.zip", "g"] {
            let r = from_bytes(name, zip.clone(), None).unwrap();
            assert_eq!(
                (r.console, r.name.as_str()),
                (Console::Nes, "Game (USA).nes")
            );
            assert_eq!(r.data, nes);
            assert!(r.file.is_none());
        }
    }
}
