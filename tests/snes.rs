//! Headless SNES tests on the committed sramcount homebrew, through the
//! binary: a PNG dump, the library (`load`, `play`, `list`) and an SRAM
//! `.sav` that survives (and is read back by) the next run, a copier
//! header, stereo audio at the frontend's rate, and kitty sizing.
#![cfg(feature = "snes")]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const EXE: &str = env!("CARGO_BIN_EXE_emuneko");

fn rom() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/roms/sramcount/sramcount.sfc")
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("emuneko-snes-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run `--dump 60` with `cmd`, returning stderr; panics on failure.
fn dump_with(cmd: &mut Command, png: &Path, extra: &[&str]) -> String {
    let out = cmd
        .args(["--dump", "60", "--dump-size", "64x28", "--dump-png"])
        .arg(png)
        .args(extra)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    assert!(!out.stdout.is_empty());
    err
}

fn emuneko(home: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(EXE)
        .env("HOME", home)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Decode our own PNG writer's output (8-bit RGB, filter 0).
fn read_png(path: &Path) -> (usize, usize, Vec<u8>) {
    let d = std::fs::read(path).unwrap();
    let (w, h) = (
        u32::from_be_bytes(d[16..20].try_into().unwrap()) as usize,
        u32::from_be_bytes(d[20..24].try_into().unwrap()) as usize,
    );
    let mut at = 8;
    let mut idat = Vec::new();
    while at < d.len() {
        let len = u32::from_be_bytes(d[at..at + 4].try_into().unwrap()) as usize;
        if &d[at + 4..at + 8] == b"IDAT" {
            idat.extend_from_slice(&d[at + 8..at + 8 + len]);
        }
        at += 12 + len;
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&idat[..])
        .read_to_end(&mut raw)
        .unwrap();
    let px = raw
        .chunks(w * 3 + 1)
        .flat_map(|r| r[1..].to_vec())
        .collect();
    (w, h, px)
}

/// The (top, bottom) half colors, each channel as 0 or 1.
fn halves(png: &Path) -> ([u8; 3], [u8; 3]) {
    let (w, h, px) = read_png(png);
    assert_eq!((w, h), (256, 224));
    let at = |y: usize| {
        let p = &px[(y * w + w / 2) * 3..][..3];
        [p[0] / 128, p[1] / 128, p[2] / 128]
    };
    (at(20), at(200))
}

const BLUE: [u8; 3] = [0, 0, 1];
/// sramcount's bottom half for boot count & 3.
const COLORS: [[u8; 3]; 4] = [[1, 0, 0], [0, 1, 0], [1, 1, 0], [1, 0, 1]];

#[test]
fn library_load_play_list_round_trip() {
    let dir = tmpdir("lib");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let game = dir.join("SRAM Count.sfc");
    std::fs::copy(rom(), &game).unwrap();
    let (ok, out, err) = emuneko(&home, &["load", game.to_str().unwrap()]);
    assert!(ok, "{err}");
    assert!(out.starts_with("added SRAM Count (snes)"), "{out}");
    let folder = home.join(".emuneko/roms/snes/SRAM Count");
    assert!(folder.join("SRAM Count.sfc").is_file());
    let (_, out, _) = emuneko(&home, &["ls"]);
    assert_eq!(out.trim(), "snes  SRAM Count  no save");
    for boot in 1..=3 {
        let png = dir.join(format!("boot{boot}.png"));
        let err = dump_with(
            Command::new(EXE).env("HOME", &home).args(["play", "sram"]),
            &png,
            &[],
        );
        assert!(
            err.contains("save SRAM 2K") && !err.contains("not kept"),
            "{err}"
        );
        assert_eq!(halves(&png), (BLUE, COLORS[boot & 3]), "boot {boot}");
        let sav = std::fs::read(folder.join("SRAM Count.sav")).unwrap();
        assert_eq!(sav.len(), 2048);
        assert_eq!((sav[0], sav[1]), (boot as u8, 0xA5));
    }
    let (_, out, _) = emuneko(&home, &["list"]);
    assert!(out.starts_with("snes  SRAM Count  save 2 KiB, "), "{out}");
}

#[test]
fn copier_header_smc_with_save_override() {
    let dir = tmpdir("smc");
    let smc = dir.join("count.smc");
    let mut data = vec![0u8; 512];
    data.extend(std::fs::read(rom()).unwrap());
    std::fs::write(&smc, data).unwrap();
    let sav = dir.join("custom.srm");
    for want in &COLORS[1..=2] {
        let png = dir.join("a.png");
        let err = dump_with(
            Command::new(EXE).arg(&smc),
            &png,
            &["--save", sav.to_str().unwrap()],
        );
        assert!(err.contains("save SRAM 2K"), "{err}");
        assert_eq!(halves(&png), (BLUE, *want));
    }
    assert_eq!(&std::fs::read(&sav).unwrap()[..2], &[2, 0xA5]);
}

#[test]
fn audio_and_kitty_report() {
    let dir = tmpdir("wav");
    let wav = dir.join("a.wav");
    let err = dump_with(
        Command::new(EXE).arg(rom()),
        &dir.join("a.png"),
        &["--dump-wav", wav.to_str().unwrap(), "--renderer", "kitty"],
    );
    assert!(err.contains("@ 48000 Hz stereo"), "{err}");
    assert!(err.contains("kitty"), "{err}");
    let d = std::fs::read(&wav).unwrap();
    assert_eq!(u16::from_le_bytes([d[22], d[23]]), 2);
    // 60 frames at ~60.1 fps is ~0.998 s.
    let frames = u32::from_le_bytes(d[40..44].try_into().unwrap()) / 4;
    assert!((47_000..48_500).contains(&frames), "{frames}");
}

#[test]
fn bad_options_are_clear() {
    let out = Command::new(EXE)
        .arg(rom())
        .args(["--dump", "1", "--ntsc"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("NTSC filter only applies to NES"), "{err}");
}
