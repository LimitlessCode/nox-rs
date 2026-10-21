//! nox-ig-carousel: stage, validate and post Instagram carousels.
//!
//! A **carousel bundle** is a directory holding the slides of one post plus its
//! caption:
//!
//! ```text
//! ~/Pictures/ig-carousels/demo-piece/
//!   slides/slide-1.png      # 1..=10 images, natural sort (slide-2 before slide-10)
//!   slides/slide-2.png
//!   slides/slide-3.png
//!   caption.txt             # or caption.md / COPY.md / post.conf:caption
//!   post.conf               # optional metadata (see docs/IG-CAROUSEL.md)
//! ```
//!
//! The crate is deliberately standalone: standard library only, no dependency
//! on the chrome (`nox-rs`), and its own `nox-ig` binary. The chrome consumes
//! it through an optional cargo feature, so the feature can be shipped,
//! versioned or dropped on its own.
//!
//! Layering (each module only uses the ones above it):
//!
//! ```text
//! imageinfo  ->  manifest  ->  plan            (pure: no I/O beyond reading files)
//! caption    ->  manifest
//! uitree                                   (pure: parse a uiautomator dump)
//! device     ->  post  ->  bin/nox-ig          (adb / dry-run / fake device)
//! import     ->  manifest                      (copy a render project into the root)
//! ```
//!
//! FROZEN INTERFACE: see `docs/IG-CAROUSEL-INTERFACE.md`. The public names below
//! are what the chrome's pop-out panel and the CLI code against.

pub mod caption;
pub mod device;
pub mod imageinfo;
pub mod import;
pub mod manifest;
pub mod plan;
pub mod post;
pub mod uitree;

pub use plan::{
    validate, Bundle, Issue, Level, Meta, Plan, Slide, ASPECT_HI, ASPECT_LO, MAX_CAPTION_CHARS,
    MAX_HASHTAGS, MAX_SLIDES, TARGET_ASPECT,
};

/// The default watch directory: `~/Pictures/ig-carousels`.
pub fn default_root() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
    std::path::Path::new(&home).join("Pictures").join("ig-carousels")
}
