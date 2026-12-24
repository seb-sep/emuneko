//! Text generated from the config's types: the default config file
//! (`config init`, `config.example.toml`), `config show` and `config guide`.
//!
//! Nothing here describes a setting itself. Commands, buttons and graphics
//! values are documented by the `///` comments on their enums (see
//! [`Named`](emuneko_core::named::Named)), sections by [`SECTIONS`](super::SECTIONS), key names by
//! [`KEY_NAME_HELP`] and the binding rules by [`RULES`].

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;

use super::bindings::defaults_minus;
use super::{
    Binding, CONSOLES_DOC, Config, Console, GRAPHICS, NES, RULES, SNAPSHOTS, SYNC, commands,
    section_doc,
};
use crate::input::keys::{KEY_NAME_HELP, PhysKey, named_keys};
use emuneko_core::named::doc_lines;

/// Column where `config show`'s source comments start.
const MARK_COLUMN: usize = 40;

/// How to rebind keys by editing the file, for the guide.
const CHANGING_CONTROLS: &str = "\
Pad buttons go in [<console>.bind], one section per console (there is no
shared pad section); pause, quit, snapshot and so on go in [commands] and
apply to every console. Only keyboard keys can be bound.

  1. Run `emuneko config show` for the current bindings.
  2. Edit ~/.emuneko/config.toml, creating it if it's missing. It only needs
     the entries that change. If a section is already there, edit it: a
     repeated [section] is an error. Leave the other entries alone.
  3. Run `emuneko config validate`. It exits 1 and lists the problems if
     anything is wrong.
  4. Run `emuneko config show` again and look for \"minus keys the file binds
     elsewhere\". Taking a default key from something else is not an error, so
     `a = \"p\"` leaves pause with no key until you give it another.

Changes apply the next time a game starts.

For example, SNES face buttons on j/k/u/i, and fast-forward on F:

  [commands]
  fast_forward = \"f\"

  [snes.bind]
  y = \"j\"
  b = \"k\"
  x = \"u\"
  a = \"i\"
";

/// The default config file, with comments: what `config init` writes and
/// what `config.example.toml` is.
pub fn default_file(consoles: &[Console]) -> String {
    let mut out = String::new();
    comment(
        &mut out,
        "\
emuneko config: key bindings and graphics. `emuneko config init` writes this
file to ~/.emuneko/config.toml; `--config PATH` reads another one. Every
entry is optional, and this file lists the built-in defaults.
`emuneko config guide` explains every setting, `emuneko config validate`
checks the file and `emuneko config show` prints it merged over the defaults.
",
    );
    out.push_str("#\n");
    comment(&mut out, KEY_NAME_HELP);
    out.push_str("#\n");
    comment(&mut out, RULES);
    out.push('\n');
    out.push_str(&body(&Config::default(), consoles, false).expect("the defaults are valid"));
    out
}

/// Where `config show`'s config came from.
pub enum Source<'a> {
    File(&'a Path),
    /// No file (at this path, if there's a default path at all).
    Missing(Option<&'a Path>),
}

/// `config show`: `cfg` merged over the defaults, as a config file with each
/// value's source in a comment.
pub fn show(cfg: &Config, source: Source, consoles: &[Console]) -> Result<String> {
    let mut out = String::new();
    match source {
        Source::File(p) => comment(
            &mut out,
            &format!(
                "Effective emuneko config: {} merged over the built-in defaults.\n\
                 Each value says whether it's from the file or a default.\n",
                p.display()
            ),
        ),
        Source::Missing(p) => {
            comment(
                &mut out,
                "Effective emuneko config: no config file, so every value is a built-in default.\n",
            );
            if let Some(p) = p {
                comment(&mut out, &format!("(There is no {}.)\n", p.display()));
            }
        }
    }
    out.push('\n');
    out.push_str(&body(cfg, consoles, true)?);
    Ok(out)
}

/// The sections, with each value's source in a comment if `marks`.
fn body(cfg: &Config, consoles: &[Console], marks: bool) -> Result<String> {
    let per: Vec<(&Console, Vec<Binding>)> = consoles
        .iter()
        .map(|c| Ok((c, (c.bindings)(cfg)?)))
        .collect::<Result<_>>()?;
    let mark = |s: String| marks.then_some(s);

    // Keys the file assigns in any section. A pad's defaults only lose the
    // keys taken in [commands] and that pad, but the commands' defaults
    // differ per console, so here they lose all of them: the file this
    // prints is then valid for every console, at worst missing a default.
    let mut taken: HashMap<PhysKey, String> = HashMap::new();
    for b in per.iter().flat_map(|(_, bs)| bs) {
        if let Some(line) = b.line {
            for &k in &b.keys {
                taken
                    .entry(k)
                    .or_insert_with(|| format!("{}, line {line}", b.path));
            }
        }
    }

    let mut out = String::new();
    comment(&mut out, &clean(section_doc("commands")));
    out.push_str("[commands]\n");
    for knob in commands() {
        comment(&mut out, &clean(knob.doc));
        let path = format!("commands.{}", knob.name);
        let from_file = per
            .first()
            .and_then(|(_, bs)| bs.iter().find(|b| b.path == path && b.line.is_some()));
        let (names, source) = match from_file {
            Some(b) => (b.names.clone(), from_line(b.line)),
            None => {
                let r = defaults_minus(knob.defaults, &taken);
                (r.names, default_mark(&r.dropped))
            }
        };
        entry(&mut out, knob.name, &list(&names), mark(source));
    }

    out.push('\n');
    comment(&mut out, &clean(section_doc("graphics")));
    out.push_str("[graphics]\n");
    for s in GRAPHICS {
        comment(&mut out, &clean(s.doc));
        let values = (s.values)();
        let width = values.iter().map(|v| v.0.len()).max().unwrap_or(0) + 4;
        for (v, doc) in values {
            for (i, l) in doc_lines(doc).enumerate() {
                let label = if i == 0 { quote(v) } else { String::new() };
                writeln!(out, "#   {label:width$}{l}").unwrap();
            }
        }
        let (value, source) = match (s.get)(cfg.graphics()) {
            Some((v, line)) => (v, from_line(Some(line))),
            None => ((s.default)(), "default".to_owned()),
        };
        let rendered = if s.is_bool {
            value.to_owned()
        } else {
            quote(value)
        };
        entry(&mut out, s.key, &rendered, mark(source));
    }

    out.push('\n');
    comment(&mut out, &clean(section_doc("snapshots")));
    out.push_str("[snapshots]\n");
    for k in SNAPSHOTS {
        comment(&mut out, &clean(k.doc));
        match (k.get)(cfg.snapshots()) {
            Some((v, line)) => entry(&mut out, k.key, &v, mark(from_line(Some(line)))),
            None => entry(&mut out, k.key, k.default, mark("default".into())),
        }
    }

    out.push('\n');
    comment(&mut out, &clean(section_doc("sync")));
    out.push_str("[sync]\n");
    for k in SYNC {
        comment(&mut out, &clean(k.doc));
        match ((k.get)(cfg.sync()), k.default) {
            (Some((v, line)), _) => entry(&mut out, k.key, &quote(v), mark(from_line(Some(line)))),
            (None, Some(d)) => entry(&mut out, k.key, &quote(d), mark("default".into())),
            // No default: an example, commented out, so the file stays valid.
            (None, None) => {
                let unset = marks.then(|| k.unset.to_owned());
                entry(&mut out, &format!("# {}", k.key), &quote(k.example), unset);
            }
        }
    }

    out.push('\n');
    comment(&mut out, &clean(CONSOLES_DOC));
    for (i, (c, bs)) in per.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        } else {
            out.push_str("#\n");
        }
        if c.name == "nes" {
            comment(&mut out, &clean(section_doc("nes")));
            out.push_str("[nes]\n");
            for k in NES {
                comment(&mut out, &clean(k.doc));
                match (k.get)(cfg.nes()) {
                    Some((v, line)) => entry(&mut out, k.key, &v, mark(from_line(Some(line)))),
                    None => entry(&mut out, k.key, k.default, mark("default".into())),
                }
            }
            out.push('\n');
        }
        comment(&mut out, &clean(c.doc));
        writeln!(out, "[{}.bind]", c.name).unwrap();
        let prefix = format!("{}.bind.", c.name);
        for b in bs.iter().filter(|b| b.path.starts_with(&prefix)) {
            let source = match b.line {
                Some(_) => from_line(b.line),
                None => default_mark(&b.dropped),
            };
            entry(&mut out, b.name, &list(&b.names), mark(source));
        }
    }
    Ok(out)
}

/// `config guide`: every section, key and value, with defaults and rules.
pub fn guide(consoles: &[Console]) -> String {
    let mut out = String::new();
    out.push_str(
        "\
emuneko configuration
=====================

emuneko reads ~/.emuneko/config.toml, or the file given with --config PATH.
It's TOML, and every entry is optional: anything left out keeps its built-in
default. Unknown sections, keys, commands, buttons and values are errors,
reported with their line number, and so is a key bound twice. Command-line
flags override the file, which overrides the defaults.

  emuneko config init       write the default config, with comments
  emuneko config validate   check the file (every console's section, not just one)
  emuneko config show       print the file merged over the defaults, as TOML
  emuneko config edit       open the file in $VISUAL / $EDITOR / vi (interactive)
  emuneko config guide      this text

",
    );

    heading(&mut out, "Changing controls");
    out.push_str(CHANGING_CONTROLS);
    out.push('\n');

    heading(&mut out, "Key names");
    out.push_str(KEY_NAME_HELP);
    out.push_str("\nEvery named key:\n");
    let names: Vec<&str> = named_keys().collect();
    wrap(&mut out, "  ", &names.join(", "));
    out.push('\n');

    heading(&mut out, "Overrides and duplicates");
    out.push_str(RULES);
    out.push_str("\nCtrl+C always quits, whatever the bindings.\n\n");

    heading(&mut out, "[commands]");
    paragraph(&mut out, &clean(section_doc("commands")));
    for k in commands() {
        knob(&mut out, k.name, &list_str(k.defaults), k.doc);
    }

    heading(&mut out, "[graphics]");
    paragraph(&mut out, &clean(section_doc("graphics")));
    for s in GRAPHICS {
        let default = if s.is_bool {
            (s.default)().to_owned()
        } else {
            quote((s.default)())
        };
        knob(&mut out, s.key, &default, s.doc);
        let values = (s.values)();
        if !values.is_empty() {
            let width = values.iter().map(|v| v.0.len()).max().unwrap_or(0) + 4;
            for (v, doc) in values {
                for (i, l) in doc_lines(doc).enumerate() {
                    let label = if i == 0 { quote(v) } else { String::new() };
                    writeln!(out, "      {label:width$}{l}").unwrap();
                }
            }
            out.push('\n');
        }
    }

    heading(&mut out, "[snapshots]");
    paragraph(&mut out, &clean(section_doc("snapshots")));
    for k in SNAPSHOTS {
        knob(&mut out, k.key, k.default, k.doc);
    }

    heading(&mut out, "[sync]");
    paragraph(&mut out, &clean(section_doc("sync")));
    for k in SYNC {
        match k.default {
            Some(d) => knob(&mut out, k.key, &quote(d), k.doc),
            None => {
                writeln!(out, "  {} = {}    (no default)", k.key, quote(k.example)).unwrap();
                for l in doc_lines(k.doc) {
                    writeln!(out, "      {l}").unwrap();
                }
                out.push('\n');
            }
        }
    }

    heading(&mut out, "[<console>] and [<console>.bind]");
    paragraph(&mut out, &clean(CONSOLES_DOC));
    let names: Vec<&str> = consoles.iter().map(|c| c.name).collect();
    writeln!(out, "Consoles: {}.\n", names.join(", ")).unwrap();
    for c in consoles {
        if c.name == "nes" {
            heading(&mut out, "[nes]");
            paragraph(&mut out, &clean(section_doc("nes")));
            for k in NES {
                knob(&mut out, k.key, k.default, k.doc);
            }
        }
        heading(&mut out, &format!("[{}.bind]", c.name));
        paragraph(&mut out, &clean(c.doc));
        for b in (c.buttons)() {
            knob(&mut out, b.name, &list_str(b.defaults), b.doc);
        }
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

// --------------------------------------------------------------------------
// Formatting
// --------------------------------------------------------------------------

/// `text` as `#` comment lines. Doc comments go through [`clean`] first.
fn comment(out: &mut String, text: &str) {
    for l in text.lines() {
        if l.is_empty() {
            out.push_str("#\n");
        } else {
            writeln!(out, "# {l}").unwrap();
        }
    }
}

/// `key = value`, with an aligned `# mark`.
fn entry(out: &mut String, key: &str, value: &str, mark: Option<String>) {
    let line = format!("{key} = {value}");
    match mark {
        Some(m) => {
            let pad = MARK_COLUMN.saturating_sub(line.len()).max(2);
            writeln!(out, "{line}{:pad$}# {m}", "").unwrap();
        }
        None => writeln!(out, "{line}").unwrap(),
    }
}

fn from_line(line: Option<usize>) -> String {
    format!("from file, line {}", line.unwrap_or(0))
}

/// `default`, plus which default keys the file took elsewhere.
fn default_mark(dropped: &[(String, String)]) -> String {
    if dropped.is_empty() {
        return "default".into();
    }
    let d: Vec<String> = dropped
        .iter()
        .map(|(k, by)| format!("{} is in {by}", quote(k)))
        .collect();
    format!(
        "default, minus keys the file binds elsewhere: {}",
        d.join("; ")
    )
}

/// A TOML string.
fn quote(s: &str) -> String {
    toml::Value::String(s.to_owned()).to_string()
}

fn list(names: &[String]) -> String {
    let q: Vec<String> = names.iter().map(|n| quote(n)).collect();
    format!("[{}]", q.join(", "))
}

fn list_str(names: &[&str]) -> String {
    let q: Vec<String> = names.iter().map(|n| quote(n)).collect();
    format!("[{}]", q.join(", "))
}

/// A doc comment's text (see [`doc_lines`]).
fn clean(doc: &str) -> String {
    doc_lines(doc).collect::<Vec<_>>().join("\n")
}

fn heading(out: &mut String, title: &str) {
    writeln!(out, "{title}\n{}", "-".repeat(title.chars().count())).unwrap();
}

fn paragraph(out: &mut String, text: &str) {
    for l in text.lines() {
        writeln!(out, "{l}").unwrap();
    }
    out.push('\n');
}

/// One key: `name = default`, then its doc indented.
fn knob(out: &mut String, name: &str, default: &str, doc: &str) {
    writeln!(out, "  {name} = {default}    (default)").unwrap();
    for l in doc_lines(doc) {
        writeln!(out, "      {l}").unwrap();
    }
    if !doc.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
}

/// Word-wrap `text` at 78 columns with `indent`.
fn wrap(out: &mut String, indent: &str, text: &str) {
    let mut line = String::from(indent);
    for word in text.split(' ') {
        if line.len() > indent.len() && line.len() + 1 + word.len() > 78 {
            writeln!(out, "{line}").unwrap();
            line = String::from(indent);
        }
        if line.len() > indent.len() {
            line.push(' ');
        }
        line.push_str(word);
    }
    writeln!(out, "{line}").unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::consoles;

    #[test]
    fn guide_covers_everything() {
        let g = guide(consoles());
        let has_doc = |doc: &str| doc_lines(doc).all(|l| g.contains(l));
        for k in commands() {
            assert!(!k.doc.trim().is_empty(), "commands.{} has no doc", k.name);
            assert!(g.contains(&format!("  {} = ", k.name)), "{}", k.name);
            assert!(has_doc(k.doc), "{}", k.name);
        }
        for s in GRAPHICS {
            assert!(g.contains(&format!("  {} = ", s.key)), "{}", s.key);
            assert!(has_doc(s.doc), "{}", s.key);
            for (v, doc) in (s.values)() {
                assert!(
                    !doc.trim().is_empty(),
                    "graphics.{} = {v:?} has no doc",
                    s.key
                );
                assert!(g.contains(&quote(v)) && has_doc(doc), "{v}");
            }
        }
        for c in consoles() {
            assert!(!c.doc.trim().is_empty(), "console {} has no doc", c.name);
            assert!(g.contains(&format!("[{}.bind]", c.name)));
            for b in (c.buttons)() {
                assert!(
                    !b.doc.trim().is_empty(),
                    "{}.bind.{} has no doc",
                    c.name,
                    b.name
                );
                assert!(g.contains(&format!("  {} = {}", b.name, list_str(b.defaults))));
                assert!(has_doc(b.doc));
            }
        }
        for k in SNAPSHOTS {
            assert!(
                g.contains(&format!("  {} = ", k.key)),
                "snapshots.{}",
                k.key
            );
            assert!(has_doc(k.doc), "snapshots.{}", k.key);
        }
        for k in SYNC {
            assert!(g.contains(&format!("  {} = ", k.key)), "sync.{}", k.key);
            assert!(has_doc(k.doc), "sync.{}", k.key);
        }
        for (name, doc) in super::super::SECTIONS {
            assert!(g.contains(&format!("[{name}")) && has_doc(doc), "{name}");
        }
        assert!(has_doc(KEY_NAME_HELP) && has_doc(RULES));
    }

    #[test]
    fn default_file_is_the_defaults() {
        let text = default_file(consoles());
        let cfg = Config::parse(&text).unwrap();
        assert!(cfg.problems(consoles()).is_empty());
        // Every value is set explicitly.
        for c in consoles() {
            let bs = (c.bindings)(&cfg).unwrap();
            assert!(bs.iter().all(|b| b.line.is_some()), "{}", c.name);
            let defaults = (c.bindings)(&Config::default()).unwrap();
            for (a, b) in bs.iter().zip(&defaults) {
                assert_eq!((&a.path, &a.keys), (&b.path, &b.keys));
            }
        }
        for s in GRAPHICS {
            assert_eq!((s.get)(cfg.graphics()).map(|v| v.0), Some((s.default)()));
        }
        for k in SNAPSHOTS {
            assert_eq!(
                (k.get)(cfg.snapshots()).map(|v| v.0),
                Some(k.default.into())
            );
        }
        for k in SYNC {
            assert_eq!((k.get)(cfg.sync()).map(|v| v.0), k.default);
        }
        // `show` with no file is the same file, with source marks.
        let shown = show(&Config::default(), Source::Missing(None), consoles()).unwrap();
        assert!(
            shown
                .lines()
                .any(|l| l.starts_with("quit = [\"escape\", \"q\"] ") && l.ends_with(" # default"))
        );
        let strip = |t: &str| -> Vec<String> {
            t.lines()
                .filter(|l| !l.starts_with('#') && !l.is_empty())
                .map(|l| l.split("  #").next().unwrap().trim_end().to_owned())
                .collect()
        };
        assert_eq!(strip(&shown), strip(&text));
    }

    #[test]
    fn show_marks_sources_and_round_trips() {
        let file = "[graphics]\nrenderer = \"halfblock\"\n\n[commands]\npause = [\"F2\", \"p\"]\n\n[gba.bind]\nl = [\"q\", \"u\"]\n";
        let cfg = Config::parse(file).unwrap();
        let out = show(&cfg, Source::File(Path::new("/x/config.toml")), consoles()).unwrap();
        assert!(out.starts_with("# Effective emuneko config: /x/config.toml merged"));
        let line = |key: &str| {
            out.lines()
                .find(|l| l.starts_with(&format!("{key} = ")))
                .unwrap()
                .to_owned()
        };
        assert!(
            line("renderer").contains("\"halfblock\"")
                && line("renderer").ends_with("# from file, line 2")
        );
        assert!(line("kitty_transmit").ends_with("# default"));
        assert!(
            line("pause").starts_with("pause = [\"F2\", \"p\"]")
                && line("pause").ends_with("line 5")
        );
        let quit = line("quit");
        assert!(quit.starts_with("quit = [\"escape\"]"), "{quit}");
        assert!(quit.contains("\"q\" is in gba.bind.l, line 8"), "{quit}");

        // The output is a valid config with the same GBA bindings and graphics.
        let again = Config::parse(&out).unwrap();
        assert!(again.problems(consoles()).is_empty());
        use emuneko_core::cores::{gba::GbaButton, nes::NesButton};
        assert_eq!(
            again.keymap::<GbaButton>().unwrap(),
            cfg.keymap::<GbaButton>().unwrap()
        );
        assert_eq!(again.renderer(), cfg.renderer());
        // NES only loses `q` for quit (it's a default there, but not in GBA).
        let nes = again.keymap::<NesButton>().unwrap();
        assert_eq!(nes.get(PhysKey::Char('q')), None);
        assert_eq!(
            nes.get(PhysKey::Escape),
            cfg.keymap::<NesButton>().unwrap().get(PhysKey::Escape)
        );
    }

    #[test]
    fn show_fails_on_bad_bindings() {
        let cfg = Config::parse("[nes.bind]\na = \"m\"\nb = \"m\"\n").unwrap();
        assert!(show(&cfg, Source::Missing(None), consoles()).is_err());
    }
}
