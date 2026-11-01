//! `emuneko config edit`, through the binary, with a scripted "editor".

use std::path::PathBuf;
use std::process::{Command, Output};

const EXE: &str = env!("CARGO_BIN_EXE_emuneko");

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("emuneko-edit-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `emuneko config edit` with HOME=`home` and the given VISUAL/EDITOR.
fn edit(home: &PathBuf, visual: Option<&str>, editor: &str) -> Output {
    let mut cmd = Command::new(EXE);
    cmd.args(["config", "edit"])
        .env("HOME", home)
        .env("EDITOR", editor)
        .env_remove("VISUAL");
    if let Some(v) = visual {
        cmd.env("VISUAL", v);
    }
    cmd.output().unwrap()
}

#[test]
fn edit_creates_the_defaults_opens_the_editor_and_validates() {
    let home = tmpdir("ok");
    let file = home.join(".emuneko/config.toml");
    // An editor with an argument, to check the variable is split by the
    // shell while the path (with a space in it, below) is not.
    let log = home.join("opened by");
    let out = edit(&home, None, &format!("echo >'{}' editor", log.display()));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("Wrote the default config"), "{text}");
    assert!(text.contains("OK: "), "{text}");
    assert!(file.is_file());
    let opened = std::fs::read_to_string(&log).unwrap();
    assert_eq!(opened.trim(), format!("editor {}", file.display()));

    // Second time: the file is kept, not rewritten.
    std::fs::write(&file, "[graphics]\n").unwrap();
    let out = edit(&home, None, "true");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(!text.contains("Wrote"), "{text}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "[graphics]\n");
}

#[test]
fn edit_reports_what_the_editor_broke_and_visual_wins() {
    let home = tmpdir("bad").join("with space");
    std::fs::create_dir_all(&home).unwrap();
    let file = home.join(".emuneko/config.toml");
    // VISUAL breaks the file; EDITOR would fail if it ran.
    let out = edit(&home, Some("printf '[nope]\\n' >>"), "false");
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("nope"), "{err}");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .ends_with("[nope]\n")
    );

    // A failing editor is an error.
    let out = edit(&home, None, "false");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("false exited"));
}
