//! Image header sniffing: just enough PNG/JPEG/WebP to know the pixel size of a
//! slide without pulling in an image decoder.
//!
//! `dimensions()` only ever reads the first few KB of the file. A file that is
//! not a real image, or whose header is truncated, is an `Err` - the planner
//! turns that into a blocking issue instead of letting Instagram reject it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Webp,
    Gif,
    Unknown,
}

impl ImageKind {
    pub fn ext(self) -> &'static str {
        match self {
            ImageKind::Png => "png",
            ImageKind::Jpeg => "jpg",
            ImageKind::Webp => "webp",
            ImageKind::Gif => "gif",
            ImageKind::Unknown => "?",
        }
    }
}

/// Never read more than this from a file: every header we understand fits.
const MAX_HEADER: u64 = 64 * 1024;

fn be16(b: &[u8], at: usize) -> Option<u32> {
    let lo = b.get(at)?;
    let hi = b.get(at + 1)?;
    Some(u32::from(u16::from_be_bytes([*lo, *hi])))
}

fn le16(b: &[u8], at: usize) -> Option<u32> {
    let lo = b.get(at)?;
    let hi = b.get(at + 1)?;
    Some(u32::from(u16::from_le_bytes([*lo, *hi])))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    let s: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(s))
}

/// PNG: signature, then the IHDR chunk carries `w`/`h` as big-endian u32.
fn png_dim(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 || &b[12..16] != b"IHDR" {
        return None;
    }
    Some((be32(b, 16)?, be32(b, 20)?))
}

/// JPEG: walk the `FFxx` marker stream until a start-of-frame, but refuse a file
/// that reaches start-of-scan or end-of-image without ever declaring a frame.
fn jpeg_dim(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i < b.len() {
        if b[i] != 0xFF {
            // Padding/garbage between segments: resync on the next FF.
            i += 1;
            continue;
        }
        let mut code_at = i + 1;
        // Any number of FF fill bytes may precede the marker code.
        while code_at < b.len() && b[code_at] == 0xFF {
            code_at += 1;
        }
        let marker = *b.get(code_at)?;
        // `len_at` is the first of the two big-endian segment-length bytes.
        let len_at = code_at + 1;
        match marker {
            // Standalone markers: no length, no payload.
            0x01 | 0xD0..=0xD7 | 0xD8 => {
                i = len_at;
                continue;
            }
            // End of image or start of scan before any frame: not a valid file.
            0xD9 | 0xDA => return None,
            // SOF0-3, SOF5-7, SOF9-11, SOF13-15: precision at len_at+2,
            // height at len_at+3, width at len_at+5 (marker code at +5/-2...).
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Some((be16(b, len_at + 5)?, be16(b, len_at + 3)?));
            }
            _ => {
                let len = be16(b, len_at)? as usize;
                if len < 2 {
                    return None;
                }
                i = len_at + len;
            }
        }
    }
    None
}

/// WebP: `RIFF....WEBP`, then a `VP8 `/`VP8L`/`VP8X` chunk with the canvas size.
fn webp_dim(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 16 || &b[0..4] != b"RIFF" || &b[8..12] != b"WEBP" {
        return None;
    }
    match &b[12..16] {
        // Extended format: 24-bit little-endian "canvas size minus one".
        b"VP8X" => {
            let w = b.get(24..27)?;
            let h = b.get(27..30)?;
            let w = u32::from_le_bytes([w[0], w[1], w[2], 0]) + 1;
            let h = u32::from_le_bytes([h[0], h[1], h[2], 0]) + 1;
            Some((w, h))
        }
        // Lossy: 3-byte frame tag, start code 9D 01 2A, then 14-bit w/h.
        b"VP8 " => {
            if b.get(23..26)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let w = le16(b, 26)? & 0x3FFF;
            let h = le16(b, 28)? & 0x3FFF;
            Some((w, h))
        }
        // Lossless: 0x2F, then 14 bits of (w-1) and 14 bits of (h-1), LSB first.
        b"VP8L" => {
            if *b.get(20)? != 0x2F {
                return None;
            }
            let s = b.get(21..25)?;
            let bits = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        _ => None,
    }
}

/// GIF: `GIF87a`/`GIF89a`, then little-endian u16 width/height.
fn gif_dim(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 10 || (&b[0..6] != b"GIF87a" && &b[0..6] != b"GIF89a") {
        return None;
    }
    Some((le16(b, 6)?, le16(b, 8)?))
}

/// Sniff a byte buffer (the first N bytes of a file are enough).
/// Returns the kind and, when the header is complete, `(w, h)`.
pub fn sniff(bytes: &[u8]) -> Option<(ImageKind, u32, u32)> {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return png_dim(bytes).map(|(w, h)| (ImageKind::Png, w, h));
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return jpeg_dim(bytes).map(|(w, h)| (ImageKind::Jpeg, w, h));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return webp_dim(bytes).map(|(w, h)| (ImageKind::Webp, w, h));
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return gif_dim(bytes).map(|(w, h)| (ImageKind::Gif, w, h));
    }
    None
}

/// Read at most the first 64 KiB of a file.
fn read_head(path: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut buf = Vec::new();
    f.take(MAX_HEADER)
        .read_to_end(&mut buf)
        .map_err(|e| format!("{path}: {e}"))?;
    Ok(buf)
}

/// Pixel size of an image file, from its header.
pub fn dimensions(path: &str) -> Result<(u32, u32), String> {
    let head = read_head(path)?;
    match sniff(&head) {
        Some((_, w, h)) if w > 0 && h > 0 => Ok((w, h)),
        _ => Err(format!(
            "{path}: no PNG/JPEG/WebP/GIF header in the first {} bytes (truncated or not an image)",
            MAX_HEADER
        )),
    }
}

/// Kind of an image file, by magic bytes (not by extension).
pub fn kind(path: &str) -> ImageKind {
    match read_head(path) {
        Ok(head) => sniff(&head).map(|(k, _, _)| k).unwrap_or(ImageKind::Unknown),
        Err(_) => ImageKind::Unknown,
    }
}

/// True for the extensions a carousel accepts, case-insensitively.
pub fn is_image_path(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp")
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
            "nox-ig-imageinfo-{}-{}-{}",
            std::process::id(),
            n,
            tag
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> String {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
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

    /// A hand-built JPEG: SOI, APP0, SOF0 with the given size, EOI.
    fn jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        v.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
        v.extend_from_slice(b"JFIF\0");
        v.extend_from_slice(&[0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00]);
        v.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.push(0x03);
        v.extend_from_slice(&[0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
        v.extend_from_slice(&[0xFF, 0xD9]);
        v
    }

    /// A hand-built extended WebP (VP8X): canvas size stored minus one, 24-bit LE.
    fn webp_vp8x(w: u32, h: u32) -> Vec<u8> {
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&22u32.to_le_bytes());
        v.extend_from_slice(b"WEBP");
        v.extend_from_slice(b"VP8X");
        v.extend_from_slice(&10u32.to_le_bytes());
        v.push(0x00);
        v.extend_from_slice(&[0, 0, 0]);
        let wm = (w - 1).to_le_bytes();
        v.extend_from_slice(&wm[0..3]);
        let hm = (h - 1).to_le_bytes();
        v.extend_from_slice(&hm[0..3]);
        v
    }

    #[test]
    fn png_1080x1350() {
        let d = temp_dir("png45");
        let p = write(&d.path, "slide-1.png", &png(1080, 1350));
        assert_eq!(dimensions(&p), Ok((1080, 1350)));
        assert_eq!(kind(&p), ImageKind::Png);
        assert_eq!(
            sniff(&png(1080, 1350)),
            Some((ImageKind::Png, 1080, 1350))
        );
    }

    #[test]
    fn png_1080x1080() {
        let d = temp_dir("png11");
        let p = write(&d.path, "square.png", &png(1080, 1080));
        assert_eq!(dimensions(&p), Ok((1080, 1080)));
    }

    #[test]
    fn truncated_and_garbage_are_err() {
        let d = temp_dir("bad");
        // Truncated PNG: signature only.
        let t = write(&d.path, "short.png", b"\x89PNG\r\n\x1a\n");
        let e = dimensions(&t).unwrap_err();
        assert!(e.contains("short.png"), "message names the file: {e}");

        // Pure garbage.
        let g = write(&d.path, "notes.png", b"not an image at all, sorry\n");
        assert!(dimensions(&g).is_err());
        assert_eq!(kind(&g), ImageKind::Unknown);

        // Missing file.
        let missing = d.path.join("nope.png").to_string_lossy().into_owned();
        let e = dimensions(&missing).unwrap_err();
        assert!(e.contains("nope.png"), "message names the file: {e}");

        // Empty file.
        let empty = write(&d.path, "empty.jpg", b"");
        assert!(dimensions(&empty).is_err());
    }

    #[test]
    fn jpeg_sof0_and_sos_before_sof() {
        let d = temp_dir("jpeg");
        let p = write(&d.path, "slide-2.jpg", &jpeg(1080, 1350));
        assert_eq!(dimensions(&p), Ok((1080, 1350)));
        assert_eq!(kind(&p), ImageKind::Jpeg);

        // SOI, then SOS, then EOI: no frame header was ever declared.
        let bad = [0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 0xFF, 0xD9];
        assert_eq!(sniff(&bad), None);
    }

    #[test]
    fn webp_vp8x_header() {
        let d = temp_dir("webp");
        let bytes = webp_vp8x(1080, 1350);
        let p = write(&d.path, "slide-3.webp", &bytes);
        assert_eq!(dimensions(&p), Ok((1080, 1350)));
        assert_eq!(kind(&p), ImageKind::Webp);
        assert_eq!(sniff(&bytes), Some((ImageKind::Webp, 1080, 1350)));
    }

    #[test]
    fn gif_header_and_extensions() {
        let mut g = b"GIF89a".to_vec();
        g.extend_from_slice(&320u16.to_le_bytes());
        g.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(sniff(&g), Some((ImageKind::Gif, 320, 240)));

        assert!(is_image_path("a/b/slide-1.PNG"));
        assert!(is_image_path("slide.jpeg"));
        assert!(is_image_path("slide.webp"));
        assert!(!is_image_path("slide.gif"));
        assert!(!is_image_path("caption.txt"));
        assert!(!is_image_path("slides"));
    }
}
