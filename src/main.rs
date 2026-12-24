mod audio;
mod cli;
mod config;
mod cores;
mod graphics;
mod input;
mod launcher;
mod library;
mod named;
mod sync;
mod term;

#[cfg(not(any(
    feature = "nes",
    feature = "gba",
    feature = "snes",
    feature = "ps1",
    feature = "nds"
)))]
compile_error!("emuneko needs at least one console: enable `nes`, `gba`, `snes`, `ps1` and/or `nds`");

use emuneko_core::cores::ps1::bios as ps1_bios;
use emuneko_core::cores::{self as core_api, Core, Frame, Pointer, VideoSpec};
use emuneko_core::{rom, saves};

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use clap::{CommandFactory, Parser};

use crate::audio::{Audio, Pacer, Resampler, WavDump};
use crate::graphics::kitty::{GfxQuery, KittyGfx, Transmit};
use crate::graphics::{HalfBlock, Renderer, RendererMode, Stats, TransmitMode, Viewport};
use crate::input::keys::{Edge, KeyboardProtocol, MouseEvent, MouseKind, TermEvent};
use crate::input::{Command, InputState};
use emuneko_core::pad::{PadButton, PadState};

/// How long a status-line notice (a snapshot taken, say) stays up.
const NOTICE_FOR: Duration = Duration::from_secs(3);
/// Frames emulated per paced frame while the fast-forward key is held.
const FAST_FORWARD: u32 = 4;

/// Sample rate for `--dump-wav`.
const DUMP_RATE: u32 = 48_000;

#[derive(Parser, Debug)]
#[command(
    version,
    about = "emuneko: NES, Game Boy Advance and SNES emulator for the terminal (half-block or kitty graphics, with audio)",
    after_help = "`emuneko` on its own opens the launcher: the library's games by console, \
                  and their snapshots, to pick with the arrow keys (or j/k) and Enter.\n\n\
                  `emuneko ROM` plays a file detached: nothing is added to the library and \
                  no save is read or written (unless --save is given). `emuneko load ROM` adds \
                  it to ~/.emuneko/roms, then `emuneko play NAME` plays it with its save.\n\n\
                  Run `emuneko config guide` for every config setting. To run a ROM file \
                  literally named like a subcommand (`config`, `load`, `play`, `list`, `ls`, `sync`), \
                  use `emuneko ./NAME`.",
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Sub>,

    /// Path to a ROM to play detached: iNES (.nes), Game Boy Advance (.gba),
    /// Super Nintendo (.sfc/.smc), or a .zip containing one (the first such
    /// entry is used). Without one (or a subcommand), the launcher opens.
    rom: Option<PathBuf>,

    #[command(flatten)]
    args: Args,
}

#[derive(clap::Subcommand, Debug)]
enum Sub {
    /// Add ROMs (or zips) to the library, ~/.emuneko/roms/<console>/<game>/,
    /// without playing them. A .sav next to a ROM is copied along.
    /// PlayStation discs (.cue with its .bin tracks, .chd, .pbp, or an .m3u
    /// listing them) given together are grouped by their `(Disc N)` tags
    /// into one game each; discs without tags are one game together.
    Load {
        /// ROM files or zips, or PlayStation disc files.
        #[arg(required = true, value_name = "ROM")]
        roms: Vec<PathBuf>,
        /// Which console the ROMs are for, instead of guessing from the
        /// extension.
        #[arg(long, value_name = "CONSOLE", value_parser = named::value_parser::<rom::Console>())]
        console: Option<rom::Console>,
        /// The game's name (its folder and files, and what `play` matches),
        /// instead of the ROM's file name. Only with a single game.
        #[arg(short, long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Play a game from the library, with its save. NAME can be part of the
    /// name: every word must appear in it, ignoring case and punctuation.
    Play {
        #[arg(value_name = "NAME")]
        name: Option<String>,
        /// Start from a snapshot instead of booting: `latest` (the default
        /// with a bare -s) or its time as `emuneko list NAME` shows it, or
        /// enough of the start of that time to pick one. Snapshots are taken
        /// while playing with the `snapshot` key (t by default).
        #[arg(short, long, value_name = "TIME", num_args = 0..=1,
              default_missing_value = "latest")]
        snapshot: Option<String>,
        #[command(flatten)]
        args: Args,
    },
    /// List the games in the library and their saves: all of them, one
    /// console's (`emuneko list gba`), or the games matching a name, with
    /// their snapshots (`emuneko list "mario world"`).
    #[command(visible_alias = "ls")]
    List {
        /// A console (nes, gba, snes), or (part of) a game's name.
        #[arg(value_name = "CONSOLE|NAME")]
        query: Option<String>,
        /// Only look among this console's games.
        #[arg(long, value_name = "CONSOLE", value_parser = named::value_parser::<rom::Console>())]
        console: Option<rom::Console>,
    },
    /// Rename the files in game folders added by hand, or from older
    /// versions, to the fixed names: the ROM to rom.<ext>, its .sav to
    /// save.sav. Never overwrites anything.
    Tidy {
        /// Only show what would change.
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Sync the library (~/.emuneko/roms: ROMs, saves, game.toml) with the
    /// bucket in the config's [sync] section (Cloudflare R2 or any
    /// S3-compatible store).
    #[command(after_help = sync::HELP)]
    Sync(sync::SyncCmd),
    /// Validate, show, explain, create or edit the config file
    /// (~/.emuneko/config.toml).
    Config(cli::ConfigCmd),
}

#[derive(clap::Args, Debug)]
struct Args {
    /// Which console the ROM is for, instead of guessing from the extension
    /// (with `play`: only look among that console's games).
    #[arg(long, value_name = "CONSOLE", value_parser = named::value_parser::<rom::Console>())]
    console: Option<rom::Console>,

    /// Battery save file to use. Default: none when playing a ROM file
    /// (detached), the game's own .sav with `play`. Only written if the
    /// game saves.
    #[arg(long, value_name = "PATH")]
    save: Option<PathBuf>,

    /// GBA: boot with this BIOS image instead of mGBA's built-in HLE BIOS.
    #[arg(long, value_name = "PATH")]
    bios: Option<PathBuf>,

    /// Start a multi-disc game on this disc (from 1); `f6` swaps to the next
    /// one while playing.
    #[arg(long, value_name = "N")]
    disc: Option<usize>,

    /// NES: show the full 240 scanlines instead of cropping 8 lines of
    /// overscan from the top and bottom (most TVs hid them).
    #[arg(long)]
    no_crop: bool,

    /// Only scale by whole-number factors when upscaling.
    #[arg(long)]
    integer_scale: bool,

    /// NES: use tetanes' NTSC composite filter instead of raw palette colors.
    /// Looks more like a CRT but changes pixels every frame, which defeats diffing.
    #[arg(long)]
    ntsc: bool,

    /// Redraw every cell every frame instead of diffing (for comparison).
    #[arg(long)]
    no_diff: bool,

    /// Video backend. Overrides `[graphics] renderer` in the config, whose
    /// default is `auto`. With --dump, `kitty` also reports what kitty
    /// graphics would send (the config isn't read in --dump mode).
    #[arg(long, value_name = "MODE", value_parser = named::value_parser::<RendererMode>())]
    renderer: Option<RendererMode>,

    /// Kitty graphics: how pixels reach the terminal. Overrides
    /// `[graphics] kitty_transmit` in the config, whose default is `auto`.
    #[arg(long, value_name = "MODE", value_parser = named::value_parser::<TransmitMode>())]
    kitty_transmit: Option<TransmitMode>,

    /// Kitty graphics: pre-upscale frames by this integer factor before
    /// sending (kitty scales with linear filtering, so this keeps pixels
    /// sharp). Default: auto (up to 4x with shm, 1x with direct).
    #[arg(long, value_name = "N")]
    kitty_upscale: Option<u32>,

    /// Headless: run N frames, print the final frame as ANSI to stdout, print
    /// bandwidth stats to stderr, and exit. Useful for screenshots/benchmarks.
    #[arg(long, value_name = "N")]
    dump: Option<u32>,

    /// Terminal size to assume in --dump mode, as COLSxROWS.
    #[arg(long, default_value = "128x60", value_name = "COLSxROWS")]
    dump_size: String,

    /// Scripted input for --dump mode: BUTTON:FROM-TO (frame numbers),
    /// e.g. `start:90-95`. Can be repeated.
    #[arg(long = "hold", value_name = "BUTTON:FROM-TO")]
    holds: Vec<String>,

    /// Disable audio (and audio-driven pacing; frames are paced by a timer).
    #[arg(long)]
    mute: bool,

    /// Output volume, 0.0-1.0. 0 keeps audio-driven pacing but plays silence.
    #[arg(long, default_value_t = 1.0, value_name = "V")]
    volume: f32,

    /// Audio pacing target: emulate a frame whenever less than this much audio is queued.
    #[arg(long, default_value_t = audio::DEFAULT_TARGET_MS, value_name = "MS",
          value_parser = clap::value_parser!(u32).range(20..=250))]
    audio_buffer_ms: u32,

    /// Headless: also write the --dump run's audio to a 16-bit WAV at 48 kHz.
    #[arg(long, value_name = "PATH", requires = "dump")]
    dump_wav: Option<PathBuf>,
    /// With --dump: also write the final frame (cropped, 1:1) as a PNG.
    #[arg(long, value_name = "PATH")]
    dump_png: Option<PathBuf>,

    /// Config file (TOML; see `emuneko config guide`). Default:
    /// ~/.emuneko/config.toml if it exists, else the built-in defaults.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command {
        None => match cli.rom.as_deref() {
            Some(rom) => {
                play(rom, cli.args.save.clone(), &cli.args, None).map(|()| ExitCode::SUCCESS)
            }
            None => launch(&cli.args),
        },
        Some(Sub::Play {
            name,
            snapshot,
            args,
        }) => {
            let (name, snapshot) = play_target(name, snapshot)?;
            let game = library::Library::open()?.lookup(&name, args.console)?;
            let restore = snapshot.map(|w| game.find_snapshot(&w)).transpose()?;
            let save = args.save.clone().unwrap_or_else(|| game.save());
            let lib = InLibrary {
                snapshots: game.snapshot_dir(),
                restore,
            };
            play(&game.rom, Some(save), &args, Some(lib)).map(|()| ExitCode::SUCCESS)
        }
        Some(Sub::Load {
            roms,
            console,
            name,
        }) => load(&roms, console, name.as_deref()),
        Some(Sub::List { query, console }) => list(query.as_deref(), console),
        Some(Sub::Tidy { dry_run }) => tidy(dry_run),
        Some(Sub::Sync(cmd)) => sync::run(cmd),
        Some(Sub::Config(mut cmd)) => match cmd.action.take() {
            Some(action) => cli::run(cmd, action),
            None => {
                // `emuneko config` alone: help, plus the way to run a ROM
                // that's really called `config`.
                let mut c = Cli::command();
                c.find_subcommand_mut("config")
                    .expect("config subcommand")
                    .print_help()?;
                if Path::new("config").is_file() {
                    eprintln!(
                        "\nnote: `config` is a subcommand. To run the ROM file named `config`, \
                         use `emuneko ./config`."
                    );
                }
                Ok(ExitCode::from(2))
            }
        },
    }
}

/// Plain `emuneko`: the launcher, then the game picked in it, then back
/// to the launcher (on the game it left), until the user quits it.
fn launch(args: &Args) -> Result<ExitCode> {
    let lib = library::Library::open()?;
    let mut tree = launcher::Tree::read(&lib, args.console, None)?;
    if tree.is_empty() {
        return list_empty(&lib, args.console);
    }
    let root = lib.root().display().to_string();
    let root = match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && root.starts_with(&h) => format!("~{}", &root[h.len()..]),
        _ => root,
    };
    loop {
        let action = {
            // Its own session (no graphics probe), gone before the game's or sync's.
            let mut session = Session::enter(RendererMode::Halfblock, TransmitMode::Auto)?;
            launcher::pick(&mut session, &mut tree, &root)?
        };
        let pick = match action {
            launcher::Action::Quit => return Ok(ExitCode::SUCCESS),
            launcher::Action::Sync => {
                let (message, status) = match sync::run_summary(args.config.as_deref()) {
                    Ok((code, summary)) if code == ExitCode::SUCCESS => (None, Some(summary)),
                    Ok((_, summary)) => (Some(summary), None),
                    Err(e) => (Some(format!("sync: {e:#}")), None),
                };
                tree = launcher::Tree::read(&lib, args.console, Some(&tree))?;
                tree.message = message;
                tree.status = status;
                continue;
            }
            launcher::Action::Play(pick) => pick,
        };
        let name = pick.game.name.clone();
        let save = args.save.clone().unwrap_or_else(|| pick.game.save());
        let in_lib = InLibrary {
            snapshots: pick.game.snapshot_dir(),
            restore: pick.snapshot,
        };
        let message = play(&pick.game.rom, Some(save), args, Some(in_lib))
            .err()
            .map(|e| format!("{name}: {e:#}"));
        if term::quit_signal() {
            return Ok(ExitCode::SUCCESS);
        }
        tree = launcher::Tree::read(&lib, args.console, Some(&tree))?;
        tree.message = message;
    }
}

/// `emuneko play [NAME] [-s [TIME]]`: the game and the snapshot. A bare
/// `-s` before the name takes the name as its value (`play -s "mario"`),
/// so a value that can't be a time is the name, and the snapshot `latest`.
fn play_target(name: Option<String>, snapshot: Option<String>) -> Result<(String, Option<String>)> {
    match (name, snapshot) {
        (Some(n), s) => Ok((n, s)),
        (None, Some(s)) if s != "latest" && !s.starts_with(|c: char| c.is_ascii_digit()) => {
            Ok((s, Some("latest".into())))
        }
        (None, _) => anyhow::bail!("name the game to play (see `emuneko list`)"),
    }
}

/// A library game being played: where its snapshots go, and the one to
/// start from.
struct InLibrary {
    snapshots: PathBuf,
    restore: Option<library::Snapshot>,
}

/// What taking and restoring snapshots needs to know about the game.
struct SnapshotCtx {
    console: rom::Console,
    rom_crc32: u32,
    rom_size: u64,
    /// `None`: detached, so there's nowhere to keep snapshots.
    lib: Option<InLibrary>,
}

/// Play the ROM at `path`, keeping its battery save in `save` (`None`: in
/// memory only, gone on exit). Same for every core: the core only ever
/// sees the Battery.
fn play(path: &Path, save: Option<PathBuf>, args: &Args, lib: Option<InLibrary>) -> Result<()> {
    let rom = rom::load(path, args.console).map_err(|e| {
        if path.file_name().is_some_and(|n| n == "rom.m3u") && !path.exists() {
            anyhow::anyhow!(
                "{} doesn't exist yet: this game's discs have no playlist; run `emuneko tidy`",
                path.display()
            )
        } else {
            e
        }
    })?;
    let (rom_crc32, rom_size) = if rom.console.is_disc() {
        emuneko_core::disc::fingerprint(path)?
    } else {
        (library::crc32(&rom.data), rom.data.len() as u64)
    };
    let snap = SnapshotCtx {
        console: rom.console,
        rom_crc32,
        rom_size,
        lib,
    };
    let battery = match save {
        Some(p) => saves::Battery::open(saves::FileStore::new(p))?,
        None => saves::Battery::open(saves::Detached)?,
    };
    // Kept until the game has loaded: Beetle reads the BIOS from it then.
    let system = if rom.console.is_disc() {
        Some(ps1_system_dir(args.bios.as_deref())?)
    } else {
        None
    };
    let opts = core_api::Options {
        ntsc: args.ntsc,
        bios: args.bios.clone(),
        system_dir: system.as_ref().map(|s| s.path().to_path_buf()),
    };
    let installed = || {
        library::Library::open()
            .and_then(|l| l.installed_bios())
            .unwrap_or_default()
    };
    core_api::open(rom, battery, &opts, Start(args, snap)).map_err(|e| match e
        .downcast_ref::<ps1_bios::MissingBios>()
    {
        Some(m) => missing_bios(m.0, &installed()),
        None => e,
    })
}

/// The system directory for a PS1 game: the best installed BIOS of each
/// region, with `--bios FILE` in place of its region's.
fn ps1_system_dir(over: Option<&Path>) -> Result<ps1_bios::SystemDir> {
    let installed = library::Library::open()?.installed_bios()?;
    let chosen = over.map(ps1_bios::Installed::read).transpose()?;
    let mut choices: Vec<(ps1_bios::Region, &Path)> = ps1_bios::best_per_region(&installed)
        .into_iter()
        .filter(|(r, _)| chosen.as_ref().is_none_or(|c| c.bios.region != *r))
        .map(|(r, i)| (r, i.path.as_path()))
        .collect();
    if let Some(c) = &chosen {
        choices.push((c.bios.region, c.path.as_path()));
    }
    anyhow::ensure!(
        !choices.is_empty(),
        "PlayStation games need a BIOS, and none is installed: `emuneko load <BIOS file>` \
         adds one (or pass --bios FILE)"
    );
    ps1_bios::SystemDir::create(&choices)
}

/// The error for a disc whose region has no BIOS.
fn missing_bios(region: ps1_bios::Region, installed: &[ps1_bios::Installed]) -> anyhow::Error {
    let have: Vec<String> = ps1_bios::best_per_region(installed)
        .iter()
        .map(|(_, i)| i.bios.describe())
        .collect();
    anyhow::anyhow!(
        "this disc needs a {} PlayStation BIOS (e.g. {}): `emuneko load <BIOS file>`{}",
        region.label(),
        region.models(),
        if have.is_empty() {
            " (none is installed yet)".to_string()
        } else {
            format!(" (installed: {})", have.join(", "))
        }
    )
}

/// [`start`], for whichever core the ROM needs.
struct Start<'a>(&'a Args, SnapshotCtx);

impl core_api::WithCore for Start<'_> {
    type Output = ();
    fn with<C: Core + 'static>(self, mut core: C) -> Result<()> {
        let Start(args, snap) = self;
        let notice = match snap.lib.as_ref().and_then(|l| l.restore.as_ref()) {
            Some(s) => {
                restore_snapshot(&mut core, &snap, s)?;
                Some(format!("restored snapshot {}", s.stamp))
            }
            // A snapshot has its own disc in the drive; `--disc` is for a
            // fresh start.
            None => {
                if let Some(n) = args.disc {
                    let count = core.discs().map_or(1, |d| d.count);
                    ensure!(
                        (1..=count).contains(&n),
                        "--disc {n}: the game has {count} disc{}",
                        if count == 1 { "" } else { "s" }
                    );
                    if count > 1 {
                        core.set_disc(n - 1)?;
                    }
                }
                None
            }
        };
        start(&mut core, args, &snap, notice)
    }
}

/// Swap to the game's next disc, wrapping around; the disc it goes to.
fn next_disc<C: Core>(core: &mut C) -> Result<emuneko_core::cores::Discs> {
    let d = core.discs().context("this game has one disc")?;
    core.set_disc((d.current + 1) % d.count)?;
    core.discs().context("the disc swap didn't take")
}

/// Load snapshot `s` into `core`, after checking it's for this console,
/// game and emulator.
fn restore_snapshot<C: Core>(
    core: &mut C,
    snap: &SnapshotCtx,
    s: &library::Snapshot,
) -> Result<()> {
    let ctx = || format!("can't restore snapshot {}", s.path.display());
    let data = std::fs::read(&s.path).with_context(ctx)?;
    let (header, state) = emuneko_core::snapshot::decode(&data).with_context(ctx)?;
    header
        .check(
            snap.console,
            &core.emulator(),
            snap.rom_crc32,
            snap.rom_size,
        )
        .with_context(ctx)?;
    core.restore(state).with_context(ctx)
}

/// Take a snapshot of `core` into the game's snapshots folder; its stamp.
/// `auto_keep`: an automatic one, keeping only that many of those.
fn take_snapshot<C: Core>(
    core: &mut C,
    snap: &SnapshotCtx,
    auto_keep: Option<usize>,
) -> Result<String> {
    let lib = snap.lib.as_ref().context(
        "snapshots are kept with library games; `emuneko load` this ROM and `emuneko play` it",
    )?;
    let state = core.snapshot()?;
    let now = jiff::Timestamp::now();
    let header = emuneko_core::snapshot::Header {
        console: snap.console,
        emulator: core.emulator(),
        rom_crc32: snap.rom_crc32,
        rom_size: snap.rom_size,
        taken_ms: now.as_millisecond(),
    };
    std::fs::create_dir_all(&lib.snapshots)
        .with_context(|| format!("creating {}", lib.snapshots.display()))?;
    let path = library::new_snapshot_path(&lib.snapshots, now, auto_keep.is_some());
    saves::file::write_atomic(&path, &emuneko_core::snapshot::encode(&header, &state))
        .with_context(|| format!("writing {}", path.display()))?;
    if let Some(keep) = auto_keep {
        library::prune_auto_snapshots(&lib.snapshots, keep)?;
    }
    Ok(path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default())
}

/// One thing `emuneko load` adds: a ROM file, or the files of one disc game.
enum Job {
    /// A PlayStation BIOS image, kept for playing PS1 games.
    Bios(PathBuf),
    Rom(PathBuf),
    Discs(emuneko_core::disc::Group),
}

impl Job {
    fn label(&self) -> String {
        match self {
            Job::Bios(p) | Job::Rom(p) => p.display().to_string(),
            Job::Discs(g) => g.files[0].display().to_string(),
        }
    }
}

/// Sort `roms` into [`Job`]s: disc files of a console (by extension, or
/// `--console`) are grouped into games (see [`emuneko_core::disc::group`]),
/// anything else is a ROM each.
fn jobs(roms: &[PathBuf], console: Option<rom::Console>) -> Result<Vec<Job>> {
    let mut jobs = Vec::new();
    let mut discs = Vec::new();
    let mut files = Vec::new();
    for p in roms {
        // A folder of BIOS images: the ones in it that are.
        if p.is_dir() && console.is_none() {
            let mut inside: Vec<PathBuf> = std::fs::read_dir(p)
                .with_context(|| format!("reading {}", p.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|f| looks_like_bios(f))
                .collect();
            inside.sort();
            anyhow::ensure!(
                !inside.is_empty(),
                "{} is a folder, and holds no PlayStation BIOS images (load ROMs and discs \
                 one by one, or a folder of BIOS images)",
                p.display()
            );
            files.extend(inside);
        } else {
            files.push(p.clone());
        }
    }
    for p in &files {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
        let c = console.or(name.as_deref().and_then(rom::Console::from_file_name));
        if console.is_none()
            && c.is_none()
            && std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == ps1_bios::SIZE as u64)
        {
            // Installing says why a file of this size isn't a BIOS.
            jobs.push(Job::Bios(p.clone()));
        } else if c.is_some_and(rom::Console::is_disc) {
            anyhow::ensure!(
                emuneko_core::disc::is_disc_file(p),
                "{}: not a disc image. Discs load as .cue, .chd, .pbp or .m3u; \
                 an archive (.7z, .zip, .rar) has to be extracted first",
                p.display()
            );
            discs.push(p.clone());
        } else {
            jobs.push(Job::Rom(p.clone()));
        }
    }
    jobs.extend(
        emuneko_core::disc::group(&discs)?
            .into_iter()
            .map(Job::Discs),
    );
    Ok(jobs)
}

/// A file that is exactly a BIOS image's size and reads as one.
fn looks_like_bios(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == ps1_bios::SIZE as u64)
        && std::fs::read(p).is_ok_and(|d| ps1_bios::identify(&d).is_ok())
}

/// `emuneko load`: add each ROM to the library; keeps going past failures.
/// Disc files that belong together (`(Disc 1)`, `(Disc 2)`) are one game.
fn load(roms: &[PathBuf], console: Option<rom::Console>, name: Option<&str>) -> Result<ExitCode> {
    let jobs = jobs(roms, console)?;
    anyhow::ensure!(
        name.is_none() || jobs.len() == 1,
        "--name names one game; load the ROMs one at a time (disc files of one game, like `(Disc 1)` and `(Disc 2)`, count as one) to name each"
    );
    let lib = library::Library::open()?;
    let mut failed = false;
    for job in &jobs {
        if let Job::Bios(path) = job {
            match lib.install_bios(path) {
                Ok(i) if i.added => println!(
                    "added the {} PlayStation BIOS in {}",
                    i.bios.describe(),
                    i.path.display()
                ),
                Ok(i) => println!(
                    "{}: the {} PlayStation BIOS is already in the library ({})",
                    path.display(),
                    i.bios.describe(),
                    i.path.display()
                ),
                Err(e) => {
                    eprintln!("emuneko: {}: {e:#}", path.display());
                    failed = true;
                }
            }
            continue;
        }
        let done = match job {
            Job::Bios(_) => unreachable!("handled above"),
            Job::Rom(path) => rom::load(path, console).and_then(|r| lib.import_as(&r, path, name)),
            Job::Discs(g) => lib.import_discs(&g.files, name, &g.name),
        };
        let path = job.label();
        match done {
            Ok(i) if i.added => {
                println!(
                    "added {} ({}) in {}",
                    i.game.name,
                    i.game.console.dir_name(),
                    i.game.dir.display()
                );
                if let Job::Discs(g) = job
                    && g.files.len() > 1
                {
                    println!("  {} discs, in this order:", g.files.len());
                    for f in &g.files {
                        println!("    {}", f.display());
                    }
                }
                if let Some(s) = i.copied_save {
                    println!("  with its save, copied from {}", s.display());
                }
            }
            Ok(i) => println!(
                "{path}: already in the library as {} ({}){}",
                i.game.name,
                i.game.console.dir_name(),
                if name.is_some_and(|n| n != i.game.name) {
                    "; --name ignored"
                } else {
                    ""
                }
            ),
            Err(e) => {
                eprintln!("emuneko: {path}: {e:#}");
                failed = true;
            }
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// `emuneko list [CONSOLE | NAME]`: one line per game: console, name,
/// save, snapshots. With a name, the games it matches, each with its
/// snapshots.
fn list(query: Option<&str>, console: Option<rom::Console>) -> Result<ExitCode> {
    let lib = library::Library::open()?;
    let as_console = query.and_then(|q| {
        <rom::Console as emuneko_core::named::Named>::ALL
            .iter()
            .copied()
            .find(|c| q.eq_ignore_ascii_case(c.dir_name()) || q.eq_ignore_ascii_case(c.label()))
    });
    let (games, detail) = match (query, as_console) {
        (Some(_), Some(c)) if console.is_none_or(|w| w == c) => (games_of(&lib, Some(c))?, false),
        (Some(q), _) => {
            let (searched, hits) = lib.matching(q, console)?;
            if hits.is_empty() {
                if searched == 0 {
                    return list_empty(&lib, console);
                }
                anyhow::bail!("no game in the library matches {q:?} (see `emuneko list`)");
            }
            (hits, true)
        }
        (None, _) => (games_of(&lib, console)?, false),
    };
    if games.is_empty() {
        return list_empty(&lib, console.or(as_console));
    }
    let width = games
        .iter()
        .map(|g| g.name.chars().count())
        .max()
        .unwrap_or(0);
    let cw = games
        .iter()
        .map(|g| g.console.dir_name().len())
        .max()
        .unwrap_or(0);
    let ago = |t: Option<std::time::SystemTime>| t.map(|t| format!(", {}", library::ago(t)));
    for (i, g) in games.iter().enumerate() {
        let save = match std::fs::metadata(g.save()) {
            Ok(m) => format!(
                "save {}{}",
                library::size(m.len()),
                ago(m.modified().ok()).unwrap_or_default()
            ),
            Err(_) => "no save".into(),
        };
        let snapshots = g.snapshots()?;
        let count = match snapshots.len() {
            0 => String::new(),
            1 => ", 1 snapshot".into(),
            n => format!(", {n} snapshots"),
        };
        let mark = if g.plan().is_empty() {
            ""
        } else {
            "  (untidy)"
        };
        if detail && i > 0 {
            println!();
        }
        println!(
            "{:cw$}  {:width$}  {save}{count}{mark}",
            g.console.dir_name(),
            g.name
        );
        if detail {
            if snapshots.is_empty() {
                println!("  no snapshots (the `snapshot` key, t by default, takes one)");
            }
            let sw = snapshots.iter().map(|s| s.stamp.len()).max().unwrap_or(0);
            for (j, s) in snapshots.iter().enumerate() {
                println!(
                    "  {:sw$}  {:>8}  {}{}",
                    s.stamp,
                    library::size(s.size),
                    s.modified.map(library::ago).unwrap_or_default(),
                    if j == 0 { "  (latest)" } else { "" }
                );
            }
        }
    }
    if detail && games.iter().any(|g| g.snapshot_dir().is_dir()) {
        println!(
            "\nStart from one with `emuneko play NAME -s TIME` (bare -s: the latest; \
             the start of TIME is enough)."
        );
    }
    if !detail && games.iter().any(|g| g.console.is_disc()) {
        let installed = lib.installed_bios()?;
        let best = ps1_bios::best_per_region(&installed);
        if best.is_empty() {
            println!("\nPS1 BIOS: none installed; `emuneko load <BIOS file>` adds one.");
        } else {
            let have: Vec<String> = best.iter().map(|(_, i)| i.bios.describe()).collect();
            println!("\nPS1 BIOS: {}", have.join(", "));
        }
    }
    let untidy = games.iter().filter(|g| !g.plan().is_empty()).count();
    if untidy > 0 {
        println!(
            "\n{untidy} game folder{} not on the fixed names (rom.<ext>, save.sav); \
             `emuneko tidy -n` shows what `emuneko tidy` would rename.",
            if untidy == 1 { " is" } else { "s are" }
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn games_of(lib: &library::Library, console: Option<rom::Console>) -> Result<Vec<library::Game>> {
    Ok(lib
        .games()?
        .into_iter()
        .filter(|g| console.is_none_or(|c| g.console == c))
        .collect())
}

fn list_empty(lib: &library::Library, console: Option<rom::Console>) -> Result<ExitCode> {
    match console {
        Some(c) => println!(
            "No {} games in {} yet. Add one with `emuneko load <rom or zip>`.",
            c.label(),
            lib.root().display()
        ),
        None => println!(
            "No games in {} yet. Add one with `emuneko load <rom or zip>`.",
            lib.root().display()
        ),
    }
    Ok(ExitCode::SUCCESS)
}

/// `emuneko tidy`: move game folders onto the fixed names.
fn tidy(dry_run: bool) -> Result<ExitCode> {
    let lib = library::Library::open()?;
    let games = lib.tidy(dry_run)?;
    if games.is_empty() {
        println!("Every game folder in {} is tidy.", lib.root().display());
        return Ok(ExitCode::SUCCESS);
    }
    let file = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let verb = if dry_run { "would rename" } else { "renamed" };
    for g in &games {
        println!("{} {}:", g.console.dir_name(), g.name);
        for (from, to) in &g.plan().renames {
            println!("  {verb} {} → {}", file(from), file(to));
        }
        for (to, text) in &g.plan().writes {
            let verb = if dry_run { "would write" } else { "wrote" };
            println!(
                "  {verb} {} listing {}",
                file(to),
                text.trim().replace('\n', ", ")
            );
        }
        if g.plan().meta {
            let verb = if dry_run { "would drop" } else { "dropped" };
            println!("  {verb} the old name and rom fields from game.toml");
        }
    }
    if dry_run {
        println!("\nNothing changed (dry run).");
    }
    Ok(ExitCode::SUCCESS)
}

fn start<C: Core>(
    core: &mut C,
    args: &Args,
    snap: &SnapshotCtx,
    notice: Option<String>,
) -> Result<()> {
    match args.dump {
        Some(n) => {
            if let Some(n) = &notice {
                eprintln!("{n}");
            }
            dump(core, args, n)
        }
        None => run(core, args, snap, notice),
    }
}

/// The part of a frame to show, honoring `--no-crop`.
fn shown<'a>(frame: Frame<'a>, spec: &VideoSpec, args: &Args) -> Frame<'a> {
    if args.no_crop {
        frame
    } else {
        spec.crop(frame)
    }
}

// --------------------------------------------------------------------------
// Headless dump mode
// --------------------------------------------------------------------------

fn parse_holds<B: PadButton>(holds: &[String]) -> Result<Vec<(B, u32, u32)>> {
    holds
        .iter()
        .map(|h| {
            let (name, range) = h.split_once(':').context("expected BUTTON:FROM-TO")?;
            let (a, b) = range.split_once('-').context("expected FROM-TO")?;
            let btn = B::from_name(name)
                .with_context(|| format!("unknown button {name} (buttons: {})", B::names()))?;
            Ok((btn, a.parse()?, b.parse()?))
        })
        .collect()
}

fn dump<C: Core>(core: &mut C, args: &Args, frames: u32) -> Result<()> {
    let (cols, rows) = args
        .dump_size
        .split_once('x')
        .context("--dump-size must be COLSxROWS")?;
    let (cols, rows): (usize, usize) = (cols.parse()?, rows.parse()?);
    let holds = parse_holds::<C::Button>(&args.holds)?;
    let spec = core.video();
    core.set_audio(args.dump_wav.is_some().then_some(DUMP_RATE));

    let mut hb = HalfBlock::new(args.integer_scale);
    hb.set_area(cols, rows);
    hb.set_square_pixels(spec.square_pixels);

    let mut diff_total = 0usize;
    let mut full_total = 0usize;
    let mut emu_time = Duration::ZERO;
    let mut render_time = Duration::ZERO;
    let mut last = Stats::default();
    let mut wav = args.dump_wav.as_ref().map(|_| WavDump::default());
    let mut wav_rate = Resampler::new(DUMP_RATE);
    // `--renderer kitty` in dump mode: also measure what the kitty renderer
    // would send in direct mode (the dump itself stays half-block ANSI).
    let mut kitty = (args.renderer == Some(RendererMode::Kitty))
        .then(|| KittyGfx::offline(args.integer_scale, args.kitty_upscale, (8, 16)));
    if let Some(k) = &mut kitty {
        k.set_area(cols, rows);
        k.set_square_pixels(spec.square_pixels);
    }
    let (mut k_bytes, mut k_sent, mut k_time) = (0usize, 0u32, Duration::ZERO);
    for f in 0..frames {
        let mut pad = PadState::default();
        for &(b, a, z) in &holds {
            if (a..=z).contains(&f) {
                pad.insert(b);
            }
        }
        let t = Instant::now();
        let out = core.step(pad)?;
        emu_time += t.elapsed();
        if let (Some(w), Some(a)) = (&mut wav, out.audio) {
            w.push(&wav_rate.process(a));
        }
        let src = shown(out.video, &spec, args);
        let t = Instant::now();
        let s = hb.render(&src, args.no_diff).stats;
        render_time += t.elapsed();
        diff_total += s.bytes;
        last = s;
        if let Some(k) = &mut kitty {
            let t = Instant::now();
            k_bytes += k.render(&src, args.no_diff).stats.bytes;
            k_time += t.elapsed();
            k_sent += u32::from(k.last_sent());
        }
        // Measure what a full redraw would have cost without disturbing diff state.
        let mut hb_full = HalfBlock::new(args.integer_scale);
        hb_full.set_area(cols, rows);
        hb_full.set_square_pixels(spec.square_pixels);
        full_total += hb_full.render(&src, true).stats.bytes;
    }

    let status = core_api::status_line(&*core);
    // Final frame as a full redraw so the dump is a standalone picture.
    let src = shown(core.frame(), &spec, args);
    let mut hb_out = HalfBlock::new(args.integer_scale);
    hb_out.set_area(cols, rows);
    hb_out.set_square_pixels(spec.square_pixels);
    let picture = hb_out.render(&src, true).bytes.to_vec();
    let (iw, ih) = hb_out.image_cells();
    let mut stdout = io::stdout().lock();
    // Re-encode as plain lines (no absolute cursor moves) so it can be `cat`ed.
    stdout.write_all(&linearize(&picture, ih))?;
    stdout.flush()?;

    let n = frames.max(1) as f64;
    let fps = spec.frame_rate;
    eprintln!(
        "image: {iw}x{ih} cells ({}x{} px) | frames: {frames}\n\
         avg bytes/frame: diffed {:.0} B, full {:.0} B  => at {fps:.0} fps: {:.2} MB/s vs {:.2} MB/s\n\
         last frame: {}/{} cells changed\n\
         avg emu {:.3} ms/frame, avg render {:.3} ms/frame",
        iw,
        ih * 2,
        diff_total as f64 / n,
        full_total as f64 / n,
        diff_total as f64 / n * fps / 1e6,
        full_total as f64 / n * fps / 1e6,
        last.cells_changed,
        last.cells_total,
        emu_time.as_secs_f64() * 1e3 / n,
        render_time.as_secs_f64() * 1e3 / n,
    );
    if let Some(s) = status {
        eprintln!("{s}");
    }
    if let (Some(w), Some(path)) = (&wav, &args.dump_wav) {
        eprintln!("{}", w.write(path)?);
    }
    if let Some(k) = &kitty {
        let (pw, ph) = k.pixel_size();
        let (ic, ir) = Renderer::image_cells(k);
        eprintln!(
            "kitty direct (zlib+base64), {pw}x{ph} px over {ic}x{ir} cells (8x16 px cells):\n  \
             sent {k_sent}/{frames} frames (rest unchanged) | avg {:.0} B/frame overall, {:.0} B per sent frame \
             => {:.2} MB/s @ {fps:.0} fps | encode {:.3} ms/sent frame\n  \
             shm would move {} B/sent frame through shared memory (+ ~130 B escape on the tty)",
            k_bytes as f64 / n,
            k_bytes as f64 / f64::from(k_sent.max(1)),
            k_bytes as f64 / n * fps / 1e6,
            k_time.as_secs_f64() * 1e3 / f64::from(k_sent.max(1)),
            pw * ph * 3,
        );
    }
    if let Some(path) = &args.dump_png {
        write_png(path, &src)?;
    }
    Ok(())
}

/// Write a frame as an 8-bit RGB PNG (no external encoder needed).
fn write_png(path: &std::path::Path, frame: &Frame<'_>) -> Result<()> {
    use flate2::{Compression, Crc, write::ZlibEncoder};
    let (w, h) = (frame.width(), frame.height());
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0); // filter: none
        for px in frame.row(y).chunks_exact(core_api::BYTES_PER_PIXEL) {
            raw.extend_from_slice(&px[..3]);
        }
    }
    let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
    z.write_all(&raw)?;
    let idat = z.finish()?;
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit, RGB
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (ty, data) in [(b"IHDR", &ihdr), (b"IDAT", &idat), (b"IEND", &Vec::new())] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc = Crc::new();
        crc.update(ty);
        crc.update(data);
        png.extend_from_slice(ty);
        png.extend_from_slice(data);
        png.extend_from_slice(&crc.sum().to_be_bytes());
    }
    std::fs::write(path, png).with_context(|| format!("writing {}", path.display()))
}

/// Convert a full-redraw byte stream (which positions each row with CSI H)
/// into newline-separated rows, for piping to a file or `cat`. Colors are reset
/// at each line end and re-applied at the start of the next line, since the
/// encoder assumes SGR state carries across rows.
fn linearize(stream: &[u8], rows: usize) -> Vec<u8> {
    let s = String::from_utf8_lossy(stream);
    let mut out = String::with_capacity(stream.len() + rows * 48);
    let (mut fg, mut bg) = (String::new(), String::new());
    let mut first = true;
    let mut rest: &str = &s;
    while let Some(pos) = rest.find("\x1b[") {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 2..];
        let end = tail
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(tail.len() - 1);
        let (params, cmd) = (&tail[..end], &tail[end..end + 1]);
        match cmd {
            "H" => {
                if !first {
                    out.push_str("\x1b[0m\n");
                }
                first = false;
                for sgr in [&fg, &bg] {
                    if !sgr.is_empty() {
                        out.push_str(&format!("\x1b[{sgr}m"));
                    }
                }
            }
            "m" => {
                let p: Vec<&str> = params.split(';').collect();
                let mut i = 0;
                while i < p.len() {
                    match p[i] {
                        "38" | "48" if i + 4 < p.len() => {
                            let v = p[i..i + 5].join(";");
                            if p[i] == "38" {
                                fg = v
                            } else {
                                bg = v
                            }
                            i += 5;
                        }
                        "0" | "" => {
                            fg.clear();
                            bg.clear();
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
                out.push_str(&format!("\x1b[{params}m"));
            }
            _ => {} // drop sync-update and other private modes
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out.push_str("\x1b[0m\n");
    out.into_bytes()
}

// --------------------------------------------------------------------------
// Interactive mode
// --------------------------------------------------------------------------

/// The interactive terminal session: raw mode, alternate screen, kitty
/// keyboard flags, and the renderer chosen by the startup probe. Dropping it
/// (or panicking) restores the terminal.
struct Session {
    term: term::Terminal,
    keyboard: Box<dyn KeyboardProtocol>,
    /// Set when using kitty graphics.
    gfx: Option<GfxChoice>,
    /// Whether SGR-pixel mouse coordinates (`?1016h`) are supported.
    mouse_pixel: bool,
    /// Cell size in pixels from `CSI 16 t`, if answered.
    cell_px: Option<(u16, u16)>,
}

/// Kitty graphics transmission mode + cell size from `CSI 16 t` (if asked).
type GfxChoice = (Transmit, Option<(u16, u16)>);

impl Session {
    fn enter(renderer: RendererMode, transmit: TransmitMode) -> Result<Self> {
        let term = term::Terminal::open().context("putting the terminal in raw mode")?;
        // One probe for everything: graphics (unless forced off), the kitty
        // keyboard query, SGR-pixel mouse query, and a DA1 sentinel.
        let gfx_query = (renderer != RendererMode::Halfblock)
            .then(|| GfxQuery::new(transmit == TransmitMode::Auto));
        let replies = term.probe(
            gfx_query.as_ref().map_or("", |q| q.text.as_str()),
            Duration::from_millis(1000),
        )?;
        let cell_px = replies.cell_px;
        let mouse_pixel = replies.mouse_pixel;
        let gfx = gfx_query.and_then(|q| choose_graphics(q.finish(&replies), renderer, transmit));
        if replies.kbd_flags.is_none() {
            drop(term);
            anyhow::bail!(
                "this terminal doesn't support the kitty keyboard protocol ({}).\n\
                 emuneko needs it for key press/release events. Terminals that support it \
                 include kitty, Ghostty, foot, Alacritty (0.13+) and WezTerm \
                 (with enable_kitty_keyboard = true).",
                if replies.da1 {
                    "no reply to CSI ? u"
                } else {
                    "no reply to any query"
                }
            );
        }
        let keyboard: Box<dyn KeyboardProtocol> = Box::new(input::kitty::Kitty::default());
        term.enter_screen()?;
        term.push_kbd_flags(keyboard.flags())?;
        Ok(Self {
            term,
            keyboard,
            gfx,
            mouse_pixel,
            cell_px,
        })
    }
}

fn choose_graphics(
    probe: graphics::kitty::Probe,
    renderer: RendererMode,
    transmit: TransmitMode,
) -> Option<GfxChoice> {
    if renderer == RendererMode::Auto && !probe.graphics {
        return None;
    }
    let t = match transmit {
        TransmitMode::Shm => Transmit::Shm,
        TransmitMode::Direct => Transmit::Direct,
        TransmitMode::Auto if probe.shm => Transmit::Shm,
        TransmitMode::Auto => Transmit::Direct,
    };
    Some((t, probe.cell_px))
}

impl Drop for Session {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Delete our kitty image (if any), unlink pending shm objects, then undo the
/// terminal setup. Safe to call more than once (Drop + panic hook).
fn restore_terminal() {
    term::teardown(&graphics::kitty::shutdown());
}

/// [`play_loop`], then the snapshot on quit, also when the terminal was
/// closed or SIGTERM arrived (see [`term::QuitSignals`]).
fn run<C: Core>(
    core: &mut C,
    args: &Args,
    snap: &SnapshotCtx,
    notice: Option<String>,
) -> Result<()> {
    // Config errors print before the alternate screen, like audio errors.
    let (config, path) = config::Config::load(args.config.as_deref())?;
    let _signals = term::QuitSignals::install();
    let played = match play_loop(core, args, snap, notice, &config, path.as_deref()) {
        // Writing to a closed terminal fails; that's still a quit.
        Err(_) if term::quit_signal() => Ok(()),
        r => r,
    };
    let auto = config.snapshots();
    if played.is_ok() && auto.on_quit() && snap.lib.is_some() {
        take_snapshot(core, snap, Some(auto.keep())).context("taking the snapshot on quit")?;
    }
    played
}

fn play_loop<C: Core>(
    core: &mut C,
    args: &Args,
    snap: &SnapshotCtx,
    notice: Option<String>,
    config: &config::Config,
    path: Option<&Path>,
) -> Result<()> {
    let (keymap, bindings) = cores::bindings::<C::Button>(config).with_context(|| match path {
        Some(p) => format!("in config {}", p.display()),
        None => "in built-in bindings".into(),
    })?;
    // The command line overrides the config, which overrides the defaults.
    let renderer = args.renderer.or(config.renderer()).unwrap_or_default();
    let transmit = args
        .kitty_transmit
        .or(config.kitty_transmit())
        .unwrap_or_default();

    // Open audio before entering the alternate screen so errors stay visible.
    let spec = core.video();
    let fps = spec.frame_rate;
    let mut pacer = if args.mute {
        Pacer::new(None, "muted", fps, args.audio_buffer_ms)
    } else {
        match Audio::open(args.volume.clamp(0.0, 1.0)) {
            Ok(a) => Pacer::new(Some(a), "", fps, args.audio_buffer_ms),
            Err(e) => {
                eprintln!("audio disabled: {e:#}");
                Pacer::new(None, "no audio", fps, args.audio_buffer_ms)
            }
        }
    };
    core.set_audio(pacer.sample_rate());

    let mut session = Session::enter(renderer, transmit)?;
    // Once: from the launcher, games run one after another.
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            default_hook(info);
        }));
    });

    let mut hb: Box<dyn Renderer> = match session.gfx {
        Some((t, cell_px)) => Box::new(KittyGfx::new(
            t,
            args.integer_scale,
            args.kitty_upscale,
            cell_px,
        )),
        None => Box::new(HalfBlock::new(args.integer_scale)),
    };
    hb.set_square_pixels(spec.square_pixels);
    let cell_px = term::cell_px().or_else(|| session.cell_px.map(|(w, h)| (w as f64, h as f64)));
    let mouse_pixel = session.mouse_pixel && cell_px.is_some();
    if core.has_pointer() {
        session.term.enable_mouse(mouse_pixel)?;
    }
    let mut input = InputState::new(keymap);
    let input_label = session.keyboard.label();
    let mut stdout = io::stdout().lock();
    let mut tty_bytes = Vec::new();
    let mut events = Vec::new();

    let mut need_clear = true;
    let mut need_overlay = false;
    let mut last_size = (0, 0);
    let mut paused = false;
    let mut confirm_quit = false;
    // Fast-forward key held: FAST_FORWARD frames per paced frame.
    let mut fast = false;
    let mut show_stats = true;
    let mut pad = PadState::default();
    let mut trace = InputTrace::open()?;
    // A message for the status line (shown even with the stats hidden),
    // until when.
    let mut notice = notice.map(|n| (n, Instant::now() + NOTICE_FOR));

    // Rolling stats.
    let mut win_start = Instant::now();
    let mut win_frames = 0u32;
    let mut win_drawn = 0u32;
    let mut win_bytes = 0usize;
    let mut win_render = Duration::ZERO;
    let mut fps = 0.0;
    let mut drawn_fps = 0.0;
    let mut mbps = 0.0;
    let mut render_ms = 0.0;

    'main: loop {
        if term::quit_signal() {
            break 'main;
        }
        // ---- input ----
        tty_bytes.clear();
        if !session.term.tty.read_available(&mut tty_bytes)? {
            break 'main; // terminal went away
        }
        events.clear();
        session
            .keyboard
            .decode(&tty_bytes, Instant::now(), &mut events);
        if let Some(t) = &mut trace {
            t.read(&tty_bytes, &events);
        }
        for ev in &events {
            match ev {
                TermEvent::Focus(false) => {
                    input.release_all();
                    fast = false;
                    core.set_pointer(None);
                }
                TermEvent::Focus(true) => {}
                TermEvent::Mouse(m) => {
                    if core.has_pointer() {
                        let cpx = mouse_pixel
                            .then(|| term::cell_px().or(cell_px))
                            .flatten();
                        core.set_pointer(mouse_to_pointer(*m, hb.viewport(), cpx));
                    }
                }
                TermEvent::Key(k) if confirm_quit => {
                    if k.edge != Edge::Down
                        || matches!(
                            k.key,
                            input::keys::PhysKey::LeftShift
                                | input::keys::PhysKey::RightShift
                                | input::keys::PhysKey::LeftCtrl
                                | input::keys::PhysKey::RightCtrl
                                | input::keys::PhysKey::LeftAlt
                                | input::keys::PhysKey::RightAlt
                                | input::keys::PhysKey::LeftSuper
                                | input::keys::PhysKey::RightSuper
                                | input::keys::PhysKey::CapsLock
                        )
                    {
                        continue;
                    }
                    if input.command(k) == Some(Command::Quit) {
                        break 'main;
                    }
                    confirm_quit = false;
                    pacer.set_paused(paused);
                    need_clear = true;
                }
                TermEvent::Key(k) => match input.command(k) {
                    Some(Command::FastForward) => fast = k.edge == Edge::Down,
                    Some(cmd) => {
                        if k.edge != Edge::Down {
                            continue;
                        }
                        match cmd {
                            Command::Quit => {
                                confirm_quit = true;
                                fast = false;
                                input.release_all();
                                pacer.set_paused(true);
                                need_overlay = true;
                            }
                            Command::Pause => {
                                paused = !paused;
                                pacer.set_paused(paused);
                                if paused {
                                    need_overlay = true;
                                } else {
                                    need_clear = true;
                                }
                            }
                            Command::Reset => {
                                core.reset();
                                pacer.clear();
                            }
                            Command::ToggleStats => {
                                show_stats = !show_stats;
                                need_clear = true;
                            }
                            Command::Snapshot => {
                                let msg = match take_snapshot(core, snap, None) {
                                    Ok(stamp) => format!("snapshot {stamp} saved"),
                                    Err(e) => format!("no snapshot: {e:#}"),
                                };
                                if notice.is_none() && !show_stats {
                                    need_clear = true; // room for its line
                                }
                                notice = Some((msg, Instant::now() + NOTICE_FOR));
                            }
                            Command::NextDisc => {
                                let msg = match next_disc(core) {
                                    Ok(d) => format!("disc {}/{}", d.current + 1, d.count),
                                    Err(e) => format!("{e:#}"),
                                };
                                if notice.is_none() && !show_stats {
                                    need_clear = true;
                                }
                                notice = Some((msg, Instant::now() + NOTICE_FOR));
                            }
                            Command::FastForward => unreachable!(),
                            Command::NextLayout => {
                                let msg = match core.next_layout() {
                                    Some(name) => {
                                        need_clear = true;
                                        format!("layout: {name}")
                                    }
                                    None => "this console has one screen".into(),
                                };
                                if notice.is_none() && !show_stats {
                                    need_clear = true;
                                }
                                notice = Some((msg, Instant::now() + NOTICE_FOR));
                            }
                        }
                    }
                    None => input.apply(k),
                },
            }
        }

        // ---- layout ----
        let (tc, tr) = term::size();
        if (tc, tr) != last_size {
            last_size = (tc, tr);
            need_clear = true;
        }
        if notice
            .as_ref()
            .is_some_and(|(_, until)| Instant::now() >= *until)
        {
            notice = None;
            if !show_stats {
                need_clear = true; // give its line back to the picture
            }
        }
        let status_rows = usize::from(show_stats || notice.is_some());
        hb.set_area(
            tc as usize,
            (tr as usize).saturating_sub(status_rows).max(1),
        );
        if need_clear {
            write!(stdout, "{}{}", term::SGR_RESET, term::CLEAR_SCREEN)?;
            hb.invalidate();
            need_clear = false;
            if paused || confirm_quit {
                need_overlay = true;
            }
        }

        // ---- emulate ----
        // Sampled even while paused, so taps made during a pause don't fire later.
        let frozen = paused || confirm_quit;
        let sampled = input.sample();
        if let Some(t) = &mut trace {
            t.frame(&sampled, frozen);
        }
        if !frozen {
            pad = sampled;
            // Only the last frame's audio is queued, so the pacer still
            // waits one frame's worth and the extra frames come for free.
            let steps = if fast { FAST_FORWARD } else { 1 };
            for i in 1..=steps {
                let audio = core.step(pad)?.audio;
                if i == steps
                    && let Some(a) = audio
                {
                    pacer.push(&a);
                }
            }
            win_frames += steps;
        }

        // Skip drawing (but keep emulating) if we've fallen more than a frame behind.
        let behind = pacer.behind();
        if !behind {
            let core_status = show_stats.then(|| core_api::status_line(&*core)).flatten();
            let src = shown(core.frame(), &spec, args);
            let t = Instant::now();
            let r = hb.render(&src, args.no_diff);
            win_render += t.elapsed();
            stdout.write_all(r.bytes)?;
            let last = r.stats;
            win_bytes += last.bytes;
            win_drawn += 1;
            if (paused || confirm_quit) && (need_overlay || last.cells_changed > 0) {
                draw_pause_overlay(
                    &mut stdout,
                    &bindings,
                    tc as usize,
                    (tr as usize).saturating_sub(status_rows),
                    confirm_quit,
                )?;
                need_overlay = false;
            }

            if let Some((msg, _)) = &notice {
                let line: String = format!(" {msg}").chars().take(tc as usize).collect();
                write!(
                    stdout,
                    "{}{}{}{line}",
                    term::move_to(0, tr.saturating_sub(1)),
                    term::SGR_RESET,
                    term::CLEAR_LINE,
                )?;
            } else if show_stats {
                let (iw, ih) = hb.image_cells();
                let line = format!(
                    " input: {input_label} | pad: {:<10}{} | {} | {fps:5.1} emu fps | {drawn_fps:5.1} drawn | {mbps:6.2} MB/s | {:6} B/frame | {} | render {render_ms:.2} ms | {iw}x{ih}{}",
                    pad.display(),
                    core_status
                        .as_deref()
                        .map_or(String::new(), |s| format!(" | {s}")),
                    pacer.label(),
                    last.bytes,
                    hb.detail(),
                    if paused {
                        " | PAUSED"
                    } else if fast {
                        " | FAST"
                    } else {
                        ""
                    },
                );
                let line: String = line.chars().take(tc as usize).collect();
                write!(
                    stdout,
                    "{}{}{}{line}",
                    term::move_to(0, tr.saturating_sub(1)),
                    term::SGR_RESET,
                    term::CLEAR_LINE,
                )?;
            }
            stdout.flush()?;
        }

        let el = win_start.elapsed();
        if el >= Duration::from_millis(500) {
            let s = el.as_secs_f64();
            fps = win_frames as f64 / s;
            drawn_fps = win_drawn as f64 / s;
            mbps = win_bytes as f64 / s / 1e6;
            render_ms = if win_drawn > 0 {
                win_render.as_secs_f64() * 1e3 / win_drawn as f64
            } else {
                0.0
            };
            win_start = Instant::now();
            (win_frames, win_drawn, win_bytes, win_render) = (0, 0, 0, Duration::ZERO);
        }

        // ---- pace ----
        pacer.wait();
    }

    drop(stdout);
    drop(session);
    Ok(())
}

/// Draw a centered pause modal with the active controls on top of the frozen
/// game frame. Every cell inside the box carries an explicit non-default ANSI
/// background color so it paints above kitty frames placed at `z < INT32_MIN/2`
/// as well as half-block cells.
fn draw_pause_overlay(
    out: &mut impl Write,
    bindings: &[config::Binding],
    cols: usize,
    rows: usize,
    confirm_quit: bool,
) -> io::Result<()> {
    if cols < 16 || rows < 5 {
        return Ok(());
    }
    const BG: &str = "\x1b[48;2;24;24;28m";
    const FG: &str = "\x1b[38;2;235;235;240m";
    const DIM: &str = "\x1b[38;2;140;145;160m";
    const BORDER: &str = "\x1b[38;2;110;115;130m";
    const BOLD: &str = "\x1b[1m";
    const BOLD_RED: &str = "\x1b[1;31m";

    let fmt_keys = |b: &config::Binding| -> String {
        if b.names.is_empty() {
            "—".into()
        } else {
            b.names.join(", ")
        }
    };
    let pad: Vec<(&str, String)> = bindings
        .iter()
        .filter(|b| b.path.starts_with("bind."))
        .map(|b| (b.name, fmt_keys(b)))
        .collect();
    let cmds: Vec<(&str, String)> = bindings
        .iter()
        .filter(|b| b.path.starts_with("commands."))
        .map(|b| (b.name, fmt_keys(b)))
        .collect();

    let key_for = |cmd: &str, fallback: &str| -> String {
        bindings
            .iter()
            .find(|b| b.path == format!("commands.{cmd}"))
            .and_then(|b| b.names.first())
            .cloned()
            .unwrap_or_else(|| fallback.into())
    };
    let (footer, footer_style) = if confirm_quit {
        let quit_keys = bindings
            .iter()
            .find(|b| b.path == "commands.quit")
            .filter(|b| !b.names.is_empty())
            .map(|b| b.names.join("/"))
            .unwrap_or_else(|| "ctrl+c".into());
        (
            format!("are you sure you want to quit? [{quit_keys} to confirm]"),
            BOLD_RED,
        )
    } else {
        (
            format!(
                "{} resume · {} quit",
                key_for("pause", "p"),
                key_for("quit", "q")
            ),
            DIM,
        )
    };

    let col_lines = |title: &str, items: &[(&str, String)]| -> Vec<String> {
        let nw = items
            .iter()
            .map(|(n, _)| n.chars().count())
            .max()
            .unwrap_or(0);
        let mut lines = Vec::with_capacity(items.len() + 1);
        lines.push(title.to_string());
        for (name, keys) in items {
            lines.push(format!("{name:<nw$}  {keys}"));
        }
        lines
    };

    let left = col_lines("Controls", &pad);
    let right = col_lines("Commands", &cmds);
    let lw = left.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let rw = right.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let gap = 4;

    // Use two side-by-side columns when they fit; otherwise stack them.
    let two_col = lw + gap + rw + 6 <= cols;
    let mut body: Vec<(String, bool)> = Vec::new(); // (text, is_heading)
    if two_col {
        let n = left.len().max(right.len());
        for i in 0..n {
            let l = left.get(i).map(String::as_str).unwrap_or("");
            let r = right.get(i).map(String::as_str).unwrap_or("");
            body.push((format!("{l:<lw$}{}{r:<rw$}", " ".repeat(gap)), i == 0));
        }
    } else {
        for (i, s) in left.into_iter().enumerate() {
            body.push((s, i == 0));
        }
        body.push((String::new(), false));
        for (i, s) in right.into_iter().enumerate() {
            body.push((s, i == 0));
        }
    }

    let inner_w = body
        .iter()
        .map(|(s, _)| s.chars().count())
        .max()
        .unwrap_or(0)
        .max("paused".len())
        .max(footer.chars().count())
        .min(cols.saturating_sub(6));
    let box_w = inner_w + 6; // `│  ` + inner_w + `  │`

    // Assemble rows: top border, title, blank, body (clipped if needed), blank, footer, bottom border.
    let max_body = rows.saturating_sub(6);
    let mut box_rows: Vec<String> = Vec::with_capacity(max_body + 6);
    box_rows.push(format!("{BG}{BORDER}╭{}╮{}", "─".repeat(box_w - 2), term::SGR_RESET));

    let pad_center = |s: &str, style: &str| -> String {
        let text: String = s.chars().take(inner_w).collect();
        let len = text.chars().count();
        let left_pad = (inner_w - len) / 2;
        let right_pad = inner_w - len - left_pad;
        format!(
            "{BG}{BORDER}│  {style}{}{text}{}{BORDER}  │{}",
            " ".repeat(left_pad),
            " ".repeat(right_pad),
            term::SGR_RESET
        )
    };
    let pad_left = |s: &str, style: &str| -> String {
        let text: String = s.chars().take(inner_w).collect();
        let pad = inner_w.saturating_sub(text.chars().count());
        format!(
            "{BG}{BORDER}│  {style}{text}{}{BORDER}  │{}",
            " ".repeat(pad),
            term::SGR_RESET
        )
    };

    box_rows.push(pad_center("paused", &format!("{BOLD}{FG}")));
    box_rows.push(pad_left("", FG));
    for (line, is_heading) in body.into_iter().take(max_body) {
        let style = if is_heading {
            format!("{BOLD}{DIM}")
        } else {
            FG.to_string()
        };
        box_rows.push(pad_left(&line, &style));
    }
    box_rows.push(pad_left("", FG));
    box_rows.push(pad_center(&footer, footer_style));
    box_rows.push(format!("{BG}{BORDER}╰{}╯{}", "─".repeat(box_w - 2), term::SGR_RESET));

    let start_col = cols.saturating_sub(box_w) / 2;
    let start_row = rows.saturating_sub(box_rows.len()) / 2;

    write!(out, "\x1b[?2026h")?;
    for (i, line) in box_rows.iter().enumerate() {
        write!(
            out,
            "{}{line}",
            term::move_to(start_col as u16, (start_row + i) as u16)
        )?;
    }
    write!(out, "\x1b[?2026l")
}

/// Map a 1-based SGR mouse event onto normalized `[0.0, 1.0]` frame
/// coordinates over `vp`, or `None` on release or outside the viewport.
/// When `cell_px` is `Some((cw, ch))`, `m.x`/`m.y` are SGR-pixel coordinates;
/// otherwise they are 1-based terminal cell coordinates.
fn mouse_to_pointer(
    m: MouseEvent,
    vp: Viewport,
    cell_px: Option<(f64, f64)>,
) -> Option<Pointer> {
    if m.kind == MouseKind::Up || vp.cols == 0 || vp.rows == 0 {
        return None;
    }
    let (nx, ny) = match cell_px {
        Some((cw, ch)) => {
            let px = f64::from(m.x.saturating_sub(1));
            let py = f64::from(m.y.saturating_sub(1));
            let x0 = vp.col as f64 * cw;
            let y0 = vp.row as f64 * ch;
            let w = vp.cols as f64 * cw;
            let h = vp.rows as f64 * ch;
            ((px - x0) / w, (py - y0) / h)
        }
        None => {
            let cx = f64::from(m.x.saturating_sub(1)) + 0.5;
            let cy = f64::from(m.y.saturating_sub(1)) + 0.5;
            (
                (cx - vp.col as f64) / vp.cols as f64,
                (cy - vp.row as f64) / vp.rows as f64,
            )
        }
    };
    ((0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny)).then_some(Pointer {
        x: nx as f32,
        y: ny as f32,
    })
}

/// `EMUNEKO_INPUT_LOG=PATH`: log every tty read (raw bytes and the events
/// decoded from them) and every change in the sampled pad, with times and
/// frame numbers, to debug lost or stuck buttons.
struct InputTrace {
    out: io::BufWriter<std::fs::File>,
    start: Instant,
    frame: u64,
    last: String,
}

impl InputTrace {
    fn open() -> Result<Option<InputTrace>> {
        let Some(path) = std::env::var_os("EMUNEKO_INPUT_LOG") else {
            return Ok(None);
        };
        let f = std::fs::File::create(&path)
            .with_context(|| format!("creating {}", Path::new(&path).display()))?;
        Ok(Some(InputTrace {
            out: io::BufWriter::new(f),
            start: Instant::now(),
            frame: 0,
            last: String::new(),
        }))
    }

    fn ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn read(&mut self, bytes: &[u8], events: &[TermEvent]) {
        if bytes.is_empty() {
            return;
        }
        let raw: String = bytes.escape_ascii().to_string();
        let _ = writeln!(
            self.out,
            "{:10.1} frame {} read {raw}",
            self.ms(),
            self.frame
        );
        for ev in events {
            let _ = writeln!(self.out, "{:10.1}   {ev:?}", self.ms());
        }
    }

    fn frame<B: emuneko_core::pad::PadButton>(&mut self, pad: &PadState<B>, paused: bool) {
        self.frame += 1;
        let now = pad.display();
        if now != self.last {
            let p = if paused { " (paused)" } else { "" };
            let _ = writeln!(
                self.out,
                "{:10.1} frame {} pad {now}{p}",
                self.ms(),
                self.frame
            );
            self.last = now;
        }
        let _ = self.out.flush();
    }
}

#[cfg(test)]
mod play_tests {
    use super::play_target;

    fn t(name: Option<&str>, snap: Option<&str>) -> Option<(String, Option<String>)> {
        play_target(name.map(Into::into), snap.map(Into::into)).ok()
    }

    #[test]
    fn a_bare_snapshot_flag_before_the_name_takes_the_latest() {
        let own = |n: &str, s: Option<&str>| Some((n.to_string(), s.map(String::from)));
        assert_eq!(t(Some("smw"), None), own("smw", None));
        assert_eq!(t(Some("smw"), Some("latest")), own("smw", Some("latest")));
        assert_eq!(t(Some("smw"), Some("2026-11")), own("smw", Some("2026-11")));
        // `play -s smw`: clap gives -s the name.
        assert_eq!(t(None, Some("smw")), own("smw", Some("latest")));
        assert_eq!(t(None, Some("2026-11")), None);
        assert_eq!(t(None, Some("latest")), None);
        assert_eq!(t(None, None), None);
    }
}

#[cfg(all(test, feature = "gba"))]
mod snapshot_tests {
    use super::*;

    const ROM: &[u8] = include_bytes!("../tests/roms/flashcount/flashcount_64k.gba");

    fn ctx(dir: &Path, crc: u32) -> SnapshotCtx {
        SnapshotCtx {
            console: rom::Console::Gba,
            rom_crc32: crc,
            rom_size: ROM.len() as u64,
            lib: Some(InLibrary {
                snapshots: dir.to_path_buf(),
                restore: None,
            }),
        }
    }

    struct Check(PathBuf);
    impl core_api::WithCore for Check {
        type Output = ();
        fn with<C: Core + 'static>(self, mut core: C) -> Result<()> {
            let dir = self.0;
            let crc = library::crc32(ROM);
            let snap = ctx(&dir, crc);
            for _ in 0..30 {
                core.step(PadState::default())?;
            }
            let stamp = take_snapshot(&mut core, &snap, None)?;
            let path = dir.join(format!("{stamp}.ens"));
            let file = std::fs::read(&path)?;
            assert!(file.starts_with(b"EMUNEKO\x1a"));
            let shot = library::Snapshot {
                path,
                stamp,
                size: file.len() as u64,
                modified: None,
            };
            let frame = |c: &mut C| c.frame().row(80).to_vec();
            let then = frame(&mut core);
            for _ in 0..60 {
                core.step(PadState::default())?;
            }
            restore_snapshot(&mut core, &snap, &shot)?;
            assert!(frame(&mut core) == then);
            // Another ROM's, another console's, or not a snapshot: refused.
            let e = restore_snapshot(&mut core, &ctx(&dir, crc ^ 1), &shot).unwrap_err();
            assert!(format!("{e:#}").contains("another ROM"), "{e:#}");
            let mut nes = ctx(&dir, crc);
            nes.console = rom::Console::Nes;
            let e = restore_snapshot(&mut core, &nes, &shot).unwrap_err();
            assert!(format!("{e:#}").contains("GBA snapshot"), "{e:#}");
            std::fs::write(&shot.path, b"junk")?;
            let e = restore_snapshot(&mut core, &snap, &shot).unwrap_err();
            assert!(
                format!("{e:#}").contains("not an emuneko snapshot"),
                "{e:#}"
            );
            // Detached: nowhere to keep one.
            let mut detached = ctx(&dir, crc);
            detached.lib = None;
            assert!(take_snapshot(&mut core, &detached, None).is_err());
            Ok(())
        }
    }

    #[test]
    fn snapshots_are_written_restored_and_checked() {
        let dir = std::env::temp_dir().join(format!("emuneko-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rom = rom::Rom {
            console: rom::Console::Gba,
            file: None,
            name: "flashcount.gba".into(),
            data: ROM.to_vec(),
        };
        let battery = saves::Battery::open(saves::Detached).unwrap();
        core_api::open(
            rom,
            battery,
            &core_api::Options::default(),
            Check(dir.clone()),
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
