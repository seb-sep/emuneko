//! Controller state: each console's button enum implements [`PadButton`],
//! and [`PadState`] is the set held during one frame. Frontends turn their
//! own input (terminal keys, browser events, touch) into a `PadState`.

use std::fmt::Debug;
use std::hash::Hash;
use std::marker::PhantomData;

use serde::de::DeserializeOwned;

use crate::named::Named;

/// One console's buttons: a [`named_enum!`](crate::named::named_enum) whose
/// names are its config names and whose doc comments are the guide text.
pub trait PadButton: Named + Ord + Hash + Debug + DeserializeOwned + Send + Sync {
    /// Console name, used for its config section `[bind.<CONSOLE>]`.
    const CONSOLE: &'static str;

    /// Short label for the status line.
    fn label(self) -> &'static str;
    /// Built-in key names.
    fn default_keys(self) -> &'static [&'static str];

    fn bit(self) -> u32 {
        let i = Self::ALL.iter().position(|b| *b == self).unwrap();
        debug_assert!(i < 32, "at most 32 buttons");
        1 << i
    }
}

/// Held buttons of one console.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PadState<B> {
    bits: u32,
    _b: PhantomData<B>,
}

impl<B> Default for PadState<B> {
    fn default() -> Self {
        PadState {
            bits: 0,
            _b: PhantomData,
        }
    }
}

impl<B: PadButton> PadState<B> {
    pub fn insert(&mut self, b: B) {
        self.bits |= b.bit();
    }

    pub fn contains(self, b: B) -> bool {
        self.bits & b.bit() != 0
    }

    /// Compact display like `← ↑ A B` for the status line.
    pub fn display(self) -> String {
        let s: Vec<&str> = B::ALL
            .iter()
            .filter(|b| self.contains(**b))
            .map(|b| b.label())
            .collect();
        if s.is_empty() {
            "-".into()
        } else {
            s.join(" ")
        }
    }
}
