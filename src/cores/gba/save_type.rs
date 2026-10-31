//! Save-type selection (pure, unit-tested).

use std::fmt;

/// A cartridge save chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveType {
    /// 32 KiB SRAM / FRAM.
    Sram,
    /// 64 KiB flash (512 Kbit).
    Flash64,
    /// 128 KiB flash (1 Mbit, two banks).
    Flash128,
    /// 512 B EEPROM (4 Kbit). mGBA grows it to 8 KiB if the game
    /// addresses past 512 B, so it's also the guess for "some EEPROM".
    Eeprom512,
    /// 8 KiB EEPROM (64 Kbit).
    Eeprom8k,
}

impl SaveType {
    /// The type a save file of `len` bytes was made for. Some emulators
    /// (mGBA included) append a 16-byte RTC block, so the low byte is
    /// ignored.
    pub fn from_size(len: u64) -> Option<SaveType> {
        match len & !0xFF {
            0x200 => Some(SaveType::Eeprom512),
            0x2000 => Some(SaveType::Eeprom8k),
            0x8000 => Some(SaveType::Sram),
            0x1_0000 => Some(SaveType::Flash64),
            0x2_0000 => Some(SaveType::Flash128),
            _ => None,
        }
    }

    /// Find the save library's ID string that Nintendo's SDK linked into
    /// the ROM (`EEPROM_V122`, `SRAM_V113`, `FLASH1M_V103`, ...). `None`
    /// if there is none, or if strings for different types are present.
    pub fn sniff(rom: &[u8]) -> Option<SaveType> {
        const IDS: &[(&[u8], SaveType)] = &[
            (b"EEPROM", SaveType::Eeprom512),
            (b"SRAM_F", SaveType::Sram),
            (b"SRAM", SaveType::Sram),
            (b"FLASH1M", SaveType::Flash128),
            (b"FLASH512", SaveType::Flash64),
            (b"FLASH", SaveType::Flash64),
        ];
        let mut found = None;
        // Every ID ends in `_V` + three digits; scan for that, then
        // check what precedes it.
        for i in 0..rom.len().saturating_sub(4) {
            if &rom[i..i + 2] != b"_V" || !rom[i + 2..i + 5].iter().all(u8::is_ascii_digit) {
                continue;
            }
            let before = &rom[..i];
            let Some(&(_, t)) = IDS.iter().find(|(id, _)| before.ends_with(id)) else {
                continue;
            };
            match found {
                None => found = Some(t),
                Some(prev) if prev == t => {}
                Some(_) => return None,
            }
        }
        found
    }

    pub fn label(self) -> &'static str {
        match self {
            SaveType::Sram => "SRAM 32K",
            SaveType::Flash64 => "flash 64K",
            SaveType::Flash128 => "flash 128K",
            SaveType::Eeprom512 => "EEPROM 512B",
            SaveType::Eeprom8k => "EEPROM 8K",
        }
    }
}

impl fmt::Display for SaveType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Where the save type came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Size of the existing save file.
    File,
    /// mGBA's per-game override table (by game code).
    Table,
    /// The ROM's save-library ID string.
    Rom,
    /// mGBA autodetects it on the game's first save access.
    Auto,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::File => "from .sav size",
            Source::Table => "from mGBA's game table",
            Source::Rom => "from ROM ID",
            Source::Auto => "autodetect",
        }
    }
}

/// Pick the save type: the existing file's size wins (it's what the
/// player's data is), then mGBA's override table if it set one, then
/// the ROM's ID string, else leave it to autodetection. Returns the type
/// to force, if any, and where the final type comes from.
pub fn decide(
    file: Option<SaveType>,
    table_set: bool,
    rom: Option<SaveType>,
) -> (Option<SaveType>, Source) {
    match (file, table_set, rom) {
        (Some(t), _, _) => (Some(t), Source::File),
        (None, true, _) => (None, Source::Table),
        (None, false, Some(t)) => (Some(t), Source::Rom),
        (None, false, None) => (None, Source::Auto),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(SaveType::from_size(512), Some(SaveType::Eeprom512));
        assert_eq!(SaveType::from_size(8192), Some(SaveType::Eeprom8k));
        assert_eq!(SaveType::from_size(32768), Some(SaveType::Sram));
        assert_eq!(SaveType::from_size(65536), Some(SaveType::Flash64));
        assert_eq!(SaveType::from_size(131072), Some(SaveType::Flash128));
        // With mGBA's 16-byte RTC trailer.
        assert_eq!(SaveType::from_size(131072 + 16), Some(SaveType::Flash128));
        for n in [0, 16, 100, 4096, 40000, 1 << 20] {
            assert_eq!(SaveType::from_size(n), None, "{n}");
        }
    }

    fn rom(with: &[&[u8]]) -> Vec<u8> {
        let mut v = vec![0u8; 4096];
        for (i, s) in with.iter().enumerate() {
            let at = 512 + i * 256;
            v[at..at + s.len()].copy_from_slice(s);
        }
        v
    }

    #[test]
    fn sniffing() {
        let t = |ids: &[&[u8]]| SaveType::sniff(&rom(ids));
        assert_eq!(t(&[b"FLASH1M_V103"]), Some(SaveType::Flash128));
        assert_eq!(t(&[b"FLASH512_V131"]), Some(SaveType::Flash64));
        assert_eq!(t(&[b"FLASH_V126"]), Some(SaveType::Flash64));
        assert_eq!(t(&[b"SRAM_V112"]), Some(SaveType::Sram));
        assert_eq!(t(&[b"SRAM_F_V100"]), Some(SaveType::Sram));
        assert_eq!(t(&[b"EEPROM_V124"]), Some(SaveType::Eeprom512));
        // Repeats are fine; conflicting types are ambiguous.
        assert_eq!(
            t(&[b"FLASH1M_V103", b"FLASH1M_V103"]),
            Some(SaveType::Flash128)
        );
        assert_eq!(t(&[b"SRAM_V112", b"EEPROM_V124"]), None);
        // Needs `_V` + 3 digits, and a known prefix.
        assert_eq!(t(&[b"FLASH1M_V1"]), None);
        assert_eq!(t(&[b"FLASH1M_Vabc"]), None);
        assert_eq!(t(&[b"FOO_V123"]), None);
        assert_eq!(t(&[]), None);
        // At the very end of the ROM.
        let mut v = vec![0u8; 64];
        v.extend_from_slice(b"SRAM_V113");
        assert_eq!(SaveType::sniff(&v), Some(SaveType::Sram));
        assert_eq!(SaveType::sniff(b"_V12"), None);
    }

    #[test]
    fn decision_order() {
        use SaveType::*;
        // The file's size beats everything.
        assert_eq!(
            decide(Some(Flash128), true, Some(Sram)),
            (Some(Flash128), Source::File)
        );
        // Then the table (already applied by reset: nothing to force).
        assert_eq!(decide(None, true, Some(Sram)), (None, Source::Table));
        // Then the ROM string.
        assert_eq!(
            decide(None, false, Some(Flash64)),
            (Some(Flash64), Source::Rom)
        );
        assert_eq!(decide(None, false, None), (None, Source::Auto));
    }
}
