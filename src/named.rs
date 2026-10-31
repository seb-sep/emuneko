//! Fieldless enums whose variants are names in the config file or on the
//! command line, documented once.
//!
//! [`named_enum!`] defines such an enum from its `///` doc comments and
//! `Variant = "name"` pairs. It derives serde's `Deserialize` with exactly
//! those names and implements [`Named`], whose [`DOC`](Named::DOC) and
//! [`doc`](Named::doc) are the same doc comments. `emuneko config guide`, the
//! default config file and `--help` all read them from there, so there's no
//! second copy of the text to drift.

/// A fieldless enum of named, documented values (see [`named_enum!`]).
pub trait Named: Copy + Eq + 'static {
    /// The enum's own doc comment.
    const DOC: &'static str;
    /// Every value, in declaration (display) order.
    const ALL: &'static [Self];

    /// Name in the config file / on the command line (= the serde name).
    fn name(self) -> &'static str;
    /// This value's doc comment.
    fn doc(self) -> &'static str;

    /// Case-insensitive lookup by [`name`](Self::name).
    fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        Self::ALL.iter().copied().find(|v| v.name() == name)
    }

    /// Every name, comma-separated.
    fn names() -> String {
        let v: Vec<&str> = Self::ALL.iter().map(|v| v.name()).collect();
        v.join(", ")
    }
}

/// Define a fieldless enum whose doc comments are its [`Named`] docs:
///
/// ```ignore
/// named_enum! {
///     /// Video backend.
///     pub enum RendererMode {
///         /// Kitty graphics if the terminal supports it.
///         Auto = "auto",
///         Kitty = "kitty",
///     }
///     default = Auto;   // optional: implements `Default`
/// }
/// ```
///
/// Derives `Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug` and
/// `serde::Deserialize` (each variant renamed to its name).
macro_rules! named_enum {
    (
        $(#[doc = $tdoc:literal])*
        $vis:vis enum $T:ident {
            $(
                $(#[doc = $doc:literal])*
                $V:ident = $name:literal
            ),* $(,)?
        }
        $(default = $D:ident;)?
    ) => {
        $(#[doc = $tdoc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, ::serde::Deserialize)]
        $vis enum $T {
            $(
                $(#[doc = $doc])*
                #[serde(rename = $name)]
                $V,
            )*
        }

        impl $crate::named::Named for $T {
            const DOC: &'static str = concat!($($tdoc, "\n"),*);
            const ALL: &'static [Self] = &[$($T::$V),*];

            fn name(self) -> &'static str {
                match self {
                    $($T::$V => $name,)*
                }
            }

            fn doc(self) -> &'static str {
                match self {
                    $($T::$V => concat!($($doc, "\n"),*),)*
                }
            }
        }

        $(
            impl Default for $T {
                fn default() -> Self {
                    $T::$D
                }
            }
        )?
    };
}

pub(crate) use named_enum;

/// The lines of a doc comment as written (one leading space stripped).
pub fn doc_lines(doc: &str) -> impl Iterator<Item = &str> {
    doc.lines()
        .map(|l| l.strip_prefix(' ').unwrap_or(l).trim_end())
}

/// A doc comment as one line (for `--help` value lists).
pub fn doc_line(doc: &str) -> String {
    doc_lines(doc)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A clap value parser accepting `T`'s names, with each value's doc as its
/// `--help` text.
pub fn value_parser<T: Named + Send + Sync>() -> impl clap::builder::TypedValueParser<Value = T> {
    use clap::builder::{PossibleValue, PossibleValuesParser, TypedValueParser};
    PossibleValuesParser::new(
        T::ALL
            .iter()
            .map(|v| PossibleValue::new(v.name()).help(doc_line(v.doc()))),
    )
    .map(|s| T::from_name(&s).expect("clap checked the name"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde::de::value::{Error, StrDeserializer};

    named_enum! {
        /// A test enum.
        ///
        /// Second paragraph.
        enum Toy {
            /// The first one.
            One = "one",
            /// Two,
            /// on two lines.
            TwoWords = "two_words",
            Bare = "bare",
        }
        default = Bare;
    }

    #[test]
    fn names_docs_and_serde() {
        assert_eq!(Toy::ALL, &[Toy::One, Toy::TwoWords, Toy::Bare]);
        assert_eq!(Toy::TwoWords.name(), "two_words");
        assert_eq!(Toy::from_name("TWO_WORDS"), Some(Toy::TwoWords));
        assert_eq!(Toy::names(), "one, two_words, bare");
        assert_eq!(
            doc_lines(Toy::DOC).collect::<Vec<_>>(),
            ["A test enum.", "", "Second paragraph."]
        );
        assert_eq!(doc_line(Toy::TwoWords.doc()), "Two, on two lines.");
        assert_eq!(Toy::Bare.doc(), "");
        assert_eq!(Toy::default(), Toy::Bare);
        for &v in Toy::ALL {
            let parsed = Toy::deserialize(StrDeserializer::<Error>::new(v.name())).unwrap();
            assert_eq!(parsed, v);
        }
    }
}
