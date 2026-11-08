//! Snapshots from other emulators, brought into the library as `.ens`
//! files by `emuneko load`.
//!
//! Only Snes9x's own format for now: `#!s9xsnp:NNNN` and named blocks,
//! plain or gzipped. Snes9x (desktop, `.000`-`.009`) writes it, and so do
//! the apps built on it, like Delta on iOS (`.svs`). emuneko's SNES core
//! is Snes9x too, and reads every version up to its own, so the state is
//! kept byte for byte, behind an `.ens` header; it's test-restored before
//! it's saved.

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sha1::{Digest, Sha1};

use emuneko_core::cores::{self as core_api, Core};
use emuneko_core::pad::PadState;
use emuneko_core::rom::{self, Console};
use emuneko_core::{saves, snapshot};

use crate::library::{self, Game, Library};

const SNES9X_MAGIC: &[u8] = b"#!s9xsnp:";

/// A snapshot made by another emulator.
pub struct Foreign {
    pub console: Console,
    /// Which emulator, and its format version, for messages.
    pub from: String,
    /// What the file says the game was: Snes9x records the ROM's path
    /// (Delta's is `.../<SHA-1 of the ROM>.sfc`).
    pub rom_name: String,
    /// The state, as the emulator reads it (gunzipped).
    pub state: Vec<u8>,
}

/// `data` as another emulator's snapshot, if it is one.
pub fn detect(data: &[u8]) -> Option<Foreign> {
    let state = if data.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(data)
            .read_to_end(&mut out)
            .ok()?;
        out
    } else {
        data.to_vec()
    };
    if !state.starts_with(SNES9X_MAGIC) {
        return None;
    }
    let version = std::str::from_utf8(state.get(9..13)?).ok()?.to_string();
    // "#!s9xsnp:0009\n", then "NAM:000147:" and the name.
    let rom_name = block(&state[14..], b"NAM")
        .map(|b| {
            let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            String::from_utf8_lossy(&b[..end]).into_owned()
        })
        .unwrap_or_default();
    Some(Foreign {
        console: Console::Snes,
        from: format!(
            "Snes9x snapshot (format {})",
            version.trim_start_matches('0')
        ),
        rom_name,
        state,
    })
}

/// The first block, if it's `name`: `NAM:000147:` then 147 bytes.
fn block<'a>(data: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    if data.get(..3)? != name || data.get(3) != Some(&b':') || data.get(10) != Some(&b':') {
        return None;
    }
    let len: usize = std::str::from_utf8(data.get(4..10)?).ok()?.parse().ok()?;
    data.get(11..11 + len)
}

/// The library game `f` is for: `game` if given, else the one whose ROM
/// it names, by SHA-1 (Delta) or file name (Snes9x).
pub fn find_game(lib: &Library, f: &Foreign, game: Option<&str>) -> Result<Game> {
    if let Some(q) = game {
        return lib.lookup(q, Some(f.console));
    }
    let named = Path::new(&f.rom_name.replace('\\', "/"))
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let games: Vec<Game> = lib
        .games()?
        .into_iter()
        .filter(|g| g.console == f.console)
        .collect();
    let sha1 = named.len() == 40 && named.bytes().all(|b| b.is_ascii_hexdigit());
    for g in &games {
        let hit = if sha1 {
            let r = rom::load(&g.rom, Some(g.console))?;
            hex(&Sha1::digest(&r.data)).eq_ignore_ascii_case(&named)
        } else {
            !named.is_empty() && squash(&g.name) == squash(&named)
        };
        if hit {
            return Ok(g.clone());
        }
    }
    bail!(
        "no {} game in the library is the ROM this snapshot was taken with ({}); \
         `emuneko load` the ROM first, or name the game with --game",
        f.console.label(),
        if sha1 {
            format!("SHA-1 {named}")
        } else if named.is_empty() {
            "it doesn't say which".into()
        } else {
            format!("{named:?}")
        }
    )
}

/// Restore `f` into `game`'s ROM, without touching its save; if that
/// works, write it into the game's snapshots, stamped `at`. The stamp.
pub fn import(game: &Game, f: &Foreign, at: jiff::Timestamp) -> Result<String> {
    let r = rom::load(&game.rom, Some(game.console))?;
    let (crc, size) = (library::crc32(&r.data), r.data.len() as u64);
    let battery = saves::Battery::open(saves::Detached)?;
    let opts = core_api::Options::default();
    let emulator = core_api::open(r, battery, &opts, TryRestore(&f.state))
        .with_context(|| format!("{} doesn't load into {}", f.from, game.name))?;
    let header = snapshot::Header {
        console: game.console,
        emulator,
        rom_crc32: crc,
        rom_size: size,
        taken_ms: at.as_millisecond(),
    };
    let dir = game.snapshot_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = library::new_snapshot_path(&dir, at);
    saves::file::write_atomic(&path, &snapshot::encode(&header, &f.state))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default())
}

/// Restore the state and run a frame; the core's emulator string.
struct TryRestore<'a>(&'a [u8]);

impl core_api::WithCore for TryRestore<'_> {
    type Output = String;
    fn with<C: Core + 'static>(self, mut core: C) -> Result<String> {
        core.restore(self.0)?;
        core.step(PadState::default())?;
        Ok(core.emulator())
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snes9x(name: &str) -> Vec<u8> {
        let mut d = b"#!s9xsnp:0009\n".to_vec();
        d.extend(format!("NAM:{:06}:{name}\0", name.len() + 1).bytes());
        d.extend(b"CPU:000004:abcd");
        d
    }

    #[test]
    fn snes9x_snapshots_are_recognized_plain_or_gzipped() {
        let delta = "/var/mobile/x/Games/c65216760ba99178100a10d98457cf11496c2097.sfc";
        let plain = snes9x(delta);
        let f = detect(&plain).unwrap();
        assert_eq!(f.console, Console::Snes);
        assert_eq!(f.rom_name, delta);
        assert_eq!(f.from, "Snes9x snapshot (format 9)");
        assert_eq!(f.state, plain);

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &plain).unwrap();
        let f = detect(&gz.finish().unwrap()).unwrap();
        assert_eq!(f.state, plain, "kept gunzipped");

        assert!(detect(b"EMUNEKO\x1a").is_none());
        assert!(detect(b"#!s9xsnp").is_none());
        assert!(detect(&[0x1f, 0x8b, 0, 0]).is_none());
    }
}
