//! The game library: `~/.emuneko/roms/<console>/<game>/`, one folder per
//! game holding, under fixed names, its ROM (`rom.nes`/`rom.gba`/`rom.sfc`,
//! extracted if it came in a zip), its battery save (`save.sav`) and
//! `game.toml` (CRC32 and size, where it was imported from), and
//! `snapshots/`, the snapshots taken while playing it
//! (`<UTC time>.ens`, see [`Game::snapshots`]).
//!
//! The folder's name is the game's name, and nothing else repeats it, so
//! renaming a game is renaming its folder. An imported game is named after
//! its ROM's file name without the extension (the entry's name for a zip,
//! e.g. "Mega Man Zero (USA, Europe)"): iNES headers carry no title, and
//! No-Intro style file names are the best names around.
//!
//! The library is just folders: one added by hand is still found, by its
//! ROM (`rom.<ext>`, one named after the folder, or the only ROM in it),
//! and played with the `.sav` beside that ROM. Reading the library never
//! changes it; `emuneko tidy` ([`Library::tidy`]) moves such folders, and
//! ones from before the fixed names, onto them: the ROM becomes
//! `rom.<ext>` and the `.sav` beside it `save.sav`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use emuneko_core::cores::ps1::bios::{self, Bios, Installed};
use emuneko_core::disc;
use emuneko_core::named::Named;
use emuneko_core::rom::{self, Console, Rom};
use emuneko_core::saves::file::write_atomic;
use emuneko_core::snapshot::EXTENSION as SNAPSHOT_EXT;

/// Metadata file in each game folder.
const META: &str = "game.toml";
/// The ROM in each game folder is `rom.<ext>`.
const ROM_STEM: &str = "rom";
/// The battery save in each game folder.
const SAVE: &str = "save.sav";
/// In a disc console's folder, the folder holding its BIOS: not a game.
const BIOS_DIR: &str = "bios";
/// The snapshots folder in each game folder.
const SNAPSHOTS: &str = "snapshots";
/// How a snapshot's time is written in its file name: UTC, sortable, no
/// `:` (not allowed in file names everywhere).
const STAMP: &str = "%Y-%m-%dT%H-%M-%SZ";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct Meta {
    /// CRC32 of the ROM, as 8 hex digits (with `size`, how a ROM being
    /// imported is recognized as one already in the library).
    crc32: String,
    size: u64,
    /// Where it was imported from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    /// Before fixed names: the ROM file. Read to tidy the folder up, never
    /// written.
    #[serde(default, skip_serializing)]
    rom: Option<String>,
    /// Before fixed names: the name, now the folder's. Never written.
    #[serde(default, skip_serializing)]
    name: Option<String>,
}

/// A game in the library.
#[derive(Debug, Clone, PartialEq)]
pub struct Game {
    pub console: Console,
    pub name: String,
    pub dir: PathBuf,
    /// The ROM file.
    pub rom: PathBuf,
    /// The battery save (it may not exist yet).
    save: PathBuf,
    /// `(crc32, size)`, if `game.toml` has them.
    id: Option<(u32, u64)>,
    /// What `emuneko tidy` would do to the folder.
    plan: Plan,
}

impl Game {
    /// The battery save: `save.sav` in the game's folder (until the folder
    /// is tidied, maybe an old one beside the ROM).
    pub fn save(&self) -> PathBuf {
        self.save.clone()
    }

    /// What [`Library::tidy`] would do to the folder; empty if it's on the
    /// fixed names.
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Where its snapshots go: `snapshots/` in the game's folder.
    pub fn snapshot_dir(&self) -> PathBuf {
        self.dir.join(SNAPSHOTS)
    }

    /// Its snapshots, newest first. None yet (or no folder) is empty.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>> {
        snapshots_in(&self.snapshot_dir())
    }

    /// The snapshot `which` names: `latest`, or a time as in its file
    /// name, or the start of one (`2026-11-07T15`; `:` for `-` is fine
    /// too), if only one starts that way.
    pub fn find_snapshot(&self, which: &str) -> Result<Snapshot> {
        let all = self.snapshots()?;
        if all.is_empty() {
            bail!(
                "{} has no snapshots yet; take one while playing (the `snapshot` key, t by default)",
                self.name
            );
        }
        if which == "latest" {
            return Ok(all.into_iter().next().expect("not empty"));
        }
        let want = which.trim().replace(':', "-");
        let want = want
            .strip_suffix(&format!(".{SNAPSHOT_EXT}"))
            .unwrap_or(&want);
        if let Some(s) = all.iter().find(|s| s.stamp == want) {
            return Ok(s.clone());
        }
        let hits: Vec<&Snapshot> = all.iter().filter(|s| s.stamp.starts_with(want)).collect();
        match hits.as_slice() {
            [s] => Ok((*s).clone()),
            [] => bail!(
                "{} has no snapshot {which:?}; its snapshots (`emuneko list {:?}`):\n{}",
                self.name,
                self.name,
                list_stamps(&all)
            ),
            many => bail!(
                "{which:?} starts several of {}'s snapshots, give more of the time:\n{}",
                self.name,
                list_stamps(&many.iter().map(|s| (*s).clone()).collect::<Vec<_>>())
            ),
        }
    }
}

fn list_stamps(s: &[Snapshot]) -> String {
    s.iter()
        .map(|s| format!("  {}", s.stamp))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A snapshot file in a game's `snapshots/`.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub path: PathBuf,
    /// Its name without `.ens`: the UTC time it was taken, e.g.
    /// `2026-11-07T15-04-05Z` (with `-2`, `-3`... after it for more than
    /// one in a second).
    pub stamp: String,
    pub size: u64,
    /// When the file was written.
    pub modified: Option<SystemTime>,
}

/// The `.ens` files in `dir`, newest first.
fn snapshots_in(dir: &Path) -> Result<Vec<Snapshot>> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        let path = e.path();
        if path.extension().is_none_or(|x| x != SNAPSHOT_EXT) || !path.is_file() {
            continue;
        }
        let Some(stamp) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let meta = e.metadata().ok();
        out.push(Snapshot {
            stamp: stamp.to_string(),
            size: meta.as_ref().map_or(0, |m| m.len()),
            modified: meta.and_then(|m| m.modified().ok()),
            path,
        });
    }
    // The time, then the -N after it, as a number.
    let key = |s: &Snapshot| -> (String, u32) {
        match s.stamp.rsplit_once("Z-") {
            Some((t, n)) => (t.to_string(), n.parse().unwrap_or(0)),
            None => (s.stamp.trim_end_matches('Z').to_string(), 0),
        }
    };
    out.sort_by_key(|s| std::cmp::Reverse(key(s)));
    Ok(out)
}

/// After the time in an automatic snapshot's name.
const AUTO: &str = "-auto";

impl Snapshot {
    /// Taken automatically (see [`prune_auto_snapshots`]).
    pub fn is_auto(&self) -> bool {
        self.stamp.contains(&format!("Z{AUTO}"))
    }
}

/// Delete all but the newest `keep` automatic snapshots in `dir`.
pub fn prune_auto_snapshots(dir: &Path, keep: usize) -> Result<()> {
    for s in snapshots_in(dir)?
        .into_iter()
        .filter(Snapshot::is_auto)
        .skip(keep)
    {
        fs::remove_file(&s.path).with_context(|| format!("deleting {}", s.path.display()))?;
    }
    Ok(())
}

/// A path in `dir` for a new snapshot taken at `at`, not yet taken;
/// `auto`: an automatic one, `<UTC time>-auto.ens`.
pub fn new_snapshot_path(dir: &Path, at: jiff::Timestamp, auto: bool) -> PathBuf {
    let stamp = format!("{}{}", at.strftime(STAMP), if auto { AUTO } else { "" });
    let mut path = dir.join(format!("{stamp}.{SNAPSHOT_EXT}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stamp}-{n}.{SNAPSHOT_EXT}"));
        n += 1;
    }
    path
}

/// How [`Library::tidy`] moves a game folder onto the fixed names.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// Files to rename, `(from, to)`.
    pub renames: Vec<(PathBuf, PathBuf)>,
    /// Files to create, `(path, text)`: the `rom.m3u` of a hand-made disc
    /// folder.
    pub writes: Vec<(PathBuf, String)>,
    /// `game.toml` still has the `name` and `rom` it used to, to drop.
    pub meta: bool,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.renames.is_empty() && self.writes.is_empty() && !self.meta
    }
}

/// What [`Library::install_bios`] did.
#[derive(Debug)]
pub struct BiosInstalled {
    pub bios: Bios,
    /// Where it is in the library.
    pub path: PathBuf,
    /// `false`: the same file was already there.
    pub added: bool,
}

/// What [`Library::import`] did.
#[derive(Debug)]
pub struct Imported {
    pub game: Game,
    /// `false`: the ROM was already in the library.
    pub added: bool,
    /// A `.sav` next to the source that was copied into the game's folder.
    pub copied_save: Option<PathBuf>,
}

pub struct Library {
    root: PathBuf,
}

impl Library {
    /// `~/.emuneko/roms`.
    pub fn open() -> Result<Library> {
        let home = crate::config::home_dir()
            .context("$HOME isn't set, so there's no ~/.emuneko/roms library")?;
        Ok(Library::at(home.join("roms")))
    }

    pub fn at(root: impl Into<PathBuf>) -> Library {
        Library { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn console_dir(&self, c: Console) -> PathBuf {
        self.root.join(c.dir_name())
    }

    /// Every game, by console then name. No library yet means no games.
    pub fn games(&self) -> Result<Vec<Game>> {
        let mut games = Vec::new();
        for &console in Console::ALL {
            let dir = self.console_dir(console);
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
            };
            for entry in entries {
                let path = entry?.path();
                if path.is_dir()
                    && !(console.is_disc() && path.file_name().is_some_and(|n| n == BIOS_DIR))
                    && let Some(g) = read_game(console, &path)?
                {
                    games.push(g);
                }
            }
        }
        games.sort_by_key(|g| (g.console.dir_name(), g.name.to_lowercase()));
        Ok(games)
    }

    /// The library's copy of `rom`, if it has one.
    pub fn find_rom(&self, rom: &Rom) -> Result<Option<Game>> {
        ensure!(
            !rom.console.is_disc(),
            "{} is a disc game; those go in with `import_discs`",
            rom.name
        );
        let id = (crc32(&rom.data), rom.data.len() as u64);
        for g in self
            .games()?
            .into_iter()
            .filter(|g| g.console == rom.console)
        {
            let same_id = match g.id {
                Some(gid) => gid == id,
                // Added by hand: compare by size first, then hash.
                None => fs::metadata(&g.rom).is_ok_and(|m| m.len() == id.1),
            };
            if same_id && fs::read(&g.rom).is_ok_and(|d| d == rom.data) {
                return Ok(Some(g));
            }
        }
        Ok(None)
    }

    /// Add `rom` (read from `source`) to the library, unless it's already
    /// there, named after its file. A new game also gets the `.sav` next to
    /// `source`, if any.
    #[cfg(test)]
    pub fn import(&self, rom: &Rom, source: &Path) -> Result<Imported> {
        self.import_as(rom, source, None)
    }

    /// [`Library::import`], named `name` if given (made safe as a folder
    /// name; an error if another game already has it) instead of after the
    /// ROM's file. A ROM already in the library keeps its name.
    pub fn import_as(&self, rom: &Rom, source: &Path, name: Option<&str>) -> Result<Imported> {
        ensure!(
            !rom.console.is_disc(),
            "{} is a disc game; those go in with `import_discs`",
            rom.name
        );
        if let Some(game) = self.find_rom(rom)? {
            return Ok(Imported {
                game,
                added: false,
                copied_save: None,
            });
        }
        let (name, dir) = self.new_game_dir(rom.console, name, game_name(rom, source))?;
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let rom_path = dir.join(format!("{ROM_STEM}.{}", rom.console.extension()));
        write_atomic(&rom_path, &rom.data)
            .with_context(|| format!("writing {}", rom_path.display()))?;
        let meta = Meta {
            crc32: format!("{:08x}", crc32(&rom.data)),
            size: rom.data.len() as u64,
            source: source.canonicalize().ok().map(|p| p.display().to_string()),
            rom: None,
            name: None,
        };
        let meta_path = dir.join(META);
        write_atomic(&meta_path, toml::to_string(&meta)?.as_bytes())
            .with_context(|| format!("writing {}", meta_path.display()))?;
        let game = Game {
            console: rom.console,
            name,
            save: dir.join(SAVE),
            dir,
            rom: rom_path,
            id: Some((crc32(&rom.data), meta.size)),
            plan: Plan::default(),
        };
        let old_save = rom::save_path(source);
        let copied_save = match fs::read(&old_save) {
            Ok(d) => {
                write_atomic(&game.save(), &d)
                    .with_context(|| format!("copying {}", old_save.display()))?;
                Some(old_save)
            }
            Err(_) => None,
        };
        Ok(Imported {
            game,
            added: true,
            copied_save,
        })
    }

    /// Where PS1 BIOS images are kept: `ps1/bios`, not a game.
    pub fn bios_dir(&self) -> PathBuf {
        self.console_dir(Console::Ps1).join(BIOS_DIR)
    }

    /// The BIOS images in [`bios_dir`](Self::bios_dir), by what is in them,
    /// not what they are called; other files are ignored. Reads only.
    pub fn installed_bios(&self) -> Result<Vec<Installed>> {
        let dir = self.bios_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
        };
        let mut out = Vec::new();
        for e in entries {
            let path = e?.path();
            if path.is_file()
                && fs::metadata(&path).is_ok_and(|m| m.len() == bios::SIZE as u64)
                && let Ok(i) = Installed::read(&path)
            {
                out.push(i);
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// Keep a copy of the BIOS image `src` in the library, as
    /// `psx-v<version>-<region>-<date>.bin`. An identical file already
    /// there (under any name) is left as it is; a different one under the
    /// same name is an error, never overwritten.
    pub fn install_bios(&self, src: &Path) -> Result<BiosInstalled> {
        let data = fs::read(src).with_context(|| format!("reading {}", src.display()))?;
        let bios = bios::identify(&data).with_context(|| src.display().to_string())?;
        for i in self.installed_bios()? {
            if fs::read(&i.path).is_ok_and(|d| d == data) {
                return Ok(BiosInstalled {
                    bios,
                    path: i.path,
                    added: false,
                });
            }
        }
        let dir = self.bios_dir();
        let path = dir.join(bios.file_name());
        ensure!(
            !path.exists(),
            "{} is already there with other contents; not overwriting it",
            path.display()
        );
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        write_atomic(&path, &data).with_context(|| format!("writing {}", path.display()))?;
        Ok(BiosInstalled {
            bios,
            path,
            added: true,
        })
    }

    /// A folder for a new game: `name` if given (an error if taken), else
    /// `default`, with ` (2)`, ` (3)`... after it until one is free.
    fn new_game_dir(
        &self,
        console: Console,
        name: Option<&str>,
        default: String,
    ) -> Result<(String, PathBuf)> {
        let console_dir = self.console_dir(console);
        let base = match name {
            Some(n) => {
                let safe = safe_name(n);
                ensure!(!safe.is_empty(), "{n:?} can't be a game name");
                ensure!(
                    !(console.is_disc() && safe.eq_ignore_ascii_case(BIOS_DIR)),
                    "{n:?} is where the BIOS is kept, not a game name"
                );
                let dir = console_dir.join(&safe);
                ensure!(
                    !dir.exists(),
                    "another {} game is already named {safe:?} ({})",
                    console.dir_name(),
                    dir.display()
                );
                safe
            }
            None if console.is_disc() && default.eq_ignore_ascii_case(BIOS_DIR) => {
                format!("{default} game")
            }
            None => default,
        };
        Ok((1..)
            .map(|n| {
                let name = if n == 1 {
                    base.clone()
                } else {
                    format!("{base} ({n})")
                };
                let dir = console_dir.join(&name);
                (name, dir)
            })
            .find(|(_, dir)| !dir.exists())
            .expect("some suffix is free"))
    }

    /// Add a disc game to the library: `files` are its discs in order (each
    /// a `.cue`, `.chd` or `.pbp`), or the one `.m3u` listing them. Every
    /// file each needs comes along (a `.cue`'s tracks) under its own name,
    /// and `rom.m3u` lists the discs. Already there (same discs, whatever
    /// the file names) is a no-op. A missing track is an error before
    /// anything is written. Named `name`, else `default_name`.
    pub fn import_discs(
        &self,
        files: &[PathBuf],
        name: Option<&str>,
        default_name: &str,
    ) -> Result<Imported> {
        ensure!(!files.is_empty(), "no disc files given");
        // (disc, where its image goes, relative to the game's folder)
        let mut discs: Vec<(disc::Disc, PathBuf)> = Vec::new();
        if let [one] = files
            && one
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("m3u"))
        {
            let base = one.parent().unwrap_or(Path::new("."));
            for entry in disc::m3u_entries(one)? {
                discs.push((disc::Disc::read(&base.join(&entry))?, entry));
            }
        } else {
            for f in files {
                ensure!(
                    !f.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u")),
                    "{}: an .m3u is a game by itself; load it on its own",
                    f.display()
                );
                let rel = PathBuf::from(f.file_name().context("a disc file has a name")?);
                discs.push((disc::Disc::read(f)?, rel));
            }
        }
        let all: Vec<disc::Disc> = discs
            .iter()
            .map(|(d, _)| disc::Disc {
                image: d.image.clone(),
                tracks: d.tracks.clone(),
            })
            .collect();
        let id = disc::fingerprint_discs(&all)?;
        if let Some(game) = self.find_disc_game(id)? {
            return Ok(Imported {
                game,
                added: false,
                copied_save: None,
            });
        }
        // Every file and where it goes; one place can't be two files.
        let mut copies: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (d, rel) in &discs {
            let from_dir = d.image.parent().unwrap_or(Path::new("."));
            let to_dir = rel.parent().unwrap_or(Path::new(""));
            let mut put = |from: &Path, to: PathBuf| -> Result<()> {
                let canon = from.canonicalize().unwrap_or_else(|_| from.to_path_buf());
                match copies.iter().find(|(_, t)| *t == to) {
                    Some((f, _)) if *f == canon => {}
                    Some(_) => bail!(
                        "two different files would both be {} in the game's folder; \
                         rename one of them",
                        to.display()
                    ),
                    None => copies.push((canon, to)),
                }
                Ok(())
            };
            put(&d.image, rel.clone())?;
            for t in &d.tracks {
                let tail = t
                    .strip_prefix(from_dir)
                    .context("a track is beside its cue")?;
                put(t, to_dir.join(tail))?;
            }
        }
        let console = Console::Ps1;
        let (name, dir) = self.new_game_dir(console, name, {
            let n = safe_name(default_name);
            if n.is_empty() { "game".into() } else { n }
        })?;
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let done = (|| -> Result<Game> {
            for (from, to) in &copies {
                let to = dir.join(to);
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(from, &to)
                    .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
            }
            let rom_path = dir.join(format!("{ROM_STEM}.{}", console.extension()));
            write_atomic(
                &rom_path,
                m3u_text(discs.iter().map(|(_, r)| r.as_path())).as_bytes(),
            )
            .with_context(|| format!("writing {}", rom_path.display()))?;
            let meta = Meta {
                crc32: format!("{:08x}", id.0),
                size: id.1,
                source: files
                    .first()
                    .and_then(|f| f.canonicalize().ok())
                    .map(|p| p.display().to_string()),
                rom: None,
                name: None,
            };
            let meta_path = dir.join(META);
            write_atomic(&meta_path, toml::to_string(&meta)?.as_bytes())
                .with_context(|| format!("writing {}", meta_path.display()))?;
            Ok(Game {
                console,
                name: name.clone(),
                save: dir.join(SAVE),
                dir: dir.clone(),
                rom: rom_path,
                id: Some(id),
                plan: Plan::default(),
            })
        })();
        match done {
            Ok(game) => Ok(Imported {
                game,
                added: true,
                copied_save: None,
            }),
            Err(e) => {
                // Our own, new folder: leave no half-copied game behind.
                let _ = fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    /// The PS1 game with this fingerprint, if the library has one.
    fn find_disc_game(&self, id: (u32, u64)) -> Result<Option<Game>> {
        for g in self.games()?.into_iter().filter(|g| g.console.is_disc()) {
            let gid = match g.id {
                Some(gid) => Some(gid),
                None => disc::fingerprint(&g.rom).ok(),
            };
            if gid == Some(id) {
                return Ok(Some(g));
            }
        }
        Ok(None)
    }

    /// Move every game folder that isn't on the fixed names onto them, as
    /// [`Game::plan`] says (nothing if `dry_run`). Returns the games that
    /// weren't, as they were. Nothing is ever overwritten.
    pub fn tidy(&self, dry_run: bool) -> Result<Vec<Game>> {
        let untidy: Vec<Game> = self
            .games()?
            .into_iter()
            .filter(|g| !g.plan.is_empty())
            .collect();
        if dry_run {
            return Ok(untidy);
        }
        for g in &untidy {
            for (from, to) in &g.plan.renames {
                ensure!(
                    !to.exists(),
                    "not renaming {} to {}: that's already there",
                    from.display(),
                    to.display()
                );
                fs::rename(from, to)
                    .with_context(|| format!("renaming {} to {}", from.display(), to.display()))?;
            }
            for (path, text) in &g.plan.writes {
                ensure!(
                    !path.exists(),
                    "not writing {}: that's already there",
                    path.display()
                );
                write_atomic(path, text.as_bytes())
                    .with_context(|| format!("writing {}", path.display()))?;
            }
            if g.plan.meta {
                let path = g.dir.join(META);
                let meta: Meta = toml::from_str(&fs::read_to_string(&path)?)
                    .with_context(|| format!("reading {}", path.display()))?;
                write_atomic(&path, toml::to_string(&meta)?.as_bytes())
                    .with_context(|| format!("writing {}", path.display()))?;
            }
        }
        Ok(untidy)
    }

    /// The one game `query` names, ignoring case and punctuation: an exact
    /// name wins, then names containing the whole query ("megaman 2" →
    /// "Mega Man 2 (USA)", not "Mega Man Zero 2"), then names containing
    /// every word of it. `console` narrows the search.
    pub fn lookup(&self, query: &str, console: Option<Console>) -> Result<Game> {
        let (games, hits) = self.matching(query, console)?;
        match hits.as_slice() {
            [g] => Ok(g.clone()),
            [] if games == 0 => bail!(
                "the library ({}) has no games yet; run `emuneko <rom or zip>` or \
                 `emuneko add <rom or zip>` to add one",
                self.root.display()
            ),
            [] => bail!("no game in the library matches {query:?} (see `emuneko list`)"),
            many => bail!(
                "{query:?} matches several games, be more specific{}:\n{}",
                if console.is_none() && many.iter().any(|g| g.console != many[0].console) {
                    " or pass --console"
                } else {
                    ""
                },
                many.iter()
                    .map(|g| format!("  {} {}", g.console.dir_name(), g.name))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        }
    }

    /// Every game `query` names, by the rules of [`lookup`](Self::lookup)
    /// (the best tier that has any), and how many games were searched.
    pub fn matching(&self, query: &str, console: Option<Console>) -> Result<(usize, Vec<Game>)> {
        let games: Vec<Game> = self
            .games()?
            .into_iter()
            .filter(|g| console.is_none_or(|c| g.console == c))
            .collect();
        let q = squash(query);
        let words: Vec<String> = query.split_whitespace().map(squash).collect();
        let tiers: [&dyn Fn(&str) -> bool; 3] = [
            &|n| n == q,
            &|n| !q.is_empty() && n.contains(q.as_str()),
            &|n| !words.is_empty() && words.iter().all(|w| n.contains(w.as_str())),
        ];
        let hits: Vec<&Game> = tiers
            .iter()
            .map(|t| {
                games
                    .iter()
                    .filter(|g| t(&squash(&g.name)))
                    .collect::<Vec<_>>()
            })
            .find(|h| !h.is_empty())
            .unwrap_or_default();
        let hits = hits.into_iter().cloned().collect();
        Ok((games.len(), hits))
    }
}

/// A game folder, as it is: reading never changes anything. `None` if
/// there's no ROM.
fn read_game(console: Console, dir: &Path) -> Result<Option<Game>> {
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta_path = dir.join(META);
    let meta: Option<Meta> = match fs::read_to_string(&meta_path) {
        Ok(text) => Some(
            toml::from_str(&text).with_context(|| format!("reading {}", meta_path.display()))?,
        ),
        Err(_) => None,
    };
    let Some((rom, save, mut plan)) = locate(console, dir, &folder, meta.as_ref())? else {
        return Ok(None);
    };
    plan.meta = meta
        .as_ref()
        .is_some_and(|m| m.rom.is_some() || m.name.is_some());
    let id = meta
        .as_ref()
        .and_then(|m| u32::from_str_radix(&m.crc32, 16).ok().map(|c| (c, m.size)));
    Ok(Some(Game {
        console,
        name: folder,
        dir: dir.to_path_buf(),
        rom,
        save,
        id,
        plan,
    }))
}

/// `dir`'s ROM and save as they are now, and what `emuneko tidy` would
/// rename to put them on the fixed names. Changes nothing.
///
/// - The ROM is `rom.<ext>` if there is one, else the one `game.toml`
///   names, else the one named after the folder, else the only ROM there.
///   Tidying renames it `rom.<its extension>`.
/// - The save is `save.sav`, or until tidied, the `.sav` beside an old ROM
///   (same stem) if there's no `save.sav`. Tidying renames that one.
///
/// `None` if there's no ROM.
fn locate(
    console: Console,
    dir: &Path,
    folder: &str,
    meta: Option<&Meta>,
) -> Result<Option<(PathBuf, PathBuf, Plan)>> {
    if console.is_disc() {
        return locate_disc(dir);
    }
    let is_rom = |p: &Path| {
        p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .and_then(Console::from_file_name)
                == Some(console)
    };
    let mut roms: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| is_rom(p))
        .collect();
    roms.sort();
    let stem_is = |p: &Path, stem: &str| p.file_stem().is_some_and(|s| s == stem);
    let save = dir.join(SAVE);
    let mut plan = Plan::default();
    if let Some(r) = roms.iter().find(|p| stem_is(p, ROM_STEM)) {
        return Ok(Some((r.clone(), save, plan)));
    }
    let legacy = meta
        .and_then(|m| m.rom.as_deref())
        .map(|f| dir.join(f))
        .filter(|p| is_rom(p))
        .or_else(|| roms.iter().find(|p| stem_is(p, folder)).cloned())
        .or_else(|| (roms.len() == 1).then(|| roms[0].clone()));
    let Some(old) = legacy else {
        return Ok(None);
    };
    let ext = old
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| console.extension().to_owned());
    plan.renames
        .push((old.clone(), dir.join(format!("{ROM_STEM}.{ext}"))));
    let old_save = rom::save_path(&old);
    let save = if old_save.is_file() && !save.exists() {
        plan.renames.push((old_save.clone(), save));
        old_save
    } else {
        save
    };
    Ok(Some((old, save, plan)))
}

/// [`locate`] for a disc game. `rom.m3u` is the game. Without one: the one
/// `.m3u` there (tidying renames it), else the discs there (`.cue`s, else
/// `.chd`s, else `.pbp`s, by name), which tidying lists in a new `rom.m3u`;
/// until then a lone disc plays as it is, and several don't (there's no
/// playlist to play).
fn locate_disc(dir: &Path) -> Result<Option<(PathBuf, PathBuf, Plan)>> {
    let m3u = dir.join(format!("{ROM_STEM}.m3u"));
    let save = dir.join(SAVE);
    if m3u.is_file() {
        return Ok(Some((m3u, save, Plan::default())));
    }
    let files: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    let with_ext = |ext: &str| {
        let mut v: Vec<PathBuf> = files
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)))
            .cloned()
            .collect();
        v.sort();
        v
    };
    let mut plan = Plan::default();
    let lists = with_ext("m3u");
    if let [one] = lists.as_slice() {
        plan.renames.push((one.clone(), m3u));
        return Ok(Some((one.clone(), save, plan)));
    }
    if !lists.is_empty() {
        return Ok(None);
    }
    let Some(images) = ["cue", "chd", "pbp"]
        .iter()
        .map(|e| with_ext(e))
        .find(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    let names: Vec<&Path> = images
        .iter()
        .filter_map(|p| p.file_name().map(Path::new))
        .collect();
    plan.writes
        .push((m3u.clone(), m3u_text(names.iter().copied())));
    let rom = if let [one] = images.as_slice() {
        one.clone()
    } else {
        m3u
    };
    Ok(Some((rom, save, plan)))
}

/// The text of a `rom.m3u` listing `discs`, one per line.
fn m3u_text<'a>(discs: impl Iterator<Item = &'a Path>) -> String {
    discs
        .map(|d| {
            let parts: Vec<String> = d
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            parts.join("/") + "\n"
        })
        .collect()
}

/// The name for a ROM read from `source`: the ROM's file name (the zip
/// entry's, for a zip) without the extension, else the source's, made safe
/// as a folder name.
fn game_name(rom: &Rom, source: &Path) -> String {
    // "Game.nes" → "Game", ".nes" → "" (not "nes", as file_stem has it).
    let stem = |p: &Path| {
        let n = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        match n.rsplit_once('.') {
            Some((s, _)) => s.to_string(),
            None => n,
        }
    };
    let mut name = safe_name(&stem(Path::new(&rom.name)));
    if name.is_empty() {
        name = safe_name(&stem(source));
    }
    if name.is_empty() {
        name = "game".into();
    }
    name
}

/// `s` with path separators, `:` and control characters replaced, runs of
/// spaces collapsed, and no leading dots or surrounding spaces; at most 120
/// characters.
fn safe_name(s: &str) -> String {
    let mapped: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let collapsed = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_start_matches('.').trim();
    trimmed
        .chars()
        .take(120)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Lowercase letters and digits only, for forgiving name matching
/// ("megaman zero" finds "Mega Man Zero (USA, Europe)").
fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// CRC32 of a ROM (as `game.toml` and snapshots record it).
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(data);
    c.sum()
}

/// "3 min ago", "5 h ago", "2 days ago" for `t`.
pub fn ago(t: SystemTime) -> String {
    let s = SystemTime::now()
        .duration_since(t)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86400 => format!("{} h ago", s / 3600),
        86400..172800 => "yesterday".into(),
        _ => format!("{} days ago", s / 86400),
    }
}

/// "512 B", "8 KiB", "1.5 MiB".
pub fn size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{} KiB", n.div_ceil(1024))
    } else {
        let m = n as f64 / (1024.0 * 1024.0);
        if m.fract() == 0.0 {
            format!("{m:.0} MiB")
        } else {
            format!("{m:.1} MiB")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("emuneko-lib-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn rom(console: Console, name: &str, data: &[u8]) -> Rom {
        Rom {
            console,
            file: None,
            name: name.into(),
            data: data.to_vec(),
        }
    }

    #[test]
    fn snapshots_are_listed_newest_first_and_found_by_time() {
        let d = tmpdir("snapshots");
        let lib = Library::at(d.join("roms"));
        let g = lib
            .import(
                &rom(Console::Gba, "Game.gba", b"gba rom"),
                &d.join("Game.gba"),
            )
            .unwrap()
            .game;
        assert_eq!(g.snapshots().unwrap(), vec![]);
        assert!(g.find_snapshot("latest").is_err());
        let dir = g.snapshot_dir();
        fs::create_dir_all(&dir).unwrap();
        let at = |s: &str| s.parse::<jiff::Timestamp>().unwrap();
        let mut made = Vec::new();
        for t in [
            "2026-11-07T15:04:05Z",
            "2026-11-07T15:04:05Z",
            "2026-11-06T09:00:00Z",
            "2026-11-07T15:04:05Z",
        ] {
            let p = new_snapshot_path(&dir, at(t), false);
            fs::write(&p, b"x").unwrap();
            made.push(p.file_stem().unwrap().to_string_lossy().into_owned());
        }
        assert_eq!(
            made,
            [
                "2026-11-07T15-04-05Z",
                "2026-11-07T15-04-05Z-2",
                "2026-11-06T09-00-00Z",
                "2026-11-07T15-04-05Z-3"
            ]
        );
        // Not snapshots: ignored.
        fs::write(dir.join("notes.txt"), b"x").unwrap();
        fs::write(dir.join("x.ens.tmp"), b"x").unwrap();
        // Ten in a second sort by number, not text.
        for _ in 4..=10 {
            fs::write(
                new_snapshot_path(&dir, at("2026-11-07T15:04:05Z"), false),
                b"x",
            )
            .unwrap();
        }
        let stamps: Vec<String> = g
            .snapshots()
            .unwrap()
            .into_iter()
            .map(|s| s.stamp)
            .collect();
        assert_eq!(stamps.len(), 11);
        assert_eq!(stamps[0], "2026-11-07T15-04-05Z-10");
        assert_eq!(stamps[8], "2026-11-07T15-04-05Z-2");
        assert_eq!(stamps[9], "2026-11-07T15-04-05Z");
        assert_eq!(stamps[10], "2026-11-06T09-00-00Z");
        let find = |w: &str| g.find_snapshot(w).map(|s| s.stamp);
        assert_eq!(find("latest").unwrap(), "2026-11-07T15-04-05Z-10");
        assert_eq!(find("2026-11-06").unwrap(), "2026-11-06T09-00-00Z");
        assert_eq!(
            find("2026-11-07T15:04:05Z").unwrap(),
            "2026-11-07T15-04-05Z"
        );
        assert_eq!(
            find("2026-11-07T15-04-05Z-3.ens").unwrap(),
            "2026-11-07T15-04-05Z-3"
        );
        let many = find("2026-11-07").unwrap_err().to_string();
        assert!(many.contains("several"), "{many}");
        let none = find("2025").unwrap_err().to_string();
        assert!(none.contains("no snapshot"), "{none}");
        // A snapshots folder doesn't make the game untidy, or another game.
        let again = lib.games().unwrap();
        assert_eq!(again.len(), 1);
        assert!(again[0].plan().is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn snes_games_go_under_snes_as_sfc() {
        let d = tmpdir("snes");
        let lib = Library::at(d.join("roms"));
        // A copier-headered .smc is imported as the bare .sfc image.
        let r = rom(Console::Snes, "Super Game (USA).smc", b"snes rom");
        let g = lib
            .import(&r, &d.join("Super Game (USA).smc"))
            .unwrap()
            .game;
        assert_eq!(g.rom, d.join("roms/snes/Super Game (USA)/rom.sfc"));
        assert_eq!(g.save(), g.dir.join("save.sav"));
        // A folder added by hand, with an .smc in it, is found too.
        let hand = d.join("roms/snes/Other");
        fs::create_dir_all(&hand).unwrap();
        fs::write(hand.join("whatever.smc"), b"x").unwrap();
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 2, "{games:?}");
        assert!(games.iter().all(|g| g.console == Console::Snes));
    }

    #[test]
    fn import_makes_a_folder_per_game() {
        let d = tmpdir("import");
        let lib = Library::at(d.join("roms"));
        assert_eq!(lib.games().unwrap(), vec![], "no library yet: no games");
        let src = d.join("Mega Man Zero (USA, Europe).zip");
        let r = rom(Console::Gba, "Mega Man Zero (USA, Europe).gba", b"gba rom");
        let i = lib.import(&r, &src).unwrap();
        assert!(i.added);
        let g = &i.game;
        assert_eq!(g.name, "Mega Man Zero (USA, Europe)");
        assert_eq!(g.dir, d.join("roms/gba/Mega Man Zero (USA, Europe)"));
        assert_eq!(fs::read(&g.rom).unwrap(), b"gba rom");
        assert_eq!(g.rom, g.dir.join("rom.gba"));
        assert_eq!(g.save(), g.dir.join("save.sav"));
        let meta = fs::read_to_string(g.dir.join(META)).unwrap();
        assert!(meta.starts_with("crc32 = "), "{meta}");
        assert!(!meta.contains("name") && !meta.contains("rom ="), "{meta}");
        assert!(!g.save().exists());
        assert_eq!(lib.games().unwrap(), vec![g.clone()]);
    }

    #[test]
    fn the_same_rom_is_imported_once() {
        let d = tmpdir("dedup");
        let lib = Library::at(d.join("roms"));
        let r = rom(Console::Nes, "Zelda.nes", b"nes rom");
        let first = lib.import(&r, &d.join("a/Zelda.nes")).unwrap().game;
        let again = lib.import(&r, &d.join("b/Other Name.nes")).unwrap();
        assert!(!again.added);
        assert_eq!(again.game, first);
        assert_eq!(lib.games().unwrap().len(), 1);
    }

    #[test]
    fn a_different_rom_with_the_same_name_gets_a_suffix() {
        let d = tmpdir("clash");
        let lib = Library::at(d.join("roms"));
        lib.import(&rom(Console::Nes, "Game.nes", b"one"), &d.join("Game.nes"))
            .unwrap();
        let two = lib
            .import(
                &rom(Console::Nes, "Game.nes", b"two"),
                &d.join("x/Game.nes"),
            )
            .unwrap()
            .game;
        assert_eq!(two.name, "Game (2)");
        assert_eq!(two.rom, d.join("roms/nes/Game (2)/rom.nes"));
    }

    #[test]
    fn an_explicit_name_wins_but_never_clashes() {
        let d = tmpdir("named");
        let lib = Library::at(d.join("roms"));
        let r = rom(Console::Nes, "smb3.nes", b"smb3");
        let g = lib
            .import_as(&r, &d.join("smb3.nes"), Some("Super Mario Bros. 3"))
            .unwrap()
            .game;
        assert_eq!(g.name, "Super Mario Bros. 3");
        assert_eq!(g.rom, d.join("roms/nes/Super Mario Bros. 3/rom.nes"));
        assert_eq!(lib.lookup("mario 3", None).unwrap(), g);
        // Already there: keeps its name.
        let again = lib.import_as(&r, &d.join("x.nes"), Some("Other")).unwrap();
        assert!(!again.added);
        assert_eq!(again.game.name, "Super Mario Bros. 3");
        let err = lib
            .import_as(
                &rom(Console::Nes, "b.nes", b"other"),
                &d.join("b.nes"),
                Some("Super Mario Bros. 3"),
            )
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("already named"), "{err}");
        let err = lib
            .import_as(
                &rom(Console::Nes, "b.nes", b"other"),
                &d.join("b.nes"),
                Some(" .. "),
            )
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("can't be a game name"), "{err}");
    }

    #[test]
    fn an_old_save_next_to_the_source_is_copied() {
        let d = tmpdir("save");
        let lib = Library::at(d.join("roms"));
        fs::write(d.join("Game.sav"), b"progress").unwrap();
        let i = lib
            .import(&rom(Console::Gba, "Game.gba", b"rom"), &d.join("Game.zip"))
            .unwrap();
        assert_eq!(i.copied_save, Some(d.join("Game.sav")));
        assert_eq!(fs::read(i.game.save()).unwrap(), b"progress");
        assert!(d.join("Game.sav").exists(), "the original is left alone");
    }

    #[test]
    fn only_the_newest_auto_snapshots_are_kept() {
        let d = tmpdir("auto");
        let at = |t: &str| t.parse::<jiff::Timestamp>().unwrap();
        let manual = new_snapshot_path(&d, at("2026-11-22T01:00:00Z"), false);
        fs::write(&manual, b"x").unwrap();
        for t in ["03:00", "03:10", "03:20", "03:30"] {
            let p = new_snapshot_path(&d, at(&format!("2026-11-22T{t}:00Z")), true);
            fs::write(p, b"x").unwrap();
        }
        prune_auto_snapshots(&d, 2).unwrap();
        let left: Vec<String> = snapshots_in(&d)
            .unwrap()
            .into_iter()
            .map(|s| s.stamp)
            .collect();
        assert_eq!(
            left,
            [
                "2026-11-22T03-30-00Z-auto",
                "2026-11-22T03-20-00Z-auto",
                "2026-11-22T01-00-00Z"
            ]
        );
        let _ = fs::remove_dir_all(&d);
    }

    /// Every file under `dir` and its contents, to check nothing changed.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    todo.push(p);
                } else {
                    out.push((p.clone(), fs::read(&p).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn folders_added_by_hand_are_found() {
        let d = tmpdir("byhand");
        let lib = Library::at(d.join("roms"));
        let dir = d.join("roms/nes/Kirby");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("kirby (usa).nes"), b"kirby").unwrap();
        fs::write(dir.join("kirby (usa).sav"), b"progress").unwrap();
        fs::create_dir_all(d.join("roms/nes/empty")).unwrap();
        let before = snapshot(&d);
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].name, "Kirby");
        // Found where it is, with its save.
        assert_eq!(games[0].rom, dir.join("kirby (usa).nes"));
        assert_eq!(fs::read(games[0].save()).unwrap(), b"progress");
        assert!(!games[0].plan().is_empty());
        let found = lib
            .find_rom(&rom(Console::Nes, "k.nes", b"kirby"))
            .unwrap()
            .unwrap();
        assert_eq!(found.name, "Kirby");
        assert!(
            lib.find_rom(&rom(Console::Nes, "k.nes", b"other"))
                .unwrap()
                .is_none()
        );
        lib.lookup("kirby", None).unwrap();
        assert_eq!(snapshot(&d), before, "reading the library changes nothing");
    }

    #[test]
    fn tidy_moves_old_folders_to_the_fixed_names() {
        let d = tmpdir("tidy");
        let lib = Library::at(d.join("roms"));
        // As `load` used to leave it, but with the folder renamed since.
        let dir = d.join("roms/gba/Legend of Zelda - The Minish Cap");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("minish_cap.gba"), b"rom").unwrap();
        fs::write(dir.join("minish_cap.sav"), b"save").unwrap();
        fs::write(dir.join("other.gba"), b"not this one").unwrap();
        let old_meta = "name = \"Legend of Zelda - The Minish Cap\"\nrom = \"minish_cap.gba\"\n\
                        crc32 = \"abcebbb1\"\nsize = 3\nsource = \"/x/Minish Cap.zip\"\n";
        fs::write(dir.join(META), old_meta).unwrap();
        // An existing save.sav is never overwritten.
        let dir2 = d.join("roms/nes/Both");
        fs::create_dir_all(&dir2).unwrap();
        fs::write(dir2.join("Both.nes"), b"r").unwrap();
        fs::write(dir2.join("Both.sav"), b"old").unwrap();
        fs::write(dir2.join(SAVE), b"new").unwrap();
        assert_eq!(
            fs::read(lib.lookup("both", None).unwrap().save()).unwrap(),
            b"new"
        );

        // A dry run says what it would do, and does nothing.
        let before = snapshot(&d);
        let planned = lib.tidy(true).unwrap();
        assert_eq!(planned.len(), 2);
        assert_eq!(
            planned[0].plan().renames,
            vec![
                (dir.join("minish_cap.gba"), dir.join("rom.gba")),
                (dir.join("minish_cap.sav"), dir.join(SAVE)),
            ]
        );
        assert!(planned[0].plan().meta);
        assert_eq!(snapshot(&d), before);

        assert_eq!(lib.tidy(false).unwrap(), planned);
        let g = lib.lookup("minish", None).unwrap();
        assert_eq!(g.name, "Legend of Zelda - The Minish Cap");
        assert_eq!(g.rom, dir.join("rom.gba"));
        assert_eq!(fs::read(&g.rom).unwrap(), b"rom");
        assert_eq!(fs::read(g.save()).unwrap(), b"save");
        assert!(g.plan().is_empty());
        assert!(dir.join("other.gba").exists(), "other files are left alone");
        assert_eq!(
            fs::read_to_string(dir.join(META)).unwrap(),
            "crc32 = \"abcebbb1\"\nsize = 3\nsource = \"/x/Minish Cap.zip\"\n"
        );
        assert_eq!(g.id, Some((0xabcebbb1, 3)));
        let g2 = lib.lookup("both", None).unwrap();
        assert_eq!(g2.rom, dir2.join("rom.nes"));
        assert_eq!(fs::read(g2.save()).unwrap(), b"new");
        assert_eq!(fs::read(dir2.join("Both.sav")).unwrap(), b"old");
        // Done once: tidying again does nothing.
        assert!(lib.tidy(false).unwrap().is_empty());
    }

    #[test]
    fn lookup_is_forgiving_but_not_ambiguous() {
        let d = tmpdir("lookup");
        let lib = Library::at(d.join("roms"));
        let err = lib.lookup("x", None).unwrap_err().to_string();
        assert!(err.contains("no games yet"), "{err}");
        for (c, n, data) in [
            (Console::Gba, "Mega Man Zero (USA, Europe)", b"1"),
            (Console::Gba, "Mega Man Zero 2 (USA)", b"2"),
            (Console::Nes, "Mega Man 2 (USA)", b"3"),
            (Console::Nes, "Tetris", b"4"),
            (Console::Gba, "Tetris", b"5"),
        ] {
            let file = format!("{n}.{}", c.extension());
            lib.import(&rom(c, &file, data), &d.join(&file)).unwrap();
        }
        let name = |q: &str, c| lib.lookup(q, c).map(|g| g.name);
        assert_eq!(name("megaman 2", None).unwrap(), "Mega Man 2 (USA)");
        assert_eq!(name("zero 2", None).unwrap(), "Mega Man Zero 2 (USA)");
        assert!(
            name("mega 2", None)
                .unwrap_err()
                .to_string()
                .contains("several")
        );
        assert!(
            name("2 usa", None)
                .unwrap_err()
                .to_string()
                .contains("several")
        );
        assert_eq!(name("usa 2 zero", None).unwrap(), "Mega Man Zero 2 (USA)");
        assert_eq!(
            name("mega man zero (usa, europe)", None).unwrap(),
            "Mega Man Zero (USA, Europe)"
        );
        let err = name("zero", None).unwrap_err().to_string();
        assert!(err.contains("several") && err.contains("Zero 2"), "{err}");
        assert!(!err.contains("--console"), "{err}");
        let err = name("tetris", None).unwrap_err().to_string();
        assert!(err.contains("--console"), "{err}");
        let tetris = lib.lookup("tetris", Some(Console::Gba)).unwrap();
        assert_eq!(
            (tetris.console, tetris.name.as_str()),
            (Console::Gba, "Tetris")
        );
        assert!(
            name("zelda", None)
                .unwrap_err()
                .to_string()
                .contains("no game")
        );
    }

    #[test]
    fn names_are_safe_folder_names() {
        assert_eq!(
            safe_name("Mega Man Zero (USA, Europe)"),
            "Mega Man Zero (USA, Europe)"
        );
        assert_eq!(safe_name("a/b:c\\d"), "a-b-c-d");
        assert_eq!(safe_name("..hidden  name\t"), "hidden name");
        assert_eq!(safe_name(&"x".repeat(300)).len(), 120);
        let r = rom(Console::Nes, ".nes", b"");
        assert_eq!(game_name(&r, Path::new("/d/My Game.zip")), "My Game");
        assert_eq!(game_name(&r, Path::new("/")), "game");
    }

    #[test]
    fn sizes_and_ages_read_well() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(8192), "8 KiB");
        assert_eq!(size(8 << 20), "8 MiB");
        assert_eq!(size(3 << 19), "1.5 MiB");
        assert_eq!(ago(SystemTime::now()), "just now");
        let h = SystemTime::now() - std::time::Duration::from_secs(3 * 3600 + 5);
        assert_eq!(ago(h), "3 h ago");
    }

    /// A fake disc: a `.cue` naming `<stem>.bin`, with `fill` as its bytes.
    fn fake_disc(dir: &Path, stem: &str, fill: u8) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(format!("{stem}.bin")), vec![fill; 40_000]).unwrap();
        let cue = dir.join(format!("{stem}.cue"));
        fs::write(
            &cue,
            format!("FILE \"{stem}.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n"),
        )
        .unwrap();
        cue
    }

    #[test]
    fn disc_games_import_with_every_disc_and_a_playlist() {
        let d = tmpdir("discs");
        let lib = Library::at(d.join("roms"));
        let src = d.join("src");
        let discs = [
            fake_disc(&src, "FF7 (Disc 1)", 1),
            fake_disc(&src, "FF7 (Disc 2)", 2),
        ];
        let jobs = emuneko_core::disc::group(&discs).unwrap();
        assert_eq!(jobs.len(), 1);
        let i = lib
            .import_discs(&jobs[0].files, None, &jobs[0].name)
            .unwrap();
        assert!(i.added);
        assert_eq!(i.game.name, "FF7");
        assert_eq!(i.game.console, Console::Ps1);
        let m3u = fs::read_to_string(&i.game.rom).unwrap();
        assert_eq!(m3u, "FF7 (Disc 1).cue\nFF7 (Disc 2).cue\n");
        assert!(i.game.dir.join("FF7 (Disc 2).bin").is_file());
        assert!(i.game.dir.join(META).is_file());
        // Found again by what's in it, under other names, or as a playlist.
        let again = fake_disc(&d.join("elsewhere"), "FF7 (Disc 1)", 1);
        let again2 = fake_disc(&d.join("elsewhere"), "FF7 (Disc 2)", 2);
        let j = lib
            .import_discs(&[again, again2], Some("other"), "x")
            .unwrap();
        assert!(!j.added);
        assert_eq!(j.game.name, "FF7");
        // Different contents are a different game, named by --name.
        let other = fake_disc(&d.join("o"), "Other", 9);
        let k = lib
            .import_discs(&[other], Some("My Game"), "Other")
            .unwrap();
        assert!(k.added && k.game.name == "My Game");
        assert_eq!(lib.games().unwrap().len(), 2);
        assert_eq!(lib.lookup("ff7", None).unwrap().rom, i.game.rom);
    }

    #[test]
    fn a_missing_track_adds_nothing() {
        let d = tmpdir("discs-missing");
        let lib = Library::at(d.join("roms"));
        let cue = fake_disc(&d.join("src"), "Game", 3);
        fs::remove_file(d.join("src/Game.bin")).unwrap();
        let e = lib.import_discs(&[cue], None, "Game").unwrap_err();
        assert!(format!("{e:#}").contains("Game.bin"), "{e:#}");
        assert!(lib.games().unwrap().is_empty());
        assert!(!d.join("roms/ps1/Game").exists());
    }

    #[test]
    fn a_playlist_brings_its_discs() {
        let d = tmpdir("discs-m3u");
        let lib = Library::at(d.join("roms"));
        let src = d.join("src");
        fake_disc(&src, "A", 1);
        fake_disc(&src, "B", 2);
        fs::write(src.join("Game.m3u"), "A.cue\n# comment\n\nB.cue\n").unwrap();
        let i = lib
            .import_discs(&[src.join("Game.m3u")], None, "Game")
            .unwrap();
        assert_eq!(fs::read_to_string(&i.game.rom).unwrap(), "A.cue\nB.cue\n");
        assert!(i.game.dir.join("B.bin").is_file());
    }

    #[test]
    fn two_files_with_one_name_are_refused() {
        let d = tmpdir("discs-clash");
        let lib = Library::at(d.join("roms"));
        let a = fake_disc(&d.join("one"), "Game", 1);
        let b = fake_disc(&d.join("two"), "Game", 2);
        let e = lib.import_discs(&[a, b], None, "Game").unwrap_err();
        assert!(format!("{e:#}").contains("rename one"), "{e:#}");
    }

    #[test]
    fn hand_made_disc_folders_are_read_only_until_tidy() {
        let d = tmpdir("discs-hand");
        let lib = Library::at(d.join("roms"));
        let one = d.join("roms/ps1/Solo");
        let cue = fake_disc(&one, "Solo", 1);
        let two = d.join("roms/ps1/Pair");
        fake_disc(&two, "Pair (Disc 2)", 2);
        fake_disc(&two, "Pair (Disc 1)", 1);
        fs::create_dir_all(d.join("roms/ps1/bios")).unwrap();
        fs::write(d.join("roms/ps1/bios/scph1001.bin"), b"x").unwrap();
        let before = fs::read_dir(&two).unwrap().count();
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 2, "bios isn't a game");
        assert_eq!(fs::read_dir(&two).unwrap().count(), before);
        let solo = games.iter().find(|g| g.name == "Solo").unwrap();
        assert_eq!(solo.rom, cue);
        assert!(!solo.plan().is_empty());
        let pair = games.iter().find(|g| g.name == "Pair").unwrap();
        assert_eq!(pair.rom, two.join("rom.m3u"));
        assert!(!pair.rom.exists());
        assert_eq!(lib.tidy(true).unwrap().len(), 2);
        assert!(!two.join("rom.m3u").exists());
        lib.tidy(false).unwrap();
        assert_eq!(
            fs::read_to_string(two.join("rom.m3u")).unwrap(),
            "Pair (Disc 1).cue\nPair (Disc 2).cue\n"
        );
        assert_eq!(
            fs::read_to_string(one.join("rom.m3u")).unwrap(),
            "Solo.cue\n"
        );
        assert!(lib.games().unwrap().iter().all(|g| g.plan().is_empty()));
    }

    fn fake_bios(version: &str) -> Vec<u8> {
        let mut d = vec![0u8; bios::SIZE];
        d[0x108..0x108 + 32].copy_from_slice(b"Sony Computer Entertainment Inc.");
        let s = format!("System ROM Version {version}");
        d[0x7ff32..0x7ff32 + s.len()].copy_from_slice(s.as_bytes());
        d
    }

    #[test]
    fn a_bios_is_kept_by_what_it_is_once() {
        let d = tmpdir("bios");
        let lib = Library::at(d.join("roms"));
        let f = d.join("whatever.bin");
        fs::write(&f, fake_bios("3.0 11/18/96 A")).unwrap();
        let i = lib.install_bios(&f).unwrap();
        assert!(i.added);
        assert_eq!(i.path, lib.bios_dir().join("psx-v3.0-na-19961118.bin"));
        // Again, or under another name: nothing new.
        let g = d.join("other name.bin");
        fs::copy(&f, &g).unwrap();
        assert!(!lib.install_bios(&g).unwrap().added);
        // The same version with other bytes never replaces it.
        let mut changed = fake_bios("3.0 11/18/96 A");
        changed[5] = 1;
        fs::write(&g, changed).unwrap();
        let e = lib.install_bios(&g).unwrap_err();
        assert!(format!("{e:#}").contains("not overwriting"), "{e:#}");
        assert_eq!(lib.installed_bios().unwrap().len(), 1);
        // Not a BIOS: refused with the reason.
        fs::write(&g, b"nope").unwrap();
        assert!(lib.install_bios(&g).is_err());
        // The folder isn't a game, and nothing may be named like it.
        assert!(lib.games().unwrap().is_empty());
        let cue = fake_disc(&d.join("src"), "Disc", 1);
        let e = lib.import_discs(&[cue], Some("BIOS"), "x").unwrap_err();
        assert!(format!("{e:#}").contains("BIOS is kept"), "{e:#}");
    }

    #[test]
    fn oddly_named_bios_files_are_found_by_content() {
        let d = tmpdir("bios-found");
        let lib = Library::at(d.join("roms"));
        fs::create_dir_all(lib.bios_dir()).unwrap();
        fs::write(
            lib.bios_dir().join("ps-22a.bin"),
            fake_bios("2.2 12/04/95 A"),
        )
        .unwrap();
        fs::write(lib.bios_dir().join("notes.txt"), "hi").unwrap();
        fs::write(lib.bios_dir().join("big.bin"), vec![0u8; 1 << 20]).unwrap();
        let found = lib.installed_bios().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].bios.version, "2.2");
    }
}
