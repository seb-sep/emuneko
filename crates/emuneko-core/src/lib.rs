//! emuneko's emulators, with nothing about how they're shown or played.
//!
//! - [`cores`]: the [`Core`](cores::Core) trait (one frame in: a
//!   [`PadState`](pad::PadState); one frame out: an RGBA8
//!   [`Frame`](cores::Frame) and f32 [`Samples`](cores::Samples)), and the
//!   NES (tetanes, `nes` feature), GBA (mGBA, `gba` feature), SNES (jgenesis
//!   `snes-core`, `snes` feature; opt-in Snes9x via `snes9x`), and Genesis
//!   (jgenesis `genesis-core`, `genesis` feature) cores behind it, and
//!   [`open`](cores::open), which picks one for a ROM.
//! - [`pad`]: per-console button enums and the per-frame button set.
//! - [`saves`]: battery saves, through a [`SaveStore`](saves::SaveStore)
//!   the frontend chooses (a file, browser storage, nothing).
//! - [`snapshot`]: snapshot files (`.ens`): a core's whole state behind
//!   a header saying which console, game and emulator it's for.
//! - [`rom`]: which console a ROM (or a zip holding one) is for.
//! - [`sync`]: keeping the library in step with a bucket (R2/S3), through
//!   [`Files`](sync::Files) and [`Remote`](sync::Remote) the frontend
//!   provides.
//! - [`named`]: enums whose names and docs double as config/CLI values.
//!
//! The terminal frontend (the `emuneko` binary) and the browser frontend
//! (`web/`) are both built on this crate. It builds for
//! `wasm32-unknown-unknown` too (without `snes`); see `web/README.md` for
//! what GBA needs there.

pub mod cores;
pub mod disc;
pub mod named;
pub mod pad;
pub mod rom;
pub mod saves;
pub mod snapshot;
pub mod sync;
