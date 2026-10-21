//! `Plan`: the validated, ordered unit of work the poster executes.
//!
//! This module is pure: it owns the types and the *rules*, and touches the disk
//! only to read a marker file. `manifest` builds a `Bundle`; `plan()` turns a
//! good `Bundle` into a `Plan` (or refuses with the list of errors).

use std::path::{Path, PathBuf};

/// Hard limits enforced before anything touches the phone.
pub const MAX_SLIDES: usize = 10;
pub const MAX_CAPTION_CHARS: usize = 2200;
pub const MAX_HASHTAGS: usize = 30;
/// Instagram's feed window is 4:5 (0.8) to 1.91:1. A little slack is allowed so
/// a 1080x1350 export that rounds to 1079x1350 still passes; the exact 4:5
/// target is only a warning, because a square or a wide carousel is legal.
pub const ASPECT_LO: f64 = 0.79;
pub const ASPECT_HI: f64 = 1.92;
/// The ratio the `ig-carousel` skill renders (1080x1350).
pub const TARGET_ASPECT: f64 = 0.8;

/// How bad a problem is. `Error` blocks posting; `Warn` is shown but postable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Warn,
    Error,
}

/// One validation finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub level: Level,
    pub msg: String,
}

impl Issue {
    pub fn error(msg: impl Into<String>) -> Issue {
        Issue {
            level: Level::Error,
            msg: msg.into(),
        }
    }
    pub fn warn(msg: impl Into<String>) -> Issue {
        Issue {
            level: Level::Warn,
            msg: msg.into(),
        }
    }
    pub fn is_error(&self) -> bool {
        self.level == Level::Error
    }
}

/// One slide, as found on disk. `w`/`h` come from the PNG/JPEG header, not from
/// a decoder: `imageinfo` sniffs them so the crate stays dependency free.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slide {
    pub path: String,
    pub name: String,
    pub w: u32,
    pub h: u32,
}

impl Slide {
    /// width / height, or 0.0 when the header was unreadable.
    pub fn aspect(&self) -> f64 {
        if self.h == 0 {
            0.0
        } else {
            self.w as f64 / self.h as f64
        }
    }
}

/// Optional `post.conf` metadata. Every key is optional; unknown keys are kept
/// out of the plan on purpose (a typo must not silently change behaviour).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    /// Android user that owns the Instagram profile ("0" on the Pixel).
    pub user: Option<String>,
    /// Share target: "instagram" (default) or "chooser".
    pub app: Option<String>,
    /// MIME type for the SEND_MULTIPLE intent (default "image/*").
    pub mime: Option<String>,
    /// Posted as a comment right after the post, not in the caption.
    pub first_comment: Option<String>,
    /// Per-slide alt text, in slide order. Index beyond `slides.len()` is ignored.
    pub alt: Vec<String>,
}

/// A discovered bundle: slides + caption + metadata + the issues found while
/// loading it. `Bundle::ok()` is the gate the UI and the CLI both read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub dir: String,
    /// directory slug, lowercased `[a-z0-9-]`, used for the marker + evidence dir
    pub id: String,
    pub slides: Vec<Slide>,
    pub caption: String,
    /// where the caption came from: "caption.txt", "COPY.md", "post.conf", ...
    pub caption_source: String,
    pub meta: Meta,
    pub issues: Vec<Issue>,
}

impl Bundle {
    pub fn ok(&self) -> bool {
        !self.issues.iter().any(Issue::is_error)
    }
    pub fn errors(&self) -> impl Iterator<Item = &Issue> {
        self.issues.iter().filter(|i| i.is_error())
    }
    pub fn warnings(&self) -> impl Iterator<Item = &Issue> {
        self.issues.iter().filter(|i| !i.is_error())
    }
}

/// A validated bundle plus the resolved knobs the poster needs. Only `plan()`
/// makes one, so a `Plan` is always safe to post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub bundle: Bundle,
    /// Android user id, or "" for "the user the phone is already on"
    pub user: String,
    /// "instagram" | "chooser"
    pub app: String,
    pub mime: String,
    pub caption: String,
    /// Hashtags found in the caption, deduplicated, lowercased.
    pub hashtags: Vec<String>,
    pub first_comment: Option<String>,
}

impl Plan {
    pub fn slides(&self) -> &[Slide] {
        &self.bundle.slides
    }
    pub fn id(&self) -> &str {
        &self.bundle.id
    }
    pub fn dir(&self) -> &str {
        &self.bundle.dir
    }
    /// Caption length in characters (not bytes): Instagram counts characters.
    pub fn caption_chars(&self) -> usize {
        self.caption.chars().count()
    }
    /// `<bundle>/.nox-posted`, written ONLY after "Post shared" was seen.
    pub fn posted_marker(&self) -> PathBuf {
        posted_marker_for(&self.bundle.dir)
    }
    pub fn is_posted(&self) -> bool {
        is_posted_dir(&self.bundle.dir)
    }
    /// Body of the marker file (one `key=value` per line, no JSON dependency).
    pub fn marker_contents(&self, ts_unix: u64, run: &str) -> String {
        format!(
            "bundle={}\nposted={}\nslides={}\ncaption_sha={}\nrun={}\n",
            self.bundle.id,
            ts_unix,
            self.bundle.slides.len(),
            short_sha(&self.caption),
            run
        )
    }
}

/// `<dir>/.nox-posted`
pub fn posted_marker_for(dir: &str) -> PathBuf {
    Path::new(dir).join(".nox-posted")
}

/// True when a bundle directory already carries the posted marker.
pub fn is_posted_dir(dir: &str) -> bool {
    posted_marker_for(dir).is_file()
}

/// Read a marker file back into `(key, value)` pairs. Unreadable -> empty.
pub fn read_marker(dir: &str) -> Vec<(String, String)> {
    let Ok(s) = std::fs::read_to_string(posted_marker_for(dir)) else {
        return Vec::new();
    };
    s.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

/// FNV-1a, hex, first 8 chars: enough to notice that a caption changed since
/// the marker was written. Not a security hash.
pub fn short_sha(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")[..8].to_string()
}

// ------------------------------------------------------------------- rules

/// Everything that can be checked without a phone. `manifest::load` calls this
/// after it has filled in slides + caption; `plan()` calls it again so a
/// hand-rolled `Bundle` cannot bypass the rules.
pub fn validate(b: &Bundle) -> Vec<Issue> {
    let mut out = Vec::new();

    // slides
    if b.slides.is_empty() {
        out.push(Issue::error("no slides: expected 1 to 10 images in slides/"));
    } else if b.slides.len() > MAX_SLIDES {
        out.push(Issue::error(format!(
            "{} slides: Instagram carousels allow at most {MAX_SLIDES}",
            b.slides.len()
        )));
    }
    if b.slides.len() == 1 {
        out.push(Issue::warn(
            "single slide: this posts as a photo, not a carousel",
        ));
    }
    for s in &b.slides {
        if s.w == 0 || s.h == 0 {
            out.push(Issue::error(format!(
                "{}: unreadable PNG/JPEG header (is it a real image?)",
                s.name
            )));
            continue;
        }
        let a = s.aspect();
        if !(ASPECT_LO..=ASPECT_HI).contains(&a) {
            out.push(Issue::error(format!(
                "{}: {}x{} is {a:.2}:1, outside Instagram's {ASPECT_LO}..{ASPECT_HI} feed range",
                s.name, s.w, s.h
            )));
        } else if (a - TARGET_ASPECT).abs() > 0.02 {
            out.push(Issue::warn(format!(
                "{}: {}x{} is {a:.2}:1, not 4:5 (0.80) - Instagram may crop it",
                s.name, s.w, s.h
            )));
        }
    }
    let mut names: Vec<&str> = b.slides.iter().map(|s| s.name.as_str()).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    if names.len() != before {
        out.push(Issue::error("duplicate slide filenames"));
    }

    // caption
    let cap = b.caption.trim();
    if cap.is_empty() {
        out.push(Issue::error("empty caption: put the caption in caption.txt or COPY.md"));
    } else {
        let n = cap.chars().count();
        if n > MAX_CAPTION_CHARS {
            out.push(Issue::error(format!(
                "caption is {n} characters; Instagram allows {MAX_CAPTION_CHARS}"
            )));
        }
    }
    let tags = crate::caption::hashtags(&b.caption);
    if tags.len() > MAX_HASHTAGS {
        out.push(Issue::error(format!(
            "{} hashtags; Instagram allows {MAX_HASHTAGS} per post",
            tags.len()
        )));
    }

    // metadata
    if let Some(u) = &b.meta.user {
        if u.parse::<u32>().is_err() {
            out.push(Issue::error(format!(
                "post.conf user='{u}' is not an Android user id (expected 0, 10, ...)"
            )));
        }
    }
    if let Some(a) = &b.meta.app {
        if a != "instagram" && a != "chooser" {
            out.push(Issue::error(format!(
                "post.conf app='{a}' must be instagram or chooser"
            )));
        }
    }
    if b.meta.alt.len() > b.slides.len() {
        out.push(Issue::warn(format!(
            "{} alt texts for {} slides; extras are ignored",
            b.meta.alt.len(),
            b.slides.len()
        )));
    }
    out.sort_by(|a, b| b.level.cmp(&a.level));
    out
}

/// Turn a bundle into a postable plan, or hand back the blocking issues.
/// `user` overrides `post.conf`'s `user` (CLI flag / app config win).
pub fn plan(b: Bundle, user: Option<&str>) -> Result<Plan, Vec<Issue>> {
    let mut issues = validate(&b);
    issues.extend(b.issues.iter().cloned());
    let errs: Vec<Issue> = issues.iter().filter(|i| i.is_error()).cloned().collect();
    if !errs.is_empty() {
        return Err(issues);
    }
    // An EMPTY user means "whatever the phone is on". Planning never assumes a
    // profile: switching Android users is somebody's live session, so it only
    // ever happens when a human names the user (see `post::Options::allow_switch`).
    let user = user
        .map(|s| s.to_string())
        .or_else(|| b.meta.user.clone())
        .unwrap_or_default();
    let app = b
        .meta
        .app
        .clone()
        .unwrap_or_else(|| "instagram".to_string());
    let mime = b
        .meta
        .mime
        .clone()
        .unwrap_or_else(|| "image/*".to_string());
    let caption = crate::caption::clean(&b.caption);
    let hashtags = crate::caption::hashtags(&caption);
    let first_comment = b
        .meta
        .first_comment
        .clone()
        .filter(|s| !s.trim().is_empty());
    Ok(Plan {
        bundle: b,
        user,
        app,
        mime,
        caption,
        hashtags,
        first_comment,
    })
}
