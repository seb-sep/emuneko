//! Disc games: which files make one up, what to call it, and how to tell
//! it from another. A disc game is an `.m3u` playlist (one disc per line,
//! in order), or a single `.cue` (with its `.bin` tracks), `.chd` or
//! `.pbp`. Nothing here is console-specific beyond that file layout.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

/// Bytes of each file that go into a [`fingerprint`]: 16 CD sectors.
const SAMPLE: usize = 16 * 2352;

/// Extensions a disc image (one disc) can have.
pub const IMAGE_EXTENSIONS: [&str; 3] = ["cue", "chd", "pbp"];

fn ext(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whether `path` is a disc image or playlist, by extension.
pub fn is_disc_file(path: &Path) -> bool {
    let e = ext(path);
    e == "m3u" || IMAGE_EXTENSIONS.contains(&e.as_str())
}

/// A relative path that stays inside its folder.
fn contained(name: &str, from: &Path) -> Result<PathBuf> {
    let p = Path::new(name.trim());
    ensure!(
        !name.trim().is_empty()
            && p.is_relative()
            && p.components().all(|c| matches!(c, Component::Normal(_))),
        "{} refers to `{name}`, outside its own folder; keep the disc files together",
        from.display()
    );
    Ok(p.to_path_buf())
}

/// The discs an `.m3u` lists, as written (relative to the `.m3u`). Blank
/// lines and `#` comments are skipped.
pub fn m3u_entries(path: &Path) -> Result<Vec<PathBuf>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        out.push(contained(line, path)?);
    }
    ensure!(!out.is_empty(), "{} lists no discs", path.display());
    Ok(out)
}

/// The track files a `.cue` names (`FILE "x.bin" BINARY`), as written.
pub fn cue_files(text: &str, cue: &Path) -> Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        let Some(rest) = line
            .get(..4)
            .filter(|w| w.eq_ignore_ascii_case("file"))
            .and_then(|_| line.get(4..))
        else {
            continue;
        };
        let rest = rest.trim_start();
        let name = if let Some(q) = rest.strip_prefix('"') {
            q.split('"').next().unwrap_or("")
        } else {
            rest.rsplit_once(char::is_whitespace)
                .map_or(rest, |(n, _)| n)
        };
        let p = contained(name, cue)?;
        if !out.contains(&p) {
            out.push(p);
        }
    }
    ensure!(!out.is_empty(), "{} names no track files", cue.display());
    Ok(out)
}

/// One disc of a game, with every file it needs, all next to each other.
pub struct Disc {
    /// The `.cue`, `.chd` or `.pbp`.
    pub image: PathBuf,
    /// Everything it needs besides itself (the `.cue`'s tracks).
    pub tracks: Vec<PathBuf>,
}

impl Disc {
    /// `image` and its tracks, which must exist.
    pub fn read(image: &Path) -> Result<Disc> {
        ensure!(image.is_file(), "{} isn't a file", image.display());
        let dir = image.parent().unwrap_or(Path::new("."));
        let mut tracks = Vec::new();
        if ext(image) == "cue" {
            let text = std::fs::read_to_string(image)
                .with_context(|| format!("reading {}", image.display()))?;
            let missing: Vec<String> = cue_files(&text, image)?
                .into_iter()
                .filter_map(|t| {
                    let p = dir.join(&t);
                    if p.is_file() {
                        tracks.push(p);
                        None
                    } else {
                        Some(t.display().to_string())
                    }
                })
                .collect();
            ensure!(
                missing.is_empty(),
                "{} needs {}, which {} missing",
                image.display(),
                missing.join(", "),
                if missing.len() == 1 { "is" } else { "are" }
            );
        }
        Ok(Disc {
            image: image.to_path_buf(),
            tracks,
        })
    }

    /// Every file of the disc, image first.
    pub fn files(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.image).chain(self.tracks.iter())
    }
}

/// The discs `path` stands for: the ones an `.m3u` lists, or itself.
pub fn discs(path: &Path) -> Result<Vec<Disc>> {
    if ext(path) == "m3u" {
        let dir = path.parent().unwrap_or(Path::new("."));
        m3u_entries(path)?
            .iter()
            .map(|e| Disc::read(&dir.join(e)))
            .collect()
    } else {
        Ok(vec![Disc::read(path)?])
    }
}

/// A short id for the disc game at `path` (an `.m3u`, or a single image):
/// a CRC-32 and a size, so a game fits where a ROM's CRC and size do (the
/// library, snapshot headers). Covers each disc's `.cue` text, every file's
/// size, and the first 16 sectors of each; names and the `.m3u` itself
/// don't count, so renaming or regrouping files doesn't change it.
pub fn fingerprint(path: &Path) -> Result<(u32, u64)> {
    fingerprint_discs(&discs(path)?)
}

/// [`fingerprint`] of discs already read.
pub fn fingerprint_discs(all: &[Disc]) -> Result<(u32, u64)> {
    let mut crc = flate2::Crc::new();
    let mut total = 0u64;
    for disc in all {
        if ext(&disc.image) == "cue" {
            let text = std::fs::read(&disc.image)
                .with_context(|| format!("reading {}", disc.image.display()))?;
            crc.update(&(text.len() as u64).to_le_bytes());
            crc.update(&text);
        }
        for file in disc.files() {
            let f =
                std::fs::File::open(file).with_context(|| format!("reading {}", file.display()))?;
            let size = f.metadata()?.len();
            let mut head = Vec::with_capacity(SAMPLE);
            f.take(SAMPLE as u64).read_to_end(&mut head)?;
            crc.update(&size.to_le_bytes());
            crc.update(&head);
            total += size;
        }
    }
    Ok((crc.sum(), total))
}

/// A file name split into the game's name and its disc number: `Foo (USA)
/// (Disc 2).cue` is (`Foo (USA)`, Some(2)). Any tag shaped `(Disc N)`,
/// `(Disk N)` or `(Disc N of M)` counts, wherever it is; the extension goes.
pub fn split_disc_tag(file_name: &str) -> (String, Option<u32>) {
    let stem = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut number = None;
    let mut out = String::new();
    let mut rest = stem.as_str();
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let inner = &rest[open + 1..open + close];
        match (number, disc_number(inner)) {
            (None, Some(n)) => {
                number = Some(n);
                out.push_str(&rest[..open]);
            }
            _ => out.push_str(&rest[..open + close + 1]),
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    let name = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (name, number)
}

fn disc_number(tag: &str) -> Option<u32> {
    let lower = tag.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("disc")
        .or_else(|| lower.strip_prefix("disk"))?
        .trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = rest[digits.len()..].trim();
    let ok = after.is_empty()
        || after
            .strip_prefix("of")
            .is_some_and(|m| m.trim().chars().all(|c| c.is_ascii_digit()) && !m.trim().is_empty());
    if ok { digits.parse().ok() } else { None }
}

/// Several disc files that make one game.
#[derive(Debug, PartialEq, Eq)]
pub struct Group {
    /// The game's name, from its files' names.
    pub name: String,
    /// The files, in disc order.
    pub files: Vec<PathBuf>,
}

/// Sort disc files given together into games. Files tagged `(Disc N)` join
/// the game of the same name, in order of `N`; files without a tag are one
/// game together (their common name if they share one, else the first's).
/// An `.m3u` is a game of its own.
pub fn group(files: &[PathBuf]) -> Result<Vec<Group>> {
    let mut games: Vec<(String, Vec<(Option<u32>, PathBuf)>)> = Vec::new();
    let mut untagged: Vec<PathBuf> = Vec::new();
    let mut out = Vec::new();
    for f in files {
        let file_name = f
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (name, n) = split_disc_tag(&file_name);
        if ext(f) == "m3u" {
            out.push(Group {
                name,
                files: vec![f.clone()],
            });
        } else if n.is_some() {
            let key = name.to_lowercase();
            match games.iter_mut().find(|(k, _)| k.to_lowercase() == key) {
                Some((_, v)) => v.push((n, f.clone())),
                None => games.push((name, vec![(n, f.clone())])),
            }
        } else {
            untagged.push(f.clone());
        }
    }
    for (name, mut v) in games {
        v.sort_by_key(|(n, _)| *n);
        if let Some(w) = v.windows(2).find(|w| w[0].0 == w[1].0) {
            bail!(
                "{} and {} are both disc {} of {name}",
                w[0].1.display(),
                w[1].1.display(),
                w[0].0.unwrap_or(0)
            );
        }
        out.push(Group {
            name,
            files: v.into_iter().map(|(_, f)| f).collect(),
        });
    }
    if !untagged.is_empty() {
        untagged.sort();
        let name = untagged[0]
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push(Group {
            name,
            files: untagged,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("emuneko-disc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn disc_tags_come_off_names() {
        let t = |s: &str| split_disc_tag(s);
        assert_eq!(
            t("Final Fantasy VII (USA) (Disc 2).cue"),
            ("Final Fantasy VII (USA)".into(), Some(2))
        );
        assert_eq!(t("FF7 (Disk 3 of 3).chd"), ("FF7".into(), Some(3)));
        assert_eq!(t("Foo (Disc 1) (USA).cue"), ("Foo (USA)".into(), Some(1)));
        assert_eq!(t("Foo (USA).cue"), ("Foo (USA)".into(), None));
        assert_eq!(t("Foo (Disc One).cue"), ("Foo (Disc One)".into(), None));
    }

    #[test]
    fn cue_track_files_are_found() {
        let cue = "FILE \"Game (Track 1).bin\" BINARY\n  TRACK 01 MODE2/2352\n\
                   FILE Game2.bin BINARY\nFILE \"Game (Track 1).bin\" BINARY\n";
        let f = cue_files(cue, Path::new("x.cue")).unwrap();
        assert_eq!(
            f,
            [
                PathBuf::from("Game (Track 1).bin"),
                PathBuf::from("Game2.bin")
            ]
        );
        assert!(cue_files("FILE \"../x.bin\" BINARY", Path::new("x.cue")).is_err());
        assert!(cue_files("FILE \"/x.bin\" BINARY", Path::new("x.cue")).is_err());
        assert!(cue_files("REM nothing", Path::new("x.cue")).is_err());
    }

    #[test]
    fn grouping_orders_discs_and_keeps_games_apart() {
        let p = |s: &str| PathBuf::from(s);
        let g = group(&[
            p("FF7 (Disc 2).cue"),
            p("Other (Disc 1).cue"),
            p("FF7 (Disc 3).cue"),
            p("FF7 (Disc 1).cue"),
            p("Solo.chd"),
            p("List.m3u"),
        ])
        .unwrap();
        assert_eq!(g.len(), 4);
        assert_eq!(g[0].name, "List");
        let ff7 = g.iter().find(|g| g.name == "FF7").unwrap();
        assert_eq!(
            ff7.files,
            [
                p("FF7 (Disc 1).cue"),
                p("FF7 (Disc 2).cue"),
                p("FF7 (Disc 3).cue")
            ]
        );
        assert!(g.iter().any(|g| g.name == "Solo"));
        assert!(group(&[p("A (Disc 1).cue"), p("a (disc 1).chd")]).is_err());
    }

    #[test]
    fn fingerprint_ignores_names_and_sees_contents() {
        let d = tmp("fp");
        fs::write(d.join("a.bin"), vec![1u8; 50_000]).unwrap();
        fs::write(d.join("a.cue"), "FILE \"a.bin\" BINARY\n").unwrap();
        let one = fingerprint(&d.join("a.cue")).unwrap();
        let e = tmp("fp2");
        fs::write(e.join("a.bin"), vec![1u8; 50_000]).unwrap();
        fs::write(e.join("a.cue"), "FILE \"a.bin\" BINARY\n").unwrap();
        fs::write(e.join("x.m3u"), "a.cue\n").unwrap();
        assert_eq!(fingerprint(&e.join("x.m3u")).unwrap(), one);
        fs::write(e.join("a.bin"), vec![2u8; 50_000]).unwrap();
        assert_ne!(fingerprint(&e.join("a.cue")).unwrap(), one);
    }

    #[test]
    fn a_missing_track_is_named() {
        let d = tmp("missing");
        fs::write(d.join("a.cue"), "FILE \"a.bin\" BINARY\n").unwrap();
        let e = Disc::read(&d.join("a.cue")).err().unwrap().to_string();
        assert!(e.contains("a.bin") && e.contains("missing"), "{e}");
    }
}
