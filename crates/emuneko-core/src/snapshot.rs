//! Snapshot files (`.ens`): a whole console's state, as its emulator
//! serializes it ([`Core::snapshot`]), behind a small header saying what it
//! is, so a file that's not a snapshot, or one for another console, game
//! or emulator, is refused before the emulator ever sees it.
//!
//! All integers little-endian:
//!
//! ```text
//! magic        8 bytes   "EMUNEKO\x1a"
//! format       u16       FORMAT (refused if newer)
//! flags        u16       0; any bit set is refused (room for e.g. compression)
//! header len   u32       bytes of header fields that follow
//!   console    u8 len + UTF-8   "nes", "gba", "snes"
//!   emulator   u8 len + UTF-8   e.g. "mGBA 0.10.5"
//!   rom crc32  u32
//!   rom size   u64
//!   taken      i64       Unix time, milliseconds
//!   (fields a later format adds go here; older readers skip them)
//! state len    u64
//! state        the emulator's bytes, unchanged
//! ```
//!
//! [`Core::snapshot`]: crate::cores::Core::snapshot

use anyhow::{Context, Result, bail, ensure};

use crate::named::Named;
use crate::rom::Console;

/// File extension, without the dot.
pub const EXTENSION: &str = "ens";

const MAGIC: [u8; 8] = *b"EMUNEKO\x1a";
/// The format this code writes, and the newest it reads.
pub const FORMAT: u16 = 1;

/// What a snapshot is of.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub console: Console,
    /// The emulator and its version, e.g. "mGBA 0.10.5" ([`Core::emulator`]).
    ///
    /// [`Core::emulator`]: crate::cores::Core::emulator
    pub emulator: String,
    /// The ROM: CRC32 and size of its data, as loaded.
    pub rom_crc32: u32,
    pub rom_size: u64,
    /// When it was taken: Unix time in milliseconds.
    pub taken_ms: i64,
}

impl Header {
    /// Refuse a snapshot that isn't for this console, game and emulator.
    /// Each emulator still checks its own state's version on restore.
    pub fn check(
        &self,
        console: Console,
        emulator: &str,
        rom_crc32: u32,
        rom_size: u64,
    ) -> Result<()> {
        ensure!(
            self.console == console,
            "it's a {} snapshot, and this game is {}",
            self.console.label(),
            console.label()
        );
        ensure!(
            self.rom_crc32 == rom_crc32 && self.rom_size == rom_size,
            "it's for another ROM (CRC32 {:08x}, {} bytes; this one is {rom_crc32:08x}, \
             {rom_size} bytes)",
            self.rom_crc32,
            self.rom_size
        );
        // Same emulator, any version: whether an older state still loads is
        // the emulator's call.
        let family = |e: &str| e.split(' ').next().unwrap_or("").to_ascii_lowercase();
        ensure!(
            family(&self.emulator) == family(emulator),
            "it was taken with {}, and this game runs on {emulator}",
            self.emulator
        );
        Ok(())
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let s = &s.as_bytes()[..s.len().min(255)];
    out.push(s.len() as u8);
    out.extend_from_slice(s);
}

/// A snapshot file's bytes: `header`, then `state` unchanged.
pub fn encode(header: &Header, state: &[u8]) -> Vec<u8> {
    let mut fields = Vec::new();
    put_str(&mut fields, header.console.dir_name());
    put_str(&mut fields, &header.emulator);
    fields.extend_from_slice(&header.rom_crc32.to_le_bytes());
    fields.extend_from_slice(&header.rom_size.to_le_bytes());
    fields.extend_from_slice(&header.taken_ms.to_le_bytes());

    let mut out = Vec::with_capacity(32 + fields.len() + state.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&FORMAT.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    out.extend_from_slice(&fields);
    out.extend_from_slice(&(state.len() as u64).to_le_bytes());
    out.extend_from_slice(state);
    out
}

/// The header and the emulator's state from a snapshot file's bytes.
pub fn decode(data: &[u8]) -> Result<(Header, &[u8])> {
    let mut r = Reader(data);
    ensure!(
        r.take(MAGIC.len()).ok() == Some(&MAGIC[..]),
        "not an emuneko snapshot"
    );
    let format = r.u16()?;
    ensure!(
        format <= FORMAT,
        "snapshot format {format} is newer than this emuneko reads ({FORMAT}); update emuneko"
    );
    let flags = r.u16()?;
    ensure!(
        flags == 0,
        "snapshot uses features this emuneko doesn't know (flags {flags:#06x}); update emuneko"
    );
    let len = r.u32()? as usize;
    let mut h = Reader(r.take(len).context("snapshot header is cut short")?);
    let console = h.str()?;
    let console = Console::ALL
        .iter()
        .copied()
        .find(|c| c.dir_name() == console)
        .with_context(|| format!("snapshot is for an unknown console {console:?}"))?;
    let header = Header {
        console,
        emulator: h.str()?.to_string(),
        rom_crc32: h.u32()?,
        rom_size: h.u64()?,
        taken_ms: h.u64()? as i64,
    };
    let n = usize::try_from(r.u64()?).context("snapshot state size")?;
    let state = r.take(n).context("snapshot is cut short")?;
    ensure!(
        r.0.is_empty(),
        "snapshot has {} stray bytes at the end",
        r.0.len()
    );
    Ok((header, state))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.0.len() < n {
            bail!("snapshot is cut short");
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn str(&mut self) -> Result<&'a str> {
        let n = self.take(1)?[0] as usize;
        std::str::from_utf8(self.take(n)?).context("snapshot header has bad text")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            console: Console::Gba,
            emulator: "mGBA 0.10.5".into(),
            rom_crc32: 0xabcebbb1,
            rom_size: 16 << 20,
            taken_ms: 1_794_104_330_205,
        }
    }

    #[test]
    fn round_trips() {
        let file = encode(&header(), b"state bytes");
        let (h, state) = decode(&file).unwrap();
        assert_eq!(h, header());
        assert_eq!(state, b"state bytes");
    }

    #[test]
    fn bad_files_are_refused() {
        let good = encode(&header(), b"state bytes");
        let err = |d: &[u8]| decode(d).unwrap_err().to_string();
        assert!(err(b"").contains("not an emuneko snapshot"));
        assert!(err(b"PNG\x00garbage").contains("not an emuneko snapshot"));
        for n in [9, 14, 20, good.len() - 1] {
            assert!(
                err(&good[..n]).contains("cut short"),
                "{n}: {}",
                err(&good[..n])
            );
        }
        let mut newer = good.clone();
        newer[8..10].copy_from_slice(&(FORMAT + 1).to_le_bytes());
        assert!(err(&newer).contains("newer"));
        let mut flagged = good.clone();
        flagged[10] = 1;
        assert!(err(&flagged).contains("flags"));
        let mut long = good.clone();
        long.push(0);
        assert!(err(&long).contains("stray"));
    }

    #[test]
    fn later_header_fields_are_skipped() {
        // A future format with one more header field still reads (if its
        // format number were ours).
        let mut file = encode(&header(), b"s");
        let len_at = 12;
        let len = u32::from_le_bytes(file[len_at..len_at + 4].try_into().unwrap());
        let end = len_at + 4 + len as usize;
        file.splice(end..end, [7u8; 5]);
        file[len_at..len_at + 4].copy_from_slice(&(len + 5).to_le_bytes());
        assert_eq!(decode(&file).unwrap().1, b"s");
    }

    #[test]
    fn check_wants_the_same_console_game_and_emulator() {
        let h = header();
        h.check(Console::Gba, "mGBA 0.11.0", 0xabcebbb1, 16 << 20)
            .unwrap();
        let err = |c, e, crc| h.check(c, e, crc, 16 << 20).unwrap_err().to_string();
        assert!(err(Console::Nes, "tetanes 0.17", 0xabcebbb1).contains("GBA snapshot"));
        assert!(err(Console::Gba, "mGBA 0.10.5", 1).contains("another ROM"));
        assert!(err(Console::Gba, "VBA 1.0", 0xabcebbb1).contains("taken with mGBA"));
    }
}
