//! Save tests driven by the homebrew ROMs in `tests/roms/saves` (see its
//! README). Each ROM verifies the previous boot's data, writes a new
//! pattern with a boot counter, and reports through a struct at the start
//! of EWRAM, which these tests read over the bus.
//!
//! In-crate (not in `tests/`) because emuneko is a binary crate: this is
//! the only way to drive [`GbaCore`] directly, frame by frame.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::vfile::LIVE;
use super::{GbaCore, GbaLink};
use crate::cores::{Core, status_line};
use crate::pad::PadState;
use crate::saves::file::FAIL_BEFORE_RENAME;
use crate::saves::{Battery, Detached, FileStore};

const REPORT: u32 = 0x0200_0000;
const MAGIC: u32 = 0x5455_4D45;
const STATE_PASS: u32 = 1;
/// mGBA syncs 15 frames after the last write; leave some slack.
const SETTLE: usize = 30;
/// Generous: programming 128K of flash byte by byte takes ~500 frames.
const MAX_FRAMES: usize = 3000;

/// The ROM's report block (`struct report` in `common.h`).
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // fields are read via Debug in failure messages
struct Report {
    magic: u32,
    kind: u32,
    state: u32,
    boots_before: u32,
    boots_after: u32,
    fail_step: u32,
    fail_addr: u32,
    id: u32,
    busy_polls: u32,
    step: u32,
    got: u32,
    want: u32,
}

fn report(core: &GbaCore) -> Report {
    let w = |i: u32| core.bus_read32(REPORT + 4 * i);
    Report {
        magic: w(0),
        kind: w(1),
        state: w(2),
        boots_before: w(3),
        boots_after: w(4),
        fail_step: w(5),
        fail_addr: w(6),
        id: w(7),
        busy_polls: w(8),
        step: w(9),
        got: w(10),
        want: w(11),
    }
}

fn frames(core: &mut GbaCore, n: usize) {
    for _ in 0..n {
        core.step(PadState::default()).unwrap();
    }
}

/// Run until the ROM reports pass or fail; panics on fail or timeout.
fn run(core: &mut GbaCore) -> Report {
    for _ in 0..MAX_FRAMES {
        frames(core, 1);
        let r = report(core);
        if r.magic == MAGIC && r.state != 0 {
            assert_eq!(r.state, STATE_PASS, "ROM reported failure: {r:x?}");
            return r;
        }
    }
    panic!("ROM didn't finish: {:x?}", report(core));
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Rom {
    Sram,
    Flash64,
    Flash128,
    Flash128NoStr,
    Eeprom512,
    Eeprom8k,
    Eeprom8kNoStr,
}

const ALL: [Rom; 7] = [
    Rom::Sram,
    Rom::Flash64,
    Rom::Flash128,
    Rom::Flash128NoStr,
    Rom::Eeprom512,
    Rom::Eeprom8k,
    Rom::Eeprom8kNoStr,
];

impl Rom {
    fn file(self) -> &'static str {
        match self {
            Rom::Sram => "sram",
            Rom::Flash64 => "flash64",
            Rom::Flash128 => "flash128",
            Rom::Flash128NoStr => "flash128_nostr",
            Rom::Eeprom512 => "eeprom512",
            Rom::Eeprom8k => "eeprom8k",
            Rom::Eeprom8kNoStr => "eeprom8k_nostr",
        }
    }

    fn bytes(self) -> Vec<u8> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/roms/saves")
            .join(self.file())
            .with_extension("gba");
        fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    fn boot(self, save: &Path) -> GbaCore {
        GbaCore::load(
            self.bytes(),
            Battery::open(FileStore::new(save)).unwrap(),
            None,
        )
        .unwrap()
    }

    /// The exact save file after boot `n`.
    fn image(self, n: u32) -> Vec<u8> {
        match self {
            Rom::Sram => header(n, b"EMUS", 0x8000, |i| pattern(n, i)),
            Rom::Flash64 => flash_image(n, 1),
            Rom::Flash128 | Rom::Flash128NoStr => flash_image(n, 2),
            Rom::Eeprom512 => header(n, b"EMUE", 512, |i| pattern(n, i)),
            Rom::Eeprom8k | Rom::Eeprom8kNoStr => header(n, b"EMUE", 8192, |i| pattern(n, i)),
        }
    }

    /// Status line on the first boot (no .sav yet).
    fn first_status(self) -> &'static str {
        match self {
            Rom::Sram => "save SRAM 32K (from ROM ID)",
            Rom::Flash64 => "save flash 64K (from ROM ID)",
            Rom::Flash128 => "save flash 128K (from ROM ID)",
            Rom::Flash128NoStr => "save not detected yet (autodetect)",
            // The ID string only says "EEPROM": 512B until the game
            // addresses past it, then mGBA grows it to 8K.
            Rom::Eeprom512 | Rom::Eeprom8k => "save EEPROM 512B (from ROM ID)",
            Rom::Eeprom8kNoStr => "save not detected yet (autodetect)",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Rom::Sram => "SRAM 32K",
            Rom::Flash64 => "flash 64K",
            Rom::Flash128 | Rom::Flash128NoStr => "flash 128K",
            Rom::Eeprom512 => "EEPROM 512B",
            Rom::Eeprom8k | Rom::Eeprom8kNoStr => "EEPROM 8K",
        }
    }
}

fn pattern(boot: u32, i: u32) -> u8 {
    i.wrapping_mul(31)
        .wrapping_add(boot.wrapping_mul(17))
        .wrapping_add((i >> 8).wrapping_mul(7)) as u8
}

/// Counter (LE) + 4-byte magic, then `rest(offset)`.
fn header(n: u32, magic: &[u8; 4], len: u32, rest: impl Fn(u32) -> u8) -> Vec<u8> {
    let mut v: Vec<u8> = (0..len).map(rest).collect();
    v[..4].copy_from_slice(&n.to_le_bytes());
    v[4..8].copy_from_slice(magic);
    v
}

fn flash_image(n: u32, banks: u32) -> Vec<u8> {
    let mut v = Vec::new();
    for b in 0..banks {
        let mut bank: Vec<u8> = (0..0x1_0000)
            .map(|i| {
                if i < 0x1000 {
                    0xFF
                } else {
                    pattern(n + b * 0x55, i)
                }
            })
            .collect();
        bank[..4].copy_from_slice(&n.to_le_bytes());
        bank[4..8].copy_from_slice(b"EMUF");
        bank[8] = b as u8;
        v.extend(bank);
    }
    v
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("emuneko-saves-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn tmp_of(sav: &Path) -> PathBuf {
    let mut s = sav.as_os_str().to_owned();
    s.push(".tmp");
    s.into()
}

#[track_caller]
fn assert_file(path: &Path, want: &[u8]) {
    let got = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(got.len(), want.len(), "{} size", path.display());
    if let Some(i) = (0..got.len()).find(|&i| got[i] != want[i]) {
        panic!(
            "{}: first difference at {i:#x}: {:#04x}, want {:#04x}",
            path.display(),
            got[i],
            want[i]
        );
    }
    assert!(!tmp_of(path).exists(), "temp file left behind");
}

/// One boot from a fresh core: run to completion, wait for the sync, check
/// the file while the core is still running, then shut down.
fn one_boot(rom: Rom, sav: &Path, n: u32) -> Report {
    let mut core = rom.boot(sav);
    let r = run(&mut core);
    assert_eq!((r.boots_before, r.boots_after), (n - 1, n), "{rom:?}");
    frames(&mut core, SETTLE);
    assert_file(sav, &rom.image(n));
    assert!(core.save_writes() >= 1);
    assert_eq!(core.save_error(), None);
    assert!(
        status_line(&core)
            .unwrap()
            .starts_with(&format!("save {}", rom.label()))
    );
    drop(core);
    assert_file(sav, &rom.image(n));
    r
}

#[test]
fn new_game_saves_via_sync_with_exact_size() {
    for rom in ALL {
        let d = tmpdir(&format!("new-{}", rom.file()));
        let sav = d.join("game.sav");
        let mut core = rom.boot(&sav);
        assert_eq!(
            status_line(&core).unwrap(),
            rom.first_status(),
            "{rom:?} before"
        );
        let r = run(&mut core);
        assert_eq!((r.boots_before, r.boots_after), (0, 1), "{rom:?}");
        // Nothing is written before mGBA's sync, which comes ~15 frames
        // after the game's last write: the file then appears complete.
        frames(&mut core, SETTLE);
        assert_file(&sav, &rom.image(1));
        drop(core);
        assert_file(&sav, &rom.image(1));
        let _ = fs::remove_dir_all(&d);
    }
}

#[test]
fn reload_counts_up_across_fresh_cores() {
    for rom in ALL {
        let d = tmpdir(&format!("reload-{}", rom.file()));
        let sav = d.join("game.sav");
        for n in 1..=3 {
            one_boot(rom, &sav, n);
        }
        // Later boots take the type from the file.
        let core = rom.boot(&sav);
        assert_eq!(
            status_line(&core).unwrap(),
            format!("save {} (from .sav size)", rom.label()),
            "{rom:?}"
        );
        drop(core);
        let _ = fs::remove_dir_all(&d);
    }
}

#[test]
fn flash_upgrades_to_128k_without_id_string() {
    let d = tmpdir("flash-grow");
    let sav = d.join("game.sav");
    // First boot: autodetected as 64K (Panasonic ID), grown to 128K by the
    // bank switch through our truncate.
    let r = one_boot(Rom::Flash128NoStr, &sav, 1);
    assert_eq!(r.id, 0x1B32);
    assert_eq!(fs::metadata(&sav).unwrap().len(), 0x2_0000);
    // Second boot: 128K from the file size (Sanyo ID).
    let r = one_boot(Rom::Flash128NoStr, &sav, 2);
    assert_eq!(r.id, 0x1362);
    // With the ID string it's 128K from the start; the ROM polled busy.
    let d2 = tmpdir("flash-128");
    let r = one_boot(Rom::Flash128, &d2.join("g.sav"), 1);
    assert_eq!(r.id, 0x1362);
    assert!(r.busy_polls > 0, "{r:x?}");
    let r = one_boot(Rom::Flash64, &d2.join("h.sav"), 1);
    assert_eq!(r.id, 0x1B32);
    let _ = fs::remove_dir_all(&d);
    let _ = fs::remove_dir_all(&d2);
}

#[test]
fn eeprom_grows_to_8k_when_addressed() {
    for rom in [Rom::Eeprom8k, Rom::Eeprom8kNoStr] {
        let d = tmpdir(&format!("eeprom-grow-{}", rom.file()));
        let sav = d.join("game.sav");
        let r = one_boot(rom, &sav, 1);
        assert!(r.busy_polls > 0, "{r:x?}");
        assert_eq!(fs::metadata(&sav).unwrap().len(), 8192);
        let _ = fs::remove_dir_all(&d);
    }
    // 6-bit addressing stays 512 bytes.
    let d = tmpdir("eeprom-512");
    one_boot(Rom::Eeprom512, &d.join("g.sav"), 1);
    assert_eq!(fs::metadata(d.join("g.sav")).unwrap().len(), 512);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn no_file_until_the_game_saves() {
    let d = tmpdir("nofile");
    let sav = d.join("game.sav");
    // Power on and off without running: the game never saved.
    drop(Rom::Sram.boot(&sav));
    assert!(!sav.exists());
    let _ = fs::remove_dir_all(&d);
}

/// Child half of [`crash_keeps_synced_save`]: boot, wait for the sync, then
/// abort without any cleanup (no Drop, no deinit, no close).
#[test]
#[ignore = "run by crash_keeps_synced_save in a child process"]
fn crash_child() {
    let Some(sav) = std::env::var_os("EMUNEKO_CRASH_SAV") else {
        return;
    };
    let mut core = Rom::Sram.boot(Path::new(&sav));
    run(&mut core);
    while core.save_writes() == 0 {
        frames(&mut core, 1);
    }
    // Dirty the save again; this write is never synced.
    std::process::abort();
}

#[test]
fn crash_keeps_synced_save() {
    let d = tmpdir("crash");
    let sav = d.join("game.sav");
    one_boot(Rom::Sram, &sav, 1);
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "cores::gba::tests_roms::crash_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("EMUNEKO_CRASH_SAV", &sav)
        .output()
        .unwrap();
    assert!(!out.status.success(), "child should have aborted");
    // The second boot's save, complete, despite the crash.
    assert_file(&sav, &Rom::Sram.image(2));
    // And it loads: the third boot counts from 2.
    one_boot(Rom::Sram, &sav, 3);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn write_failure_keeps_old_save_and_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmpdir("readonly");
    let sav = d.join("game.sav");
    one_boot(Rom::Sram, &sav, 1);
    fs::set_permissions(&d, fs::Permissions::from_mode(0o555)).unwrap();
    let mut core = Rom::Sram.boot(&sav);
    run(&mut core);
    frames(&mut core, SETTLE);
    let err = core.save_error();
    let status = status_line(&core).unwrap();
    drop(core);
    fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(err.is_some_and(|e| e.contains("game.sav")));
    assert!(status.ends_with("WRITE FAILED"), "{status}");
    assert_file(&sav, &Rom::Sram.image(1));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn failed_sync_is_flushed_on_close() {
    let d = tmpdir("hook");
    let sav = d.join("game.sav");
    one_boot(Rom::Sram, &sav, 1);
    let mut core = Rom::Sram.boot(&sav);
    // The game's one sync fails after writing the temp file, before the
    // rename.
    FAIL_BEFORE_RENAME.with(|f| f.set(true));
    run(&mut core);
    frames(&mut core, SETTLE);
    assert!(core.save_error().is_some_and(|e| e.contains("injected")));
    assert!(status_line(&core).unwrap().ends_with("WRITE FAILED"));
    assert_file(&sav, &Rom::Sram.image(1));
    // mGBA doesn't retry until the game writes again; close does.
    drop(core);
    assert_file(&sav, &Rom::Sram.image(2));
    let _ = fs::remove_dir_all(&d);
}

/// mGBA's documented behavior: loading a state without its savedata masks
/// the save with the state's copy; the real file only takes it when the
/// game writes again.
#[test]
fn save_state_without_savedata_writes_back_on_next_game_save() {
    use mgba_sys::{SAVESTATE_ALL, SAVESTATE_SAVEDATA};
    let d = tmpdir("state");
    let sav = d.join("game.sav");
    let live = LIVE.with(|l| l.get());
    let mut core = Rom::Sram.boot(&sav);
    run(&mut core);
    frames(&mut core, SETTLE);
    assert_file(&sav, &Rom::Sram.image(1));
    // A state at power-on, carrying save image 1.
    core.reset();
    let state = core.save_state(SAVESTATE_ALL).unwrap();
    for n in 2..=3 {
        let r = run(&mut core);
        assert_eq!(r.boots_after, n);
        frames(&mut core, SETTLE);
        core.reset();
    }
    assert_file(&sav, &Rom::Sram.image(3));
    // Load it without SAVESTATE_SAVEDATA: masked with image 1, real file
    // untouched (and our VFile still open).
    core.load_state(&state, SAVESTATE_ALL & !SAVESTATE_SAVEDATA)
        .unwrap();
    assert_eq!(LIVE.with(|l| l.get()), live + 1);
    assert_file(&sav, &Rom::Sram.image(3));
    // The game boots from the state: reads counter 1 from the masked copy,
    // saves 2; that write unmasks into our file and syncs.
    let r = run(&mut core);
    assert_eq!((r.boots_before, r.boots_after), (1, 2));
    frames(&mut core, SETTLE);
    assert_file(&sav, &Rom::Sram.image(2));
    // A state with savedata writes it straight back (no mask).
    core.reset();
    let r = run(&mut core);
    assert_eq!(r.boots_after, 3);
    frames(&mut core, SETTLE);
    core.reset();
    let with_save = core.save_state(SAVESTATE_ALL).unwrap();
    run(&mut core);
    frames(&mut core, SETTLE);
    assert_file(&sav, &Rom::Sram.image(4));
    core.load_state(&with_save, SAVESTATE_ALL).unwrap();
    let r = run(&mut core);
    assert_eq!((r.boots_before, r.boots_after), (3, 4));
    drop(core);
    assert_eq!(LIVE.with(|l| l.get()), live, "VFile freed exactly once");
    assert_file(&sav, &Rom::Sram.image(4));
    let _ = fs::remove_dir_all(&d);
}

/// A bad state is an error, not a panic, and leaves the game as it was.
#[test]
fn bad_states_are_refused_without_touching_the_game() {
    use mgba_sys::SAVESTATE_ALL;
    let d = tmpdir("badstate");
    let mut core = Rom::Sram.boot(&d.join("game.sav"));
    run(&mut core);
    frames(&mut core, SETTLE);
    // The bare state: the same bytes for the same console state.
    let before = core.save_state(0).unwrap();
    let good = core.save_state(SAVESTATE_ALL).unwrap();
    let mut wrong_magic = good.clone();
    wrong_magic[..4].copy_from_slice(&[0xff; 4]);
    let mut other_game = before.clone();
    // GBASerializedState: the cartridge title (12 bytes) sits after 8
    // bytes of magic and BIOS checksum.
    for b in &mut other_game[8..20] {
        *b = b'X';
    }
    for (what, state) in [
        ("empty", &[][..]),
        ("truncated", &good[..good.len() / 2]),
        ("wrong magic", &wrong_magic[..]),
        ("another game", &other_game[..]),
        ("garbage", &vec![0x5a; good.len()][..]),
    ] {
        let err = core
            .load_state(state, SAVESTATE_ALL)
            .expect_err(what)
            .to_string();
        assert!(err.contains("refused"), "{what}: {err}");
        assert_eq!(core.save_state(0).unwrap(), before, "{what}: game changed");
    }
    // Still fine: it runs, and a good state loads.
    frames(&mut core, 1);
    core.load_state(&good, SAVESTATE_ALL).unwrap();
    assert_eq!(core.save_state(0).unwrap(), before);
    drop(core);
    let _ = fs::remove_dir_all(&d);
}

/// Through the `Core` trait: a snapshot taken, the game moved on, and
/// restored, gives back the same console.
#[test]
fn core_snapshots_round_trip() {
    use crate::cores::Core;
    let d = tmpdir("snapshot");
    let mut core = Rom::Sram.boot(&d.join("game.sav"));
    run(&mut core);
    frames(&mut core, SETTLE);
    assert!(
        core.emulator().starts_with("mGBA 0."),
        "{}",
        core.emulator()
    );
    let before = core.save_state(0).unwrap();
    let snap = core.snapshot().unwrap();
    frames(&mut core, 30);
    assert_ne!(core.save_state(0).unwrap(), before);
    core.restore(&snap).unwrap();
    assert_eq!(core.save_state(0).unwrap(), before);
    assert!(core.restore(&snap[..10]).is_err());
    drop(core);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn rtc_trailer_is_written_and_read_back() {
    let d = tmpdir("rtc");
    let sav = d.join("game.sav");
    // Fresh: the trailer follows the first sync.
    let mut core = Rom::Sram.boot(&sav);
    core.force_rtc();
    run(&mut core);
    frames(&mut core, SETTLE);
    let disk = fs::read(&sav).unwrap();
    assert_eq!(disk.len(), 0x8000 + 16);
    assert_eq!(disk[..0x8000], Rom::Sram.image(1)[..]);
    drop(core);
    // Seed a known time (BCD 2024-01-02, day 2, 03:04:05; 24h control).
    let time = [0x24, 0x01, 0x02, 0x02, 0x03, 0x04, 0x05, 0x40];
    let mut seeded = fs::read(&sav).unwrap();
    seeded[0x8000..0x8008].copy_from_slice(&time);
    fs::write(&sav, &seeded).unwrap();
    let mut core = Rom::Sram.boot(&sav);
    core.force_rtc();
    assert_eq!(core.rtc_regs(), time, "trailer read back");
    let r = run(&mut core);
    assert_eq!(r.boots_after, 2);
    frames(&mut core, SETTLE);
    let disk = fs::read(&sav).unwrap();
    assert_eq!(disk.len(), 0x8000 + 16);
    assert_eq!(disk[..0x8000], Rom::Sram.image(2)[..]);
    assert_eq!(disk[0x8000..0x8008], time, "trailer rewritten");
    drop(core);
    let _ = fs::remove_dir_all(&d);
}

// ---- the link cable (tests/roms/link) ----

/// `KIND_LINK` in `common.h`.
const KIND_LINK: u32 = 6;
/// `ROUNDS` in `link.c`.
const LINK_ROUNDS: u32 = 8;

fn link_rom(name: &str) -> GbaCore {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/roms/link")
        .join(name)
        .with_extension("gba");
    let rom = fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    GbaCore::load(rom, Battery::open(Detached).unwrap(), None).unwrap()
}

#[test]
fn link_cable_carries_every_transfer() {
    linked_transfers("link");
}

fn linked_transfers(rom: &str) {
    let mut link = GbaLink::new(vec![
        ("P1".into(), link_rom(rom)),
        ("P2".into(), link_rom(rom)),
    ])
    .unwrap();
    let done = |l: &GbaLink| {
        (0..2).all(|i| {
            let r = report(l.player(i));
            r.magic == MAGIC && r.state != 0
        })
    };
    let mut n = 0;
    while !done(&link) {
        assert!(
            n < MAX_FRAMES,
            "link didn't finish: {:x?}",
            (0..2).map(|i| report(link.player(i))).collect::<Vec<_>>()
        );
        link.step(PadState::default()).unwrap();
        n += 1;
    }
    for i in 0..2 {
        let r = report(link.player(i));
        assert_eq!(r.state, STATE_PASS, "GBA {}: {r:x?}", i + 1);
        assert_eq!(
            (r.kind, r.id, r.boots_after),
            (KIND_LINK, i as u32, LINK_ROUNDS),
            "GBA {}: {r:x?}",
            i + 1
        );
    }
    assert_eq!(link.stalls(), 0);
    // A frame is the two screens side by side.
    assert_eq!(link.frame().width(), 2 * 240 + 8);
}

/// Back-to-back transfers, as games do them: the link never stalls.
#[test]
fn link_cable_keeps_up_with_bursts() {
    burst("link_burst");
}

/// The same with player 2 in multiplayer mode two seconds before player 1,
/// which waits in 32-bit normal mode meanwhile.
#[test]
fn link_cable_keeps_up_when_player_2_joins_first() {
    burst("link_late");
}

fn burst(name: &str) {
    let rom = || link_rom(name);
    let mut link = GbaLink::new(vec![("P1".into(), rom()), ("P2".into(), rom())]).unwrap();
    let mut n = 0;
    loop {
        let r = report(link.player(0));
        if r.magic == MAGIC && r.state != 0 {
            assert_eq!(r.state, STATE_PASS, "{r:x?}");
            assert_eq!(r.boots_after, 300);
            break;
        }
        assert!(n < MAX_FRAMES, "burst didn't finish: {r:x?}");
        link.step(PadState::default()).unwrap();
        n += 1;
    }
    assert_eq!(link.stalls(), 0, "after {n} frames");
}
