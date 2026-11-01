//! A clap parser for [`Named`] enums (see `emuneko_core::named`).

use emuneko_core::named::{Named, doc_line};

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
