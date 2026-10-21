//! nox-rs library surface. The binaries (nox-rs, xfer-selftest, ui-shot) all
//! consume these modules; keep the module list and signatures stable.
pub mod console;
pub mod dnd;
pub mod embed;
pub mod hypr;
pub mod icons;
pub mod icons_gen;
/// Instagram carousel uploader panel. Ships with the optional `ig-carousel`
/// feature; the engine itself lives in the separate `nox-ig-carousel` crate.
#[cfg(feature = "ig-carousel")]
pub mod igpost;
pub mod probe;
pub mod queue;
pub mod render;
pub mod settings;
pub mod status;
pub mod transfer;
pub mod types;
pub mod ui;
pub mod x11;
