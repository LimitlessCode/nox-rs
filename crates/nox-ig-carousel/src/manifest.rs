//! Bundle discovery: turn a directory on disk into a validated `Bundle`.
//!
//! A bundle is a directory under the watch root (`~/Pictures/ig-carousels/`).
//! Slides live in `slides/` (or, when that directory does not exist, directly in
//! the bundle), are filtered to real image files, and are ordered by a natural
//! sort so `slide-2.png` sorts before `slide-10.png`.
//!
//! `load()` never fails on bad content: it fills `Bundle::issues` and leaves the
//! caller to decide (`Bundle::ok()`). Only an unreadable directory is an `Err`.

use crate::plan::{Bundle, Meta, Slide};
use std::path::{Path, PathBuf};

/// The default watch root, `~/Pictures/ig-carousels` (also `NOX_IG_ROOT`).
pub fn default_root() -> PathBuf {
    if let Ok(p) = std::env::var("NOX_IG_ROOT") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    crate::default_root()
}

/// Load ONE bundle directory. Powers the CLI, the panel and `import`.
pub fn load(dir: &str) -> Result<Bundle, String> {
    // Only an unreadable/missing directory is an error; everything else is an issue.
    std::fs::read_dir(dir).map_err(|e| format!("{dir}: {e}"))?;

    let slides: Vec<Slide> = slide_files(dir)
        .into_iter()
        .map(|p| {
            let path = p.to_string_lossy().into_owned();
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            // A broken header is not fatal here: plan::validate turns (0, 0) into an issue.
            let (w, h) = crate::imageinfo::dimensions(&path).unwrap_or((0, 0));
            Slide {
                path,
                name,
                w,
                h,
            }
        })
        .collect();

    let mut issues = Vec::new();
    let (caption, caption_source) = match crate::caption::read_caption(dir) {
        Ok(pair) => pair,
        Err(_) => {
            issues.push(crate::plan::Issue::error(
                "no caption file: put the caption in caption.txt, caption.md or COPY.md",
            ));
            (String::new(), String::new())
        }
    };

    let mut bundle = Bundle {
        dir: dir.to_string(),
        id: bundle_id(dir),
        slides,
        caption,
        caption_source,
        meta: read_meta(dir),
        issues: Vec::new(),
    };
    issues.extend(crate::plan::validate(&bundle));
    issues.sort_by(|a, b| b.level.cmp(&a.level));
    bundle.issues = issues;
    Ok(bundle)
}

/// Every immediate subdirectory of `root` that looks like a bundle, sorted by
/// id. A missing root is an empty list, never an error.
pub fn discover(root: &str) -> Vec<Bundle> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<Bundle> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| !slide_files(&e.path().to_string_lossy()).is_empty())
        .filter_map(|e| load(&e.path().to_string_lossy()).ok())
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// The image files of a bundle, natural-sorted: `slides/` when it exists,
/// otherwise the bundle root itself.
pub fn slide_files(dir: &str) -> Vec<PathBuf> {
    let root = Path::new(dir);
    let slides_dir = root.join("slides");
    let scan = if slides_dir.is_dir() {
        slides_dir
    } else {
        root.to_path_buf()
    };
    let Ok(rd) = std::fs::read_dir(&scan) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && crate::imageinfo::is_image_path(&p.to_string_lossy()))
        .collect();
    out.sort_by(|a, b| {
        let na = a.file_name().map(|n| n.to_string_lossy().into_owned());
        let nb = b.file_name().map(|n| n.to_string_lossy().into_owned());
        natural_cmp(
            na.as_deref().unwrap_or(""),
            nb.as_deref().unwrap_or(""),
        )
        .then_with(|| a.cmp(b))
    });
    out
}

/// Directory name -> a marker/evidence-safe id: lowercase, `[a-z0-9-]`, runs of
/// other characters collapsed to `-`, trimmed, max 48 chars.
pub fn bundle_id(dir: &str) -> String {
    let name = Path::new(dir)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(ch.to_ascii_lowercase());
        } else {
            dash = true;
        }
    }
    out.truncate(48);
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "bundle".to_string()
    } else {
        out
    }
}

/// Natural ordering of two filenames: digit runs compare numerically, the rest
/// compares case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let av: Vec<char> = a.chars().collect();
    let bv: Vec<char> = b.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < av.len() && j < bv.len() {
        if av[i].is_ascii_digit() && bv[j].is_ascii_digit() {
            let mut ie = i;
            while ie < av.len() && av[ie].is_ascii_digit() {
                ie += 1;
            }
            let mut je = j;
            while je < bv.len() && bv[je].is_ascii_digit() {
                je += 1;
            }
            let na: String = av[i..ie].iter().collect();
            let nb: String = bv[j..je].iter().collect();
            let ta = na.trim_start_matches('0');
            let tb = nb.trim_start_matches('0');
            let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if o != Ordering::Equal {
                return o;
            }
            i = ie;
            j = je;
        } else {
            let la = av[i].to_ascii_lowercase();
            let lb = bv[j].to_ascii_lowercase();
            let o = la.cmp(&lb);
            if o != Ordering::Equal {
                return o;
            }
            i += 1;
            j += 1;
        }
    }
    (av.len() - i).cmp(&(bv.len() - j))
}

/// Parse `post.conf` (key = value, `#` comments, blank lines ignored).
/// Unknown keys are ignored; `alt` may be repeated, in slide order.
pub fn read_meta(dir: &str) -> Meta {
    let Ok(text) = std::fs::read_to_string(Path::new(dir).join("post.conf")) else {
        return Meta::default();
    };
    let mut meta = Meta::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        match key.as_str() {
            "user" if !value.is_empty() => meta.user = Some(value),
            "app" if !value.is_empty() => meta.app = Some(value),
            "mime" if !value.is_empty() => meta.mime = Some(value),
            "first_comment" if !value.is_empty() => meta.first_comment = Some(value),
            "alt" if !value.is_empty() => meta.alt.push(value),
            // `caption =` belongs to caption::read_caption; accept it here silently.
            "caption" => {}
            _ => {}
        }
    }
    meta
}

/// Id -> directory path under `root` (`root/id`); the inverse of `bundle_id`.
pub fn bundle_dir(root: &str, id: &str) -> PathBuf {
    Path::new(root).join(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Level;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn temp_dir(tag: &str) -> TempDir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "nox-ig-manifest-{}-{}-{}",
            std::process::id(),
            n,
            tag
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }

    /// A hand-built PNG header: signature + a valid IHDR (the CRC is never read).
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0]);
        v.extend_from_slice(&[0, 0, 0, 0]);
        v
    }

    /// Make `<base>/slides/slide-N.png` for N = 1..=n, all 1080x1350.
    fn slides_bundle(base: &Path, n: u32) -> String {
        let slides = base.join("slides");
        std::fs::create_dir_all(&slides).unwrap();
        for i in 1..=n {
            std::fs::write(slides.join(format!("slide-{i}.png")), png(1080, 1350)).unwrap();
        }
        base.to_string_lossy().into_owned()
    }

    #[test]
    fn natural_sort_orders_numbers_numerically() {
        let mut names = vec!["slide-10.png", "slide-2.png", "Slide-1.PNG", "slide-03.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["Slide-1.PNG", "slide-2.png", "slide-03.png", "slide-10.png"]
        );
        assert_eq!(
            natural_cmp("slide-2.png", "slide-10.png"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            natural_cmp("A.png", "a.png"),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn bundle_id_edge_cases() {
        assert_eq!(bundle_id("/tmp/x/demo-piece"), "demo-piece");
        assert_eq!(bundle_id("/tmp/x/demo-piece/"), "demo-piece");
        assert_eq!(bundle_id("/tmp/x/Demo Piece"), "demo-piece");
        assert_eq!(bundle_id("/tmp/x/demo.piece.v2"), "demo-piece-v2");
        assert_eq!(bundle_id("/tmp/x/--weird--name--"), "weird-name");
        // Non-ASCII runs collapse to a single dash.
        assert_eq!(bundle_id("/tmp/x/naïve büst"), "na-ve-b-st");
        assert_eq!(bundle_id("/tmp/x/..."), "bundle");
        assert_eq!(bundle_id("/"), "bundle");
        let long = bundle_id(&format!("/tmp/x/{}", "a".repeat(80)));
        assert_eq!(long.len(), 48);
        assert_eq!(long, "a".repeat(48));
        // A cut that lands on a dash is trimmed.
        let cut = bundle_id(&format!("/tmp/x/{}-{}", "b".repeat(47), "c".repeat(10)));
        assert_eq!(cut, "b".repeat(47));
    }

    #[test]
    fn load_good_bundle() {
        let d = temp_dir("good");
        let base = d.path.join("good");
        let dir = slides_bundle(&base, 3);
        std::fs::write(base.join("caption.txt"), "Seven point nine million.\n").unwrap();
        let b = load(&dir).unwrap();
        assert_eq!(b.id, "good");
        assert_eq!(b.dir, dir);
        assert_eq!(b.slides.len(), 3);
        assert!(b.caption_source.contains("caption.txt"), "{}", b.caption_source);
        assert!(b.caption.starts_with("Seven point nine million"));
        assert!(b.ok(), "issues: {:?}", b.issues);
        assert_eq!(b.errors().count(), 0);
        assert_eq!(
            b.slides.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["slide-1.png", "slide-2.png", "slide-3.png"]
        );
        assert!(b.slides.iter().all(|s| (s.w, s.h) == (1080, 1350)));
    }

    #[test]
    fn load_eleven_slides_is_an_error() {
        let d = temp_dir("eleven");
        let dir = slides_bundle(&d.path, 11);
        std::fs::write(d.path.join("caption.txt"), "too many\n").unwrap();
        let b = load(&dir).unwrap();
        assert_eq!(b.slides.len(), 11);
        assert!(!b.ok());
        let msgs: Vec<&str> = b.errors().map(|i| i.msg.as_str()).collect();
        assert!(
            msgs.iter().any(|m| m.contains("11") && m.contains("10")),
            "expected a slide-count error mentioning 10, got {msgs:?}"
        );
        assert!(b.errors().any(|i| i.level == Level::Error));
    }

    #[test]
    fn load_without_caption_is_an_error() {
        let d = temp_dir("nocap");
        let dir = slides_bundle(&d.path, 2);
        let b = load(&dir).unwrap();
        assert!(b.caption.is_empty());
        assert!(!b.ok());
        assert!(
            b.errors().any(|i| i.msg.contains("no caption file")),
            "issues: {:?}",
            b.issues
        );
    }

    #[test]
    fn load_missing_dir_is_err() {
        let d = temp_dir("missing");
        let dir = d.path.join("nope").to_string_lossy().into_owned();
        let e = load(&dir).unwrap_err();
        assert!(e.contains("nope"), "message names the dir: {e}");
    }

    #[test]
    fn load_broken_slide_header_is_an_error_issue() {
        let d = temp_dir("broken");
        let slides = d.path.join("slides");
        std::fs::create_dir_all(&slides).unwrap();
        std::fs::write(slides.join("slide-1.png"), png(1080, 1350)).unwrap();
        std::fs::write(slides.join("slide-2.png"), b"garbage").unwrap();
        std::fs::write(d.path.join("caption.txt"), "hi\n").unwrap();
        let b = load(&d.path.to_string_lossy()).unwrap();
        assert_eq!(b.slides.len(), 2);
        assert_eq!((b.slides[1].w, b.slides[1].h), (0, 0));
        assert!(!b.ok());
        assert!(b.slides[1].name.contains("slide-2"), "natural sort kept order");
    }

    #[test]
    fn read_meta_parses_post_conf() {
        let d = temp_dir("meta");
        std::fs::write(
            d.path.join("post.conf"),
            "# a comment\n\nuser = 0\napp=instagram\n  mime = image/*\nfirst_comment = nice\n\
             alt = a one\nalt = a two\ncaption = hello\nnonsense = 1\n",
        )
        .unwrap();
        let m = read_meta(&d.path.to_string_lossy());
        assert_eq!(m.user.as_deref(), Some("0"));
        assert_eq!(m.app.as_deref(), Some("instagram"));
        assert_eq!(m.mime.as_deref(), Some("image/*"));
        assert_eq!(m.first_comment.as_deref(), Some("nice"));
        assert_eq!(m.alt, vec!["a one".to_string(), "a two".to_string()]);
        // No post.conf at all: defaults, never an error.
        let empty = temp_dir("nometa");
        assert_eq!(read_meta(&empty.path.to_string_lossy()), Meta::default());
    }

    #[test]
    fn discover_finds_bundles_sorted() {
        let d = temp_dir("discover");
        let root = d.path.to_string_lossy().into_owned();
        let b = slides_bundle(&d.path.join("bbb"), 1);
        std::fs::write(Path::new(&b).join("caption.txt"), "b\n").unwrap();
        let a = slides_bundle(&d.path.join("Aaa"), 2);
        std::fs::write(Path::new(&a).join("caption.txt"), "a\n").unwrap();
        // A directory with no slides is not a bundle.
        std::fs::create_dir_all(d.path.join("empty")).unwrap();
        let found = discover(&root);
        assert_eq!(
            found.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
            vec!["aaa", "bbb"]
        );
        assert!(discover("/definitely/not/a/real/root").is_empty());
    }

    #[test]
    fn slide_files_falls_back_to_the_bundle_root() {
        let d = temp_dir("flat");
        std::fs::write(d.path.join("slide-2.png"), png(1080, 1350)).unwrap();
        std::fs::write(d.path.join("slide-10.png"), png(1080, 1350)).unwrap();
        std::fs::write(d.path.join("caption.txt"), "flat\n").unwrap();
        let files = slide_files(&d.path.to_string_lossy());
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["slide-2.png", "slide-10.png"]);
    }

    /// Read-only check against the real render on this box; skipped when absent.
    #[test]
    fn real_carousel_demo_bust() {
        let dir = "/media/user/vault/projects/carousel-demo-piece";
        if !Path::new(dir).is_dir() {
            return; // not mounted on this machine: nothing to check
        }
        let b = load(dir).expect("real bundle loads");
        assert_eq!(b.slides.len(), 3, "slides: {:?}", b.slides);
        assert!(
            b.slides.iter().all(|s| (s.w, s.h) == (1080, 1350)),
            "sizes: {:?}",
            b.slides.iter().map(|s| (s.w, s.h)).collect::<Vec<_>>()
        );
        assert!(b.ok(), "issues: {:?}", b.issues);
        assert!(
            b.caption.contains("7.9 million"),
            "caption: {:?}",
            b.caption
        );
    }
}
