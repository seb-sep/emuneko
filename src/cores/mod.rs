//! What ties the cores to the config: the consoles whose `[bind.*]`
//! sections exist, and resolving a console's key map.

use std::sync::LazyLock;

use anyhow::Result;
use emuneko_core::pad::PadButton;
use emuneko_core::rom::{self, WithButtons};

use crate::config::{Config, Console};
use crate::input::Keymap;

/// Every console emuneko knows (from `emuneko_core::rom::Console`, whether
/// or not this build can play it): its `[bind.<name>]` section is accepted
/// and checked even when another console is running.
pub fn consoles() -> &'static [Console] {
    static ALL: LazyLock<Vec<Console>> = LazyLock::new(|| {
        use emuneko_core::named::Named;
        struct Of;
        impl WithButtons for Of {
            type Output = Console;
            fn with<B: PadButton>(self, _: rom::Console) -> Console {
                Console::of::<B>()
            }
        }
        rom::Console::ALL
            .iter()
            .map(|c| c.with_buttons(Of))
            .collect()
    });
    &ALL
}

/// Resolve `cfg` for console `B`, after rejecting unknown `[bind.*]`
/// sections and checking every known console's bindings.
/// Resolved keymap and binding list for console `B` from `cfg`.
pub fn bindings<B: PadButton>(cfg: &Config) -> Result<(Keymap<B>, Vec<crate::config::Binding>)> {
    cfg.check(consoles())?;
    cfg.bindings::<B>()
}

#[cfg(test)]
pub fn keymap<B: PadButton>(cfg: &Config) -> Result<Keymap<B>> {
    Ok(bindings::<B>(cfg)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::keys::PhysKey;
    use crate::input::{Action, Command};
    use emuneko_core::cores::{gba, nes, snes};
    use nes::NesButton;

    fn nes(toml: &str) -> Result<Keymap<NesButton>> {
        keymap(&Config::parse(toml)?)
    }

    fn err(toml: &str) -> String {
        format!("{:#}", nes(toml).unwrap_err())
    }

    #[test]
    fn defaults_are_valid() {
        assert!(Config::default().problems(consoles()).is_empty());
    }

    #[test]
    fn example_file_is_defaults() {
        let text = include_str!("../../config.example.toml");
        assert_eq!(nes(text).unwrap(), nes("").unwrap());
        let gba = |t: &str| keymap::<gba::GbaButton>(&Config::parse(t).unwrap()).unwrap();
        assert_eq!(gba(text), gba(""));
        let snes = |t: &str| keymap::<snes::SnesButton>(&Config::parse(t).unwrap()).unwrap();
        assert_eq!(snes(text), snes(""));
        let cfg = Config::parse(text).unwrap();
        assert!(cfg.problems(consoles()).is_empty());
        for c in consoles() {
            assert!(text.contains(&format!("[{}.bind]", c.name)), "{}", c.name);
        }
        assert!(text.contains("[graphics]\n"));
        assert_eq!(cfg.renderer(), Some(crate::graphics::RendererMode::Auto));
        // It's exactly what `emuneko config init` writes.
        assert_eq!(
            text,
            crate::config::doc::default_file(consoles()),
            "config.example.toml is stale: regenerate it with \
             `cargo run -- config init --force --config config.example.toml`"
        );
    }

    #[test]
    fn nes_section() {
        let km = nes("[commands]\npause = \"x\"\n[nes.bind]\nstart = \"p\"\n").unwrap();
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
        let toml = "[gba.bind]\nl = [\"q\", \"u\"]\nr = \"e\"\n";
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
    fn snes_defaults() {
        let km = keymap::<snes::SnesButton>(&Config::default()).unwrap();
        let b = |c| km.get(PhysKey::Char(c));
        use snes::SnesButton as S;
        for (k, want) in [
            ('x', S::A),
            ('z', S::B),
            ('i', S::X),
            ('u', S::Y),
            ('y', S::L),
            ('o', S::R),
        ] {
            assert_eq!(b(k), Some(Action::Button(want)), "{k}");
        }
        assert_eq!(b('q'), Some(Action::Command(Command::Quit)));
    }

    #[test]
    fn unknown_console() {
        let e = err("[commands]\n[genesis.bind]\na = \"x\"\n");
        assert!(
            e.contains("unknown console `genesis`")
                && e.contains("line 2")
                && e.contains("`nes`, `gba`, `snes`, `ps1`"),
            "{e}"
        );
    }

    #[test]
    fn bad_nes_button() {
        let e = err("[nes.bind]\njump = \"x\"\n");
        assert!(
            e.contains("line 2") && e.contains("unknown variant `jump`, expected one of `up`"),
            "{e}"
        );
    }
}
