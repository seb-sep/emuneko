//! PlayStation BIOS images: telling a real one from any other file, which
//! region and version it is, what to call it in the library, and the
//! directory Beetle is pointed at.
//!
//! A BIOS is exactly 512 KiB and carries the kernel's version string,
//! `System ROM Version 3.0 11/18/96 A` (the letter is the region: `J`apan,
//! `A` North America, `E`urope), as well as Sony's copyright text. That is
//! how a file is recognized, whatever it is called. (A dump with a valid
//! string but damaged bytes can't be told apart without a table of
//! checksums; Beetle itself only warns about those.)
//!
//! Beetle looks for the BIOS by region in its system directory, under
//! fixed names ([`Region::beetle_name`]), and picks the region from the
//! disc. [`SystemDir`] is a directory with the best BIOS of each region
//! under those names.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

/// The size of every PlayStation BIOS image.
pub const SIZE: usize = 512 * 1024;

/// A disc's, and so a BIOS's, region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Region {
    Japan,
    NorthAmerica,
    Europe,
}

impl Region {
    pub const ALL: [Region; 3] = [Region::Japan, Region::NorthAmerica, Region::Europe];

    pub fn label(self) -> &'static str {
        match self {
            Region::Japan => "Japanese",
            Region::NorthAmerica => "North American",
            Region::Europe => "European",
        }
    }

    /// Short, for file names.
    fn short(self) -> &'static str {
        match self {
            Region::Japan => "jp",
            Region::NorthAmerica => "na",
            Region::Europe => "eu",
        }
    }

    /// What Beetle looks for first for this region.
    pub fn beetle_name(self) -> &'static str {
        match self {
            Region::Japan => "scph5500.bin",
            Region::NorthAmerica => "scph5501.bin",
            Region::Europe => "scph5502.bin",
        }
    }

    /// Some retail models of the region, for messages.
    pub fn models(self) -> &'static str {
        match self {
            Region::Japan => "SCPH-5500, 100",
            Region::NorthAmerica => "SCPH-1001, 5501, 7001, 101",
            Region::Europe => "SCPH-1002, 5502, 7002, 102",
        }
    }

    pub fn from_beetle_name(name: &str) -> Option<Region> {
        Region::ALL
            .into_iter()
            .find(|r| r.beetle_name().eq_ignore_ascii_case(name))
    }
}

/// What the kernel's version string says about a BIOS image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bios {
    pub region: Region,
    /// `3.0`
    pub version: String,
    /// `1996-11-18`, sortable.
    pub date: String,
}

impl Bios {
    /// The name it's kept under: `psx-v3.0-na-19961118.bin`.
    pub fn file_name(&self) -> String {
        format!(
            "psx-v{}-{}-{}.bin",
            self.version,
            self.region.short(),
            self.date.replace('-', "")
        )
    }

    /// `North American v3.0 (1996-11-18)`.
    pub fn describe(&self) -> String {
        format!("{} v{} ({})", self.region.label(), self.version, self.date)
    }

    /// Which of two for a region is better: v3.0, the version Beetle is
    /// written against, then the newest.
    fn rank(&self) -> (bool, &str) {
        (self.version == "3.0", &self.date)
    }
}

/// `data` as a BIOS image, or why it isn't one.
pub fn identify(data: &[u8]) -> Result<Bios> {
    ensure!(
        data.len() == SIZE,
        "it is {} bytes, and a PlayStation BIOS is exactly {SIZE} (512 KiB)",
        data.len()
    );
    ensure!(
        find(data, b"Sony Computer Entertainment").is_some(),
        "it isn't a PlayStation BIOS (no Sony copyright text)"
    );
    // The string sits at the very end of the image on every dump seen, but
    // anywhere will do.
    let mut from = 0;
    while let Some(at) = find(&data[from..], b"System ROM Version ") {
        let start = from + at + b"System ROM Version ".len();
        if let Some(b) = parse_version(&data[start..]) {
            return Ok(b);
        }
        from = start;
    }
    anyhow::bail!(
        "it has no `System ROM Version x.y mm/dd/yy R` string (the very first, \
         SCPH-1000, doesn't, and isn't recognized)"
    )
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `3.0 11/18/96 A` at the start of `s`.
fn parse_version(s: &[u8]) -> Option<Bios> {
    let s = s.get(..14)?;
    let d = |i: usize| s[i].is_ascii_digit();
    let ok = d(0)
        && s[1] == b'.'
        && d(2)
        && s[3] == b' '
        && d(4)
        && d(5)
        && s[6] == b'/'
        && d(7)
        && d(8)
        && s[9] == b'/'
        && d(10)
        && d(11)
        && s[12] == b' ';
    if !ok {
        return None;
    }
    let region = match s[13] {
        b'J' => Region::Japan,
        b'A' => Region::NorthAmerica,
        b'E' => Region::Europe,
        _ => return None,
    };
    let num = |i: usize| (s[i] - b'0') * 10 + (s[i + 1] - b'0');
    let (month, day, yy) = (num(4), num(7), num(10));
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // The PlayStation is from 1994.
    let year = if yy >= 90 { 1900 } else { 2000 } + u32::from(yy);
    Some(Bios {
        region,
        version: format!("{}.{}", s[0] as char, s[2] as char),
        date: format!("{year}-{month:02}-{day:02}"),
    })
}

/// A BIOS file on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub path: PathBuf,
    pub bios: Bios,
}

impl Installed {
    /// Read and identify `path`.
    pub fn read(path: &Path) -> Result<Installed> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let bios = identify(&data).with_context(|| format!("{}", path.display()))?;
        Ok(Installed {
            path: path.to_path_buf(),
            bios,
        })
    }
}

/// The BIOS to use for each region, in [`Region::ALL`] order: of `all`,
/// the best of that region (see [`Bios::rank`]); the first listed wins a
/// tie.
pub fn best_per_region(all: &[Installed]) -> Vec<(Region, &Installed)> {
    Region::ALL
        .into_iter()
        .filter_map(|r| {
            all.iter()
                .filter(|i| i.bios.region == r)
                .reduce(|a, b| if b.bios.rank() > a.bios.rank() { b } else { a })
                .map(|i| (r, i))
        })
        .collect()
}

/// Beetle logged that it couldn't find the BIOS for this region (and
/// booted the open one it carries instead).
#[derive(Debug)]
pub struct MissingBios(pub Region);

impl fmt::Display for MissingBios {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no {} PlayStation BIOS", self.0.label())
    }
}

impl std::error::Error for MissingBios {}

/// A directory for Beetle's system directory: one copy of the chosen BIOS
/// per region under the name Beetle looks for. Removed when dropped (keep
/// it until the game has loaded).
pub struct SystemDir(PathBuf);

impl SystemDir {
    /// Make one in the temp directory.
    pub fn create(choices: &[(Region, &Path)]) -> Result<SystemDir> {
        let dir = std::env::temp_dir().join(format!("emuneko-ps1-system-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let made = SystemDir(dir);
        for (region, from) in choices {
            let to = made.0.join(region.beetle_name());
            std::fs::copy(from, &to)
                .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
        }
        Ok(made)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SystemDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up image with a version string: 512 KiB of zeros, Sony's
    /// text, and the string.
    pub fn fake(version: &str) -> Vec<u8> {
        let mut d = vec![0u8; SIZE];
        let text = b"Sony Computer Entertainment Inc.";
        d[0x108..0x108 + text.len()].copy_from_slice(text);
        let s = format!("System ROM Version {version}");
        d[0x7ff32..0x7ff32 + s.len()].copy_from_slice(s.as_bytes());
        d
    }

    #[test]
    fn versions_and_regions_are_read() {
        let b = identify(&fake("3.0 11/18/96 A")).unwrap();
        assert_eq!(b.region, Region::NorthAmerica);
        assert_eq!((b.version.as_str(), b.date.as_str()), ("3.0", "1996-11-18"));
        assert_eq!(b.file_name(), "psx-v3.0-na-19961118.bin");
        assert_eq!(
            identify(&fake("5.0 06/23/03 E")).unwrap().date,
            "2003-06-23"
        );
        assert_eq!(
            identify(&fake("4.0 08/18/97 J")).unwrap().region,
            Region::Japan
        );
    }

    #[test]
    fn other_files_are_refused_with_a_reason() {
        let e = |d: &[u8]| identify(d).unwrap_err().to_string();
        assert!(e(&[0; 100]).contains("512 KiB"));
        assert!(e(&vec![0; SIZE]).contains("Sony"));
        let mut d = fake("3.0 11/18/96 A");
        d[0x7ff32..0x7ff32 + 33].fill(0);
        assert!(e(&d).contains("System ROM Version"));
        assert!(e(&fake("3.0 13/18/96 A")).contains("System ROM Version"));
        assert!(e(&fake("3.0 11/18/96 X")).contains("System ROM Version"));
    }

    #[test]
    fn the_best_of_a_region_is_v3_then_the_newest() {
        let mk = |v: &str| Installed {
            path: PathBuf::from(v),
            bios: identify(&fake(v)).unwrap(),
        };
        let all = [
            mk("2.2 12/04/95 A"),
            mk("4.5 05/25/00 A"),
            mk("3.0 11/18/96 A"),
            mk("4.4 03/24/00 E"),
            mk("4.5 05/25/00 E"),
        ];
        let best = best_per_region(&all);
        assert_eq!(best.len(), 2);
        assert_eq!(best[0].0, Region::NorthAmerica);
        assert_eq!(best[0].1.bios.version, "3.0");
        assert_eq!(best[1].0, Region::Europe);
        assert_eq!(best[1].1.bios.version, "4.5");
    }

    #[test]
    fn the_system_dir_has_beetles_names_and_goes_away() {
        let d = std::env::temp_dir().join(format!("emuneko-bios-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("anything.bin");
        std::fs::write(&f, fake("3.0 11/18/96 A")).unwrap();
        let sys = SystemDir::create(&[(Region::NorthAmerica, f.as_path())]).unwrap();
        let p = sys.path().to_path_buf();
        assert!(p.join("scph5501.bin").is_file());
        assert!(!p.join("scph5500.bin").exists());
        drop(sys);
        assert!(!p.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
