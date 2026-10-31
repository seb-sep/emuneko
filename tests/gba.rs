//! Headless GBA tests on the committed flashcount homebrew: PNG dumps and a
//! `.sav` that survives (and is read back by) the next run.
#![cfg(feature = "gba")]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const EXE: &str = env!("CARGO_BIN_EXE_emuneko");

fn rom(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/roms/flashcount")
        .join(name)
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("emuneko-gba-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run `--dump`, returning stderr; panics on failure.
fn dump(rom: &Path, png: &Path, extra: &[&str]) -> String {
    let out = Command::new(EXE)
        .arg(rom)
        .args(["--dump", "60", "--dump-size", "60x20", "--dump-png"])
        .arg(png)
        .args(extra)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    assert!(!out.stdout.is_empty());
    err
}

/// Decode our own PNG writer's output (8-bit RGB, filter 0) to rows of RGB.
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

/// Bars drawn on row `y` in color `pred`.
fn bars(png: &Path, y: usize, pred: fn(&[u8]) -> bool) -> usize {
    let (w, h, px) = read_png(png);
    assert_eq!((w, h), (240, 160));
    let row = &px[y * w * 3..(y + 1) * w * 3];
    let on: Vec<bool> = row.chunks(3).map(pred).collect();
    on.windows(2).filter(|p| !p[0] && p[1]).count() + usize::from(on[0])
}

fn green(p: &[u8]) -> bool {
    p[0] < 64 && p[1] > 192 && p[2] < 64
}

fn yellow(p: &[u8]) -> bool {
    p[0] > 192 && p[1] > 192 && p[2] < 64
}

#[test]
fn flash64_save_round_trip() {
    let dir = tmpdir("64");
    let game = dir.join("fc.gba");
    std::fs::copy(rom("flashcount_64k.gba"), &game).unwrap();
    for boot in 0..3 {
        let png = dir.join(format!("boot{boot}.png"));
        let err = dump(&game, &png, &[]);
        let want = if boot == 0 {
            "save flash 64K (from ROM ID)"
        } else {
            "save flash 64K (from .sav size)"
        };
        assert!(err.contains(want), "{err}");
        assert_eq!(bars(&png, 40, green), boot, "boot {boot}");
        let sav = std::fs::read(dir.join("fc.sav")).unwrap();
        assert_eq!(sav.len(), 64 * 1024);
        assert_eq!(sav[0], boot as u8 + 1);
    }
}

#[test]
fn flash128_banks_and_save_override() {
    let dir = tmpdir("128");
    let sav = dir.join("custom.sav");
    let png = dir.join("a.png");
    for boot in 0..2 {
        dump(
            &rom("flashcount_128k.gba"),
            &png,
            &["--save", sav.to_str().unwrap()],
        );
        assert_eq!(bars(&png, 40, green), boot);
        assert_eq!(bars(&png, 120, yellow), boot);
    }
    let data = std::fs::read(&sav).unwrap();
    assert_eq!(data.len(), 128 * 1024);
    assert_eq!((data[0], data[0x10000]), (2, 2));
    // Nothing was written next to the committed ROM.
    assert!(!rom("flashcount_128k.sav").exists());
}

#[test]
fn wav_dump_is_stereo_48k() {
    let dir = tmpdir("wav");
    let wav = dir.join("a.wav");
    let err = dump(
        &rom("flashcount_64k.gba"),
        &dir.join("a.png"),
        &[
            "--save",
            dir.join("a.sav").to_str().unwrap(),
            "--dump-wav",
            wav.to_str().unwrap(),
        ],
    );
    assert!(err.contains("@ 48000 Hz stereo"), "{err}");
    let d = std::fs::read(&wav).unwrap();
    assert_eq!(u16::from_le_bytes([d[22], d[23]]), 2); // channels
    assert_eq!(u32::from_le_bytes(d[24..28].try_into().unwrap()), 48_000);
    // 60 frames at ~59.73 fps is ~1.005 s.
    let frames = u32::from_le_bytes(d[40..44].try_into().unwrap()) / 4;
    assert!((47_500..48_500).contains(&frames), "{frames}");
}

#[test]
fn bad_files_have_clear_errors() {
    let dir = tmpdir("err");
    let run = |p: &Path, extra: &[&str]| {
        let out = Command::new(EXE)
            .arg(p)
            .args(["--dump", "1"])
            .args(extra)
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let txt = dir.join("notes.txt");
    std::fs::write(&txt, "hello").unwrap();
    assert!(run(&txt, &[]).contains("can't tell which console"));
    let fake = dir.join("fake.gba");
    std::fs::write(&fake, vec![0u8; 4096]).unwrap();
    assert!(run(&fake, &[]).contains("not a GBA ROM"));
    assert!(
        !dir.join("fake.sav").exists(),
        "no .sav left behind for a bad ROM"
    );
    assert!(run(&rom("flashcount_64k.gba"), &["--ntsc"]).contains("--ntsc only applies to NES"));
}
