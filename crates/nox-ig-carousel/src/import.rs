//! `import`: copy a carousel *project* (the ig-carousel skill's output dir, or
//! any folder with slides + a caption) into the watch root as a bundle.
//!
//! ```text
//! <src>/slides/slide-*.png   (or <src>/*.png)   ->  <root>/<slug>/slides/
//! <src>/COPY.md caption      (or --caption-file) ->  <root>/<slug>/caption.txt
//! ```
//!
//! Deterministic and idempotent: importing the same project twice replaces the
//! slides in place and keeps the bundle id, so the `.nox-posted` marker (if any)
//! is not lost.

use crate::manifest;
use crate::plan::Bundle;
use std::path::Path;

/// Copy `src` into `root` as `slug` (derived from the source dir name when
/// omitted), then load the result. Returns the bundle with its issues filled in.
pub fn import(src: &str, root: &str, slug: Option<&str>) -> Result<Bundle, String> {
    import_with_caption(src, root, slug, None)
}

/// Copy `src` into `root` as `slug`, using `caption_file` as the caption
/// instead of whatever the project carries.
pub fn import_with_caption(
    src: &str,
    root: &str,
    slug: Option<&str>,
    caption_file: Option<&str>,
) -> Result<Bundle, String> {
    let src_path = Path::new(src);
    if !src_path.is_dir() {
        return Err(format!("{src}: not a directory"));
    }

    // Slides: `<src>/slides/` when it exists, else `<src>` itself; natural sort.
    let sources = manifest::slide_files(src);
    if sources.is_empty() {
        return Err(format!(
            "{src}: no slides: put png/jpg/jpeg/webp files in {src}/slides/ (or in {src})"
        ));
    }

    // The caption comes first: a project without one is not worth copying, and
    // failing before we touch the bundle keeps a half-import from being seen.
    let caption = match caption_file {
        Some(file) => std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?,
        None => crate::caption::read_caption(src).map_err(|e| format!("{src}: {e}"))?.0,
    };
    let caption = crate::caption::clean(&caption);
    if caption.is_empty() {
        return Err(format!(
            "{src}: no caption: put it in caption.txt, caption.md or COPY.md (or pass --caption-file)"
        ));
    }

    let id = match slug {
        Some(s) if !s.trim().is_empty() => slugify(s),
        _ => slugify(
            &src_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
    };

    let dest = manifest::bundle_dir(root, &id);
    let dest_slides = dest.join("slides");
    std::fs::create_dir_all(&dest_slides)
        .map_err(|e| format!("{}: {e}", dest_slides.display()))?;

    // Copy every slide, keeping the file name (the slide order is the name).
    let mut kept: Vec<String> = Vec::with_capacity(sources.len());
    for from in &sources {
        let name = from
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let to = dest_slides.join(&name);
        std::fs::copy(from, &to)
            .map_err(|e| format!("{}: copy to {}: {e}", from.display(), to.display()))?;
        kept.push(name);
    }

    // Idempotency, part 2: a re-import removes slides the project no longer has,
    // so a 5-slide bundle does not silently stay a 5-slide bundle. Markers
    // (`.nox-posted`, `.confirm`) live in the bundle dir and are left alone.
    let Ok(entries) = std::fs::read_dir(&dest_slides) else {
        return Err(format!("{}: unreadable", dest_slides.display()));
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !path.is_file() || !crate::imageinfo::is_image_path(&name) || kept.contains(&name) {
            continue;
        }
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }

    let caption_path = dest.join("caption.txt");
    std::fs::write(&caption_path, format!("{caption}\n"))
        .map_err(|e| format!("{}: {e}", caption_path.display()))?;

    manifest::load(&dest.to_string_lossy())
}

/// `"Carousel Demo Piece"` -> `"carousel-demo-piece"` (same rules as
/// `manifest::bundle_id`).
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in s.chars() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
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
            "nox-ig-import-{}-{}-{}",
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

    const CAPTION: &str = "Seven point nine million people live here.\n\n#demo #ontario";

    /// A project like the ig-carousel skill writes: `slides/` + `COPY.md`.
    fn project(base: &Path, n: u32) -> String {
        let slides = base.join("slides");
        std::fs::create_dir_all(&slides).unwrap();
        for i in 1..=n {
            std::fs::write(slides.join(format!("slide-{i}.png")), png(1080, 1350)).unwrap();
        }
        std::fs::write(
            base.join("COPY.md"),
            format!("# Demo\n\nnotes nobody should post\n\n## Caption\n\n{CAPTION}\n\n## Alt text\n\nfoo\n"),
        )
        .unwrap();
        base.to_string_lossy().into_owned()
    }

    #[test]
    fn slugify_edge_cases() {
        assert_eq!(slugify("Carousel Demo Piece"), "carousel-demo-piece");
        assert_eq!(slugify("demo-piece"), "demo-piece");
        assert_eq!(slugify("--weird--name--"), "weird-name");
        assert_eq!(slugify("demo.piece.v2"), "demo-piece-v2");
        assert_eq!(slugify("naïve büst"), "na-ve-b-st");
        assert_eq!(slugify("  "), "bundle");
        assert_eq!(slugify(""), "bundle");
        assert_eq!(slugify("!!!"), "bundle");
        assert_eq!(slugify(&"a".repeat(80)).len(), 48);
        assert!(!slugify(&"a".repeat(80)).ends_with('-'));
        // Same rules as the bundle id it will become.
        assert_eq!(slugify("Demo Piece"), manifest::bundle_id("/tmp/x/Demo Piece"));
    }

    #[test]
    fn import_copies_slides_and_caption() {
        let d = temp_dir("copy");
        let src = project(&d.path.join("carousel-demo-piece"), 3);
        let root = d.path.join("root");
        let b = import(&src, &root.to_string_lossy(), None).unwrap();

        assert_eq!(b.id, "carousel-demo-piece");
        assert_eq!(b.dir, root.join("carousel-demo-piece").to_string_lossy());
        assert_eq!(b.slides.len(), 3);
        assert_eq!(
            b.slides.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["slide-1.png", "slide-2.png", "slide-3.png"]
        );
        assert!(b.slides.iter().all(|s| (s.w, s.h) == (1080, 1350)));
        assert!(b.caption.starts_with("Seven point nine million"), "{:?}", b.caption);
        assert!(b.caption.contains("#demo"));
        assert!(!b.caption.contains("notes nobody should post"));
        assert!(b.caption_source.contains("caption.txt"), "{}", b.caption_source);
        assert!(b.ok(), "issues: {:?}", b.issues);
        // The destination really holds the files.
        for i in 1..=3 {
            assert!(root
                .join("carousel-demo-piece/slides")
                .join(format!("slide-{i}.png"))
                .is_file());
        }
        assert!(root.join("carousel-demo-piece/caption.txt").is_file());
    }

    #[test]
    fn import_with_slug_override() {
        let d = temp_dir("slug");
        let src = project(&d.path.join("Some Project"), 1);
        let root = d.path.join("root");
        let b = import(&src, &root.to_string_lossy(), Some("Demo Piece")).unwrap();
        assert_eq!(b.id, "demo-piece");
        assert!(root.join("demo-piece/caption.txt").is_file());
    }

    #[test]
    fn caption_file_overrides_the_project_caption() {
        let d = temp_dir("capfile");
        let src = project(&d.path.join("proj"), 2);
        let root = d.path.join("root");
        let custom = d.path.join("custom.txt");
        std::fs::write(&custom, "A different caption.\n#other\n").unwrap();
        let b = import_with_caption(
            &src,
            &root.to_string_lossy(),
            None,
            Some(&custom.to_string_lossy()),
        )
        .unwrap();
        assert_eq!(b.caption, "A different caption.\n#other");
        assert!(!b.caption.contains("Seven point nine"), "{:?}", b.caption);
        assert!(b.ok(), "issues: {:?}", b.issues);
    }

    #[test]
    fn import_missing_caption_file_is_err() {
        let d = temp_dir("nocapfile");
        let src = project(&d.path.join("proj"), 2);
        let root = d.path.join("root");
        let e = import_with_caption(
            &src,
            &root.to_string_lossy(),
            None,
            Some("/definitely/not/here/caption.txt"),
        )
        .unwrap_err();
        assert!(e.contains("caption.txt"), "{e}");
    }

    #[test]
    fn reimport_keeps_markers_and_removes_stale_slides() {
        let d = temp_dir("idem");
        let proj = d.path.join("proj");
        let src = project(&proj, 3);
        let root = d.path.join("root");
        let b = import(&src, &root.to_string_lossy(), None).unwrap();
        assert_eq!(b.slides.len(), 3);

        // The human already posted this bundle once; and opted into auto-share.
        let dest = root.join("proj");
        std::fs::write(dest.join(".nox-posted"), "bundle=proj\nposted=1700000000\n").unwrap();
        std::fs::write(dest.join(".confirm"), "").unwrap();

        // The project loses a slide and gains a renamed one.
        std::fs::remove_file(proj.join("slides/slide-2.png")).unwrap();
        std::fs::write(proj.join("slides/slide-4.png"), png(1080, 1350)).unwrap();
        // Re-import: same slug, no --slug needed.
        let b = import(&src, &root.to_string_lossy(), None).unwrap();
        assert_eq!(
            b.slides.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["slide-1.png", "slide-3.png", "slide-4.png"]
        );
        assert!(b.ok(), "issues: {:?}", b.issues);
        assert!(dest.join(".nox-posted").is_file(), ".nox-posted must survive");
        assert!(dest.join(".confirm").is_file(), ".confirm must survive");
        assert!(dest.join(".nox-posted").is_file());
        assert_eq!(
            std::fs::read_to_string(dest.join(".nox-posted")).unwrap(),
            "bundle=proj\nposted=1700000000\n"
        );
        assert!(!dest.join("slides/slide-2.png").exists(), "stale slide removed");
        assert_eq!(manifest::load(&b.dir).unwrap().slides.len(), 3);
    }

    #[test]
    fn import_without_slides_is_err() {
        let d = temp_dir("noslides");
        let src = d.path.join("empty");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("caption.txt"), "a caption\n").unwrap();
        let root = d.path.join("root");
        let e = import(&src.to_string_lossy(), &root.to_string_lossy(), None).unwrap_err();
        assert!(e.contains("no slides"), "{e}");
        // A `slides/` dir that exists but is empty is the same thing.
        let src2 = d.path.join("emptyslides");
        std::fs::create_dir_all(src2.join("slides")).unwrap();
        std::fs::write(src2.join("caption.txt"), "a caption\n").unwrap();
        let e = import(&src2.to_string_lossy(), &root.to_string_lossy(), None).unwrap_err();
        assert!(e.contains("no slides"), "{e}");
    }

    #[test]
    fn import_without_a_caption_is_err() {
        let d = temp_dir("nocap");
        let slides = d.path.join("proj/slides");
        std::fs::create_dir_all(&slides).unwrap();
        std::fs::write(slides.join("slide-1.png"), png(1080, 1350)).unwrap();
        let root = d.path.join("root");
        let e = import(&d.path.join("proj").to_string_lossy(), &root.to_string_lossy(), None)
            .unwrap_err();
        assert!(e.contains("no caption"), "{e}");
    }

    #[test]
    fn import_from_a_flat_project_dir() {
        let d = temp_dir("flat");
        let src = d.path.join("flat project");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("slide-1.png"), png(1080, 1350)).unwrap();
        std::fs::write(src.join("slide-2.png"), png(1080, 1350)).unwrap();
        std::fs::write(src.join("notes.txt"), "ignored").unwrap();
        std::fs::write(src.join("caption.txt"), "flat caption\n").unwrap();
        let root = d.path.join("root");
        let b = import(&src.to_string_lossy(), &root.to_string_lossy(), None).unwrap();
        assert_eq!(b.id, "flat-project");
        assert_eq!(b.slides.len(), 2);
        assert!(b.ok(), "issues: {:?}", b.issues);
        assert!(root.join("flat-project/slides/slide-1.png").is_file());
    }

    #[test]
    fn import_missing_source_is_err() {
        let d = temp_dir("missing");
        let root = d.path.join("root");
        let e = import("/definitely/not/here", &root.to_string_lossy(), None).unwrap_err();
        assert!(e.contains("not a directory"), "{e}");
    }
}
