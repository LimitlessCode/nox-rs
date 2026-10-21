//! Caption handling: find the caption next to the slides, normalise it, count
//! hashtags, and turn it into the shell payloads that type it into Instagram.
//!
//! Everything here is pure and testable without a device.

use std::path::{Path, PathBuf};

/// The four file names a bundle may carry its caption in, in precedence order.
const CAPTION_FILES: [&str; 4] = ["caption.txt", "caption.md", "post.conf", "COPY.md"];

fn join(dir: &str, name: &str) -> PathBuf {
    Path::new(dir).join(name)
}

/// `Some(contents)` when the file exists and is valid UTF-8; anything else
/// (missing, a directory, unreadable, binary) is a miss and falls through to
/// the next source.
fn slurp(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Read the caption for a bundle directory.
///
/// Precedence (first hit wins):
/// 1. `caption.txt`
/// 2. `caption.md`      (whole file)
/// 3. `post.conf`       (`caption = ...`, `\n` escapes allowed)
/// 4. `COPY.md`         (the section after a heading containing "caption")
///
/// Returns `(caption, source)` where source is the file name that was used.
pub fn read_caption(dir: &str) -> Result<(String, String), String> {
    if dir.trim().is_empty() {
        return Err(format!(
            "no caption: no bundle directory given (tried {})",
            CAPTION_FILES.join(", ")
        ));
    }

    // 1 + 2: a plain caption file. A present-but-blank file is not a caption:
    // keep looking instead of returning an empty string.
    for name in ["caption.txt", "caption.md"] {
        if let Some(raw) = slurp(&join(dir, name)) {
            let caption = clean(&raw);
            if !caption.is_empty() {
                return Ok((caption, name.to_string()));
            }
        }
    }

    // 3: post.conf `caption = ...`
    if let Some(raw) = slurp(&join(dir, "post.conf")) {
        if let Some(value) = conf_value(&raw, "caption") {
            let caption = clean(&unescape(&value));
            if !caption.is_empty() {
                return Ok((caption, "post.conf".to_string()));
            }
        }
    }

    // 4: COPY.md, the section under the first heading containing "caption".
    if let Some(raw) = slurp(&join(dir, "COPY.md")) {
        if let Some(caption) = from_copy_md(&raw) {
            let caption = clean(&caption);
            if !caption.is_empty() {
                return Ok((caption, "COPY.md".to_string()));
            }
        }
    }

    Err(format!(
        "no caption in {dir}: tried {} (a missing caption is an error, not an empty post)",
        CAPTION_FILES.join(", ")
    ))
}

/// `key = value` lookup in an ini-ish file: `#` starts a comment, blank lines
/// and lines without `=` are ignored, the first match wins. The value is
/// trimmed but otherwise left alone (escapes are expanded by the caller).
fn conf_value(conf: &str, key: &str) -> Option<String> {
    for line in conf.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = match line.split_once('=') {
            Some(pair) => pair,
            None => continue,
        };
        if k.trim().eq_ignore_ascii_case(key) {
            return Some(v.trim().to_string());
        }
    }
    None
}

/// Expand the literal `\n` (and `\t`, `\\`) escapes a one-line `post.conf`
/// value uses to carry a multi-line caption.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// A markdown ATX heading: 1..=6 `#`, then the text. `#Ontario` is *not* a
/// heading (no space after the hashes), which is what keeps a caption's
/// hashtag line from ending its own section.
fn heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let level = t.chars().take_while(|&c| c == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &t[level..];
    if !(rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')) {
        return None;
    }
    Some((level, rest.trim()))
}

/// A fence line: ``` ``` ``` or `~~~`, with or without an info string.
fn is_fence(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("```") || t.starts_with("~~~")
}

/// Pull the Instagram caption out of a `COPY.md` (the ig-carousel skill's
/// deliverable). The caption is the body of the first markdown heading whose
/// text contains "caption" (case insensitive), up to the next heading of the
/// same or a higher level. `None` when there is no such section.
pub fn from_copy_md(md: &str) -> Option<String> {
    let mut in_fence = false;
    let mut section: Option<(usize, Vec<&str>)> = None;

    for line in md.lines() {
        if is_fence(line) {
            in_fence = !in_fence;
            if let Some((_, body)) = section.as_mut() {
                body.push(line);
            }
            continue;
        }
        if !in_fence {
            if let Some((level, text)) = heading(line) {
                match section.as_mut() {
                    // deeper headings inside the caption belong to it
                    Some((start, body)) if level > *start => body.push(line),
                    // same or higher closes it
                    Some(_) => break,
                    None => {
                        if text.to_lowercase().contains("caption") {
                            section = Some((level, Vec::new()));
                        }
                        continue;
                    }
                }
                continue;
            }
        }
        if let Some((_, body)) = section.as_mut() {
            body.push(line);
        }
    }

    let (_, body) = section?;
    let caption = clean(&body.join("\n"));
    if caption.is_empty() {
        None
    } else {
        Some(caption)
    }
}

/// Normalise a caption: `\r\n` -> `\n`, strip trailing spaces per line, trim
/// the whole thing, collapse runs of 3+ newlines down to 2.
pub fn clean(s: &str) -> String {
    let normalised = s.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalised
        .split('\n')
        .map(|line| line.trim_end())
        .collect();
    let mut out = String::with_capacity(normalised.len());
    let mut blank_run = 0usize;
    let mut started = false;
    for line in lines {
        if line.is_empty() {
            if !started {
                continue; // leading blank lines are dropped
            }
            blank_run += 1;
            continue;
        }
        if started {
            // one newline ends the previous line, the rest are the blank run
            let blanks = blank_run.min(1);
            for _ in 0..=blanks {
                out.push('\n');
            }
        }
        out.push_str(line);
        started = true;
        blank_run = 0;
    }
    out.trim().to_string()
}

/// True for the characters a hashtag may contain: letters, digits (unicode
/// included) and `_`.
fn tag_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Hashtags in a caption: `#`-prefixed words, lowercased, punctuation stripped,
/// deduplicated in first-seen order. The `#` itself is not part of the value,
/// so the result is the tag names as Instagram stores them.
pub fn hashtags(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in s.split_whitespace() {
        let rest = match word.strip_prefix('#') {
            Some(rest) => rest,
            None => continue, // `a#b` is not a tag
        };
        // trailing punctuation: .,;:!?)( ]["'
        let rest = rest.trim_end_matches(|c: char| {
            matches!(
                c,
                '.' | ',' | ';' | ':' | '!' | '?' | ')' | '(' | ']' | '[' | '"' | '\''
            )
        });
        let tag: String = rest.chars().take_while(|&c| tag_char(c)).collect();
        if tag.is_empty() {
            continue; // a bare `#` is not a tag
        }
        let tag = tag.to_lowercase();
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

/// Shell-quote one payload for `adb shell input text ...`: wrap in single
/// quotes and escape embedded single quotes as `'\''`, so no caption text can
/// ever break out into a second command.
pub fn adb_quote(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 2);
    out.push('\'');
    for c in line.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Split a caption into the payloads that get typed into the composer, one per
/// line. Spaces become `%s` (the `input text` escape), tabs become `\\t`, and a
/// blank line becomes an empty payload so keyevent 66 can add the newline.
/// Result is already `adb_quote`d and ready to be sent as ONE shell argument.
pub fn type_lines(caption: &str) -> Vec<String> {
    let caption = clean(caption);
    if caption.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = caption.split('\n').collect();
    // `clean` already trims, but stay explicit: the last line may not carry a
    // trailing newline of its own.
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
        .into_iter()
        .map(|line| {
            // backslash first, so the `\t` we introduce below is not doubled
            let escaped = line
                .replace('\\', "\\\\")
                .replace(' ', "%s")
                .replace('\t', "\\t");
            adb_quote(&escaped)
        })
        .collect()
}

/// Characters, not bytes - Instagram's 2200 limit is in characters.
pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    // ---------------------------------------------------------------- helpers

    fn tmpdir(tag: &str) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nox-ig-caption-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, name: &str, body: &str) {
        std::fs::write(dir.join(name), body).unwrap();
    }

    /// Mirrors the real `/media/user/.../carousel-demo-piece/COPY.md` shape.
    const COPY_FIXTURE: &str = r#"# IG Carousel — $7.9M illegal cannabis grow-op (Greater Demo, ON)

**Source:** OPP release via CityNews Ottawa
**Format:** 3 slides, 1080x1350 (4:5)

---

## Slide copy

### 1 — Cover (hook)
- Kicker: CANNABIS ENFORCEMENT · ONTARIO
- Hero: **$7.9M** — worth of plants seized

### 2 — What police found
- Head: The bust, **by the numbers.**
- 5,200+ cannabis plants seized ($7.9M estimated)

---

## Caption

$7.9 million in plants. 5,200 of them. Six people charged.

OPP shut down an illegal grow-op on County Road 12 in Greater Demo.

### The sub-heading inside the caption

Still part of the caption, a lower-level heading above does not end it.

"Illegal cannabis production operations continue to generate significant profits." — OPP Chief Supt. Mike Stoddart

Source: OPP / CityNews Ottawa

#Ontario #OPP #Demo #Kingston #Cannabis #CannabisNews #GrowOp #OrganizedCrime

## Notes

- never ship this line: it is production notes
"#;

    /// A shell word that is exactly one single-quoted argument: starts and ends
    /// with `'` and every embedded `'` sits inside a `'\''` escape.
    fn assert_one_shell_word(q: &str) {
        assert!(
            q.starts_with('\'') && q.ends_with('\'') && q.len() >= 2,
            "not single quoted: {q:?}"
        );
        let inner: Vec<char> = q[1..q.len() - 1].chars().collect();
        let mut i = 0;
        while i < inner.len() {
            if inner[i] == '\'' {
                assert!(
                    inner.get(i + 1) == Some(&'\\')
                        && inner.get(i + 2) == Some(&'\'')
                        && inner.get(i + 3) == Some(&'\''),
                    "unescaped quote at byte {i} in {q:?}"
                );
                i += 4;
            } else {
                i += 1;
            }
        }
    }

    /// Undo `adb_quote` (what the shell would hand to adb).
    fn shell_unescape(q: &str) -> String {
        q[1..q.len() - 1].replace("'\\''", "'")
    }

    // ------------------------------------------------------------ from_copy_md

    #[test]
    fn from_copy_md_mirrors_the_real_file() {
        let cap = from_copy_md(COPY_FIXTURE).expect("caption section");
        assert!(cap.starts_with("$7.9 million in plants."), "{cap:?}");
        assert!(cap.contains("7.9 million"));
        assert!(cap.contains("County Road 12"));
        // the `### ` sub-heading lives inside the caption ...
        assert!(cap.contains("### The sub-heading inside the caption"));
        assert!(cap.contains("Still part of the caption"));
        assert!(cap.contains("Source: OPP / CityNews Ottawa"));
        // ... the hashtag line ending in `#OrganizedCrime` does not look like a
        // heading and the caption runs to the end of the line
        assert!(cap.ends_with("#CannabisNews #GrowOp #OrganizedCrime"), "{cap:?}");
        // `## Notes` (same level) does terminate it
        assert!(!cap.contains("never ship this line"), "{cap:?}");
        // the slide copy before the caption never leaks in
        assert!(!cap.contains("Kicker:"));
        assert!(!cap.contains("Slide copy"));
        assert!(!cap.contains("---"));
    }

    #[test]
    fn from_copy_md_heading_level_variants() {
        for heading in [
            "# Caption",
            "## Caption",
            "### the Caption (for IG)",
            "###### CAPTION: post text",
            "  ## Caption indented",
        ] {
            // the closing heading is at the caption heading's own level
            let level = heading.trim_start().chars().take_while(|&c| c == '#').count();
            let closer = format!("{} Notes", "#".repeat(level));
            let md = format!("{heading}\n\nbody line\n\n{closer}\nnope\n");
            assert_eq!(
                from_copy_md(&md).as_deref(),
                Some("body line"),
                "heading {heading:?}"
            );
            // one level deeper does *not* close it
            if level < 6 {
                let deeper = format!("{} Notes", "#".repeat(level + 1));
                let md = format!("{heading}\n\nbody line\n\n{deeper}\nstill body\n");
                assert_eq!(
                    from_copy_md(&md).as_deref(),
                    Some(&*format!("body line\n\n{deeper}\nstill body")),
                    "deeper heading {deeper:?} must stay inside {heading:?}"
                );
            }
        }
        // a heading level >= the caption's ends the section
        let md = "# Caption\nbody\n# Other\nnot body\n";
        assert_eq!(from_copy_md(md).as_deref(), Some("body"));
        let md = "## Caption\nbody\n### deeper\nmore body\n## Other\nnot body\n";
        assert_eq!(
            from_copy_md(md).as_deref(),
            Some("body\n### deeper\nmore body")
        );
    }

    #[test]
    fn from_copy_md_none_without_a_caption_section() {
        assert_eq!(from_copy_md("# Title\n\n## Slide copy\n- a\n- b\n"), None);
        assert_eq!(from_copy_md(""), None);
        assert_eq!(from_copy_md("no headings at all\njust text\n"), None);
        // caption heading, but blank body
        assert_eq!(from_copy_md("## Caption\n\n   \n\n## Notes\nx\n"), None);
        assert_eq!(from_copy_md("## Caption\n"), None);
    }

    #[test]
    fn from_copy_md_ignores_headings_inside_fenced_code() {
        // a caption heading that only exists inside a fence is not a caption
        let md = "## Notes\n```md\n## Caption\nfake body\n```\n";
        assert_eq!(from_copy_md(md), None);

        // ... and a fenced `## x` inside the caption does not end the section
        let md = "## Caption\n\nfirst part\n\n```text\n## not a heading\n```\n\nsecond part\n\n## Notes\nout\n";
        let cap = from_copy_md(md).expect("caption");
        assert!(cap.contains("first part"), "{cap:?}");
        assert!(cap.contains("second part"), "{cap:?}");
        assert!(cap.contains("## not a heading"));
        assert!(!cap.contains("out"), "{cap:?}");
    }

    // ------------------------------------------------------------ read_caption

    #[test]
    fn read_caption_prefers_caption_txt() {
        let dir = tmpdir("txt");
        put(&dir, "caption.txt", "the txt caption\n");
        put(&dir, "caption.md", "the md caption\n");
        put(&dir, "post.conf", "caption = the conf caption\n");
        put(&dir, "COPY.md", COPY_FIXTURE);
        let (cap, src) = read_caption(dir.to_str().unwrap()).unwrap();
        assert_eq!(cap, "the txt caption");
        assert_eq!(src, "caption.txt");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_caption_falls_back_to_caption_md() {
        let dir = tmpdir("md");
        put(&dir, "caption.md", "# Heading kept as body\r\n\r\nline two  \r\n");
        put(&dir, "COPY.md", COPY_FIXTURE);
        let (cap, src) = read_caption(dir.to_str().unwrap()).unwrap();
        assert_eq!(cap, "# Heading kept as body\n\nline two");
        assert_eq!(src, "caption.md");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_caption_reads_post_conf_and_expands_newlines() {
        let dir = tmpdir("conf");
        put(
            &dir,
            "post.conf",
            "# the bundle metadata\nuser = 10\napp = instagram\ncaption = line one\\nline two\\n\\nline four with \\\"quotes\\\"\nfirst_comment = tags\n",
        );
        put(&dir, "COPY.md", COPY_FIXTURE);
        let (cap, src) = read_caption(dir.to_str().unwrap()).unwrap();
        assert_eq!(
            cap,
            "line one\nline two\n\nline four with \\\"quotes\\\""
        );
        assert!(cap.contains('\n'));
        assert_eq!(src, "post.conf");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_caption_falls_back_to_copy_md() {
        let dir = tmpdir("copy");
        put(&dir, "COPY.md", COPY_FIXTURE);
        // a post.conf without a caption key must not shadow COPY.md
        put(&dir, "post.conf", "user = 10\n# caption = commented out\n");
        let (cap, src) = read_caption(dir.to_str().unwrap()).unwrap();
        assert_eq!(src, "COPY.md");
        assert!(cap.contains("7.9 million"));
        assert!(!cap.contains("Slide copy"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_caption_never_returns_an_empty_caption() {
        let dir = tmpdir("blank");
        put(&dir, "caption.txt", "  \n\n\t\n");
        put(&dir, "caption.md", "");
        put(&dir, "post.conf", "caption =    \n");
        put(&dir, "COPY.md", "## Caption\n\n\n## Notes\nx\n");
        let err = read_caption(dir.to_str().unwrap()).unwrap_err();
        let shown = dir.to_str().unwrap().to_string();
        assert!(err.contains(&shown), "error must name the dir: {err}");
        for name in CAPTION_FILES {
            assert!(err.contains(name), "error must name {name}: {err}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_caption_error_names_dir_and_the_four_files_tried() {
        let dir = tmpdir("empty");
        let err = read_caption(dir.to_str().unwrap()).unwrap_err();
        assert!(err.contains(dir.to_str().unwrap()), "{err}");
        assert!(err.contains("caption.txt"), "{err}");
        assert!(err.contains("caption.md"), "{err}");
        assert!(err.contains("post.conf"), "{err}");
        assert!(err.contains("COPY.md"), "{err}");
        assert!(err.starts_with("no caption"), "lower-case, actionable: {err}");
        // missing directory is the same error, not a panic
        let gone = dir.join("nope");
        assert!(read_caption(gone.to_str().unwrap()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ------------------------------------------------------------------- clean

    #[test]
    fn clean_normalises_line_endings_and_whitespace() {
        assert_eq!(clean("hello  \r\nworld\t \r\n"), "hello\nworld");
        assert_eq!(clean("a\rb"), "a\nb");
        assert_eq!(clean("\n\n  hello  \n\n\n\nworld  \n\n"), "hello\n\nworld");
        assert_eq!(clean("a\n\nb"), "a\n\nb", "single blank line is kept");
        assert_eq!(clean("a\n\n\n\n\nb"), "a\n\nb", "3+ newlines collapse to 2");
        assert_eq!(clean("   \n\n\t\n"), "");
        assert_eq!(clean(""), "");
        assert_eq!(clean("  only line  "), "only line");
        assert_eq!(clean("trailing spaces   \n  next"), "trailing spaces\n  next");
        // idempotent
        let once = clean("a \r\n\r\n\r\n\r\nb  \r\n");
        assert_eq!(clean(&once), once);
    }

    // ---------------------------------------------------------------- hashtags

    #[test]
    fn hashtags_basic_and_deduped() {
        assert_eq!(hashtags("#Ontario #OPP #Demo"), ["ontario", "opp", "demo"]);
        assert_eq!(hashtags("#A #a #A #b"), ["a", "b"]);
        assert_eq!(hashtags("no tags here"), Vec::<String>::new());
        assert_eq!(hashtags(""), Vec::<String>::new());
        // `#` alone or `a#b` are not tags
        assert_eq!(hashtags("#  #,, # a#b #x"), ["x"]);
        assert_eq!(hashtags("#tag#tag"), ["tag"]);
    }

    #[test]
    fn hashtags_strip_punctuation_and_keep_unicode() {
        assert_eq!(
            hashtags("#Tag, #Fiancé, #日本語。 #under_score #a-b"),
            ["tag", "fiancé", "日本語", "under_score", "a"]
        );
        // a `#` that is not at the start of a word is not a tag
        assert_eq!(hashtags("(#Other) x#y"), Vec::<String>::new());
        // lowercase is unicode aware
        assert_eq!(hashtags("#ÉTÉ #ΩMEGA"), ["été", "ωmega"]);
        // digits are allowed
        assert_eq!(hashtags("#2026 #7.9M"), ["2026", "7"]);
    }

    #[test]
    fn hashtags_thirty_plus_in_first_seen_order() {
        let mut line = String::new();
        for i in 0..35 {
            line.push_str(&format!("#tag{i} #TAG{i} "));
        }
        let tags = hashtags(&line);
        assert_eq!(tags.len(), 35, "{tags:?}");
        assert_eq!(tags[0], "tag0");
        assert_eq!(tags[34], "tag34");
        assert_eq!(tags, hashtags(&line), "deterministic");
    }

    // --------------------------------------------------------------- adb_quote

    #[test]
    fn adb_quote_wraps_and_escapes_single_quotes() {
        assert_eq!(adb_quote("plain"), "'plain'");
        assert_eq!(adb_quote("it's"), "'it'\\''s'");
        assert_eq!(adb_quote(""), "''");
        // a lone quote: the wrapper, the escape and the wrapper close
        let lone = adb_quote("'");
        assert_one_shell_word(&lone);
        assert_eq!(shell_unescape(&lone), "'");
        assert_eq!(lone.chars().filter(|&c| c == '\'').count(), 5);
    }

    #[test]
    fn adb_quote_can_never_end_the_quote_early() {
        let attack = "it's $(touch /tmp/pwned) `id` ; rm -rf ~ && echo hi | tee x > y \"d\"";
        let q = adb_quote(attack);
        assert_one_shell_word(&q);
        assert!(q.starts_with('\'') && q.ends_with('\''));
        assert_eq!(shell_unescape(&q), attack, "payload round-trips");
        // the only quotes in the output are the wrapper plus `'\''` escapes
        let expected_quotes = 2 + 3 * attack.matches('\'').count();
        assert_eq!(q.matches('\'').count(), expected_quotes, "{q:?}");
        // a lone quote, at either end, is still contained
        for probe in ["'", "''", "'''", "x'", "'x", "a'b'c", "') ; id ; ('"] {
            let q = adb_quote(probe);
            assert_one_shell_word(&q);
            assert_eq!(shell_unescape(&q), probe);
        }
    }

    // --------------------------------------------------------------- type_lines

    #[test]
    fn type_lines_splits_paragraphs_and_keeps_blank_lines_empty() {
        let caption = "first paragraph line\n\nsecond $(whoami) `id` ; && | > \"quote\" 'single'\nlast line\n\n";
        let lines = type_lines(caption);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], "'first%sparagraph%sline'");
        assert_eq!(lines[1], "''", "an interior blank line is an empty payload");
        assert_eq!(lines[3], "'last%sline'");
        for l in &lines {
            assert_one_shell_word(l);
        }
        let tricky = shell_unescape(&lines[2]);
        for needle in [
            "$(whoami)",
            "`id`",
            ";",
            "&&",
            "|",
            ">",
            "\"quote\"",
            "'single'",
        ] {
            assert!(tricky.contains(needle), "{needle:?} lost: {tricky:?}");
        }
    }

    #[test]
    fn type_lines_escapes_backslash_space_and_tab() {
        let lines = type_lines("a b\tc\\d");
        assert_eq!(lines.len(), 1);
        assert_eq!(shell_unescape(&lines[0]), "a%sb\\tc\\\\d");
        // empty and whitespace-only captions type nothing
        assert!(type_lines("").is_empty());
        assert!(type_lines("   \n\n\t\n").is_empty());
        // no trailing empty payload from a trailing newline
        assert_eq!(type_lines("only\n"), vec!["'only'".to_string()]);
    }

    #[test]
    fn type_lines_round_trips_emoji_and_cjk() {
        let lines = type_lines("🫠 日本語のキャプション\nnäive café ok");
        assert_eq!(lines.len(), 2, "{lines:?}");
        let first = shell_unescape(&lines[0]);
        assert!(first.contains('🫠'), "{first:?}");
        assert!(first.contains("日本語のキャプション"), "{first:?}");
        let second = shell_unescape(&lines[1]);
        assert!(second.contains("näive"), "{second:?}");
        assert!(second.contains("café"), "{second:?}");
        assert_one_shell_word(&lines[0]);
        assert_one_shell_word(&lines[1]);
    }

    // ---------------------------------------------------------------- char_len

    #[test]
    fn char_len_counts_characters_not_bytes() {
        assert_eq!(char_len(""), 0);
        assert_eq!(char_len("abc"), 3);
        assert_eq!(char_len("é"), 1);
        assert_eq!(char_len("日本"), 2);
        assert_eq!(char_len("🫠"), 1);
        assert_eq!(char_len("e\u{0301}"), 2, "counts code points");
        assert!("日本語".len() > char_len("日本語"), "bytes exceed chars");
    }

    // ---------------------------------------------------------------- real file

    const REAL_COPY_MD: &str =
        "/media/user/vault/projects/carousel-demo-piece/COPY.md";

    #[test]
    fn real_copy_md_when_present() {
        let md = match std::fs::read_to_string(REAL_COPY_MD) {
            Ok(md) => md,
            Err(_) => return, // path not mounted on this box: skip silently
        };
        let caption = from_copy_md(&md).expect("real COPY.md has a caption section");
        assert!(caption.contains("7.9 million"), "{caption:?}");
        assert!(!caption.contains("Kicker:"), "slide copy leaked: {caption:?}");
        assert!(!caption.contains("Hero:"), "slide copy leaked: {caption:?}");
        assert!(!caption.contains("- Head:"), "slide copy leaked: {caption:?}");
        assert!(!caption.contains("Slide copy"), "{caption:?}");
        let tags = hashtags(&caption);
        assert!(tags.len() >= 8, "expected >= 8 hashtags, got {tags:?}");
        assert!(tags.contains(&"ontario".to_string()), "{tags:?}");
        assert!(tags.contains(&"organizedcrime".to_string()), "{tags:?}");
        assert!(char_len(&caption) < 2200, "{}", char_len(&caption));
        // the whole bundle reads through read_caption when the dir is present
        let dir = std::path::Path::new(REAL_COPY_MD)
            .parent()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        if std::path::Path::new(&dir).join("caption.txt").exists()
            || std::path::Path::new(&dir).join("caption.md").exists()
            || std::path::Path::new(&dir).join("post.conf").exists()
        {
            // a bundle that also carries a plain caption file wins by design;
            // nothing to assert here beyond it being non-empty
            let (cap, _src) = read_caption(&dir).unwrap();
            assert!(!cap.is_empty());
        } else {
            let (cap, src) = read_caption(&dir).unwrap();
            assert_eq!(src, "COPY.md");
            assert!(cap.contains("7.9 million"));
        }
    }
}
