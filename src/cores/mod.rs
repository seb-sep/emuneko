//! The cores, from `emuneko_core::cores`, plus what ties them to the config:
//! the console registry and resolving a console's key map.

use anyhow::Result;

use crate::config::{Config, Console};
use crate::input::{Keymap, PadButton};

pub use emuneko_core::cores::*;

// --------------------------------------------------------------------------
// Console registry
// --------------------------------------------------------------------------

/// Every console the config knows: its `[bind.<name>]` section is accepted
/// and checked even when another console is running. Adding one here is all
/// the config needs.
pub const CONSOLES: &[Console] = &[
    Console::of::<nes::NesButton>(),
    Console::of::<gba::GbaButton>(),
];

/// Resolve `cfg` for console `B`, after rejecting unknown `[bind.*]`
/// sections and checking every known console's bindings.
pub fn keymap<B: PadButton>(cfg: &Config) -> Result<Keymap<B>> {
    cfg.check(CONSOLES)?;
    cfg.keymap::<B>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::keys::PhysKey;
    use crate::input::{Action, Command};
    use nes::NesButton;

    fn nes(toml: &str) -> Result<Keymap<NesButton>> {
        keymap(&Config::parse(toml)?)
    }

    fn err(toml: &str) -> String {
        format!("{:#}", nes(toml).unwrap_err())
    }

    #[test]
    fn defaults_are_valid() {
        assert!(Config::default().problems(CONSOLES).is_empty());
    }

    #[test]
    fn example_file_is_defaults() {
        let text = include_str!("../../config.example.toml");
        assert_eq!(nes(text).unwrap(), nes("").unwrap());
        let gba = |t: &str| keymap::<gba::GbaButton>(&Config::parse(t).unwrap()).unwrap();
        assert_eq!(gba(text), gba(""));
        let cfg = Config::parse(text).unwrap();
        assert!(cfg.problems(CONSOLES).is_empty());
        for c in CONSOLES {
            assert!(text.contains(&format!("[bind.{}]", c.name)), "{}", c.name);
        }
        assert!(text.contains("[graphics]\n"));
        assert_eq!(cfg.renderer(), Some(crate::graphics::RendererMode::Auto));
        // It's exactly what `emuneko config init` writes.
        assert_eq!(
            text,
            crate::config::doc::default_file(CONSOLES),
            "config.example.toml is stale: regenerate it with \
             `cargo run -- config init --force --config config.example.toml`"
        );
    }

    #[test]
    fn nes_section() {
        let km = nes("[commands]\npause = \"x\"\n[bind.nes]\nstart = \"p\"\n").unwrap();
        assert_eq!(
            km.get(PhysKey::Char('x')),
            Some(Action::Command(Command::Pause))
        );
        assert_eq!(
            km.get(PhysKey::Char('p')),
            Some(Action::Button(NesButton::Start))
        );
        assert_eq!(
            km.get(PhysKey::Char('k')),
            Some(Action::Button(NesButton::A))
        );
    }

    #[test]
    fn gba_section() {
        // The README's example: assigning `q` to L takes it from quit.
        let toml = "[bind.gba]\nl = [\"q\", \"u\"]\nr = \"e\"\n";
        let km = keymap::<gba::GbaButton>(&Config::parse(toml).unwrap()).unwrap();
        let b = |c| km.get(PhysKey::Char(c));
        assert_eq!(b('q'), Some(Action::Button(gba::GbaButton::L)));
        assert_eq!(b('e'), Some(Action::Button(gba::GbaButton::R)));
        assert_eq!(b('c'), None); // L's other default is replaced
        assert_eq!(b('k'), Some(Action::Button(gba::GbaButton::A)));
        // The NES section is still checked, and q stays quit there.
        assert_eq!(
            nes(toml).unwrap().get(PhysKey::Char('q')),
            Some(Action::Command(Command::Quit))
        );
    }

    #[test]
    fn unknown_console() {
        let e = err("[commands]\n[bind.snes]\na = \"x\"\n");
        assert!(
            e.contains("unknown console `snes`")
                && e.contains("line 2")
                && e.contains("`nes`, `gba`"),
            "{e}"
        );
    }

    #[test]
    fn bad_nes_button() {
        let e = err("[bind.nes]\njump = \"x\"\n");
        assert!(
            e.contains("line 2") && e.contains("unknown variant `jump`, expected one of `up`"),
            "{e}"
        );
    }
}
