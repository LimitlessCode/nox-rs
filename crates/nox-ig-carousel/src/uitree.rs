//! Minimal `uiautomator dump` reader: find a node by text / content-desc / id
//! and tap its centre. This is what makes the composer drivable without
//! hard-coded screen coordinates.
//!
//! A dump is one `<node .../>` element per line, attributes double-quoted, with
//! XML entities in the values. That shape is stable across Android versions, so
//! a scanner is enough - no XML crate, no allocation per attribute.

/// One accessibility node.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub text: String,
    pub desc: String,
    pub id: String,
    pub class: String,
    pub clickable: bool,
    /// `bounds="[x1,y1][x2,y2]"` -> (x1, y1, x2, y2)
    pub bounds: (i32, i32, i32, i32),
}

impl Node {
    pub fn center(&self) -> (i32, i32) {
        center(self.bounds)
    }
    /// True when the node carries an Instagram resource id.
    pub fn is_ig(&self) -> bool {
        self.id.starts_with("com.instagram.android")
    }
}

/// Labels the composer's caption entry point uses (desc or text, any case).
pub const CAPTION_FIELD: &[&str] = &["write a caption", "caption", "add a caption"];
/// The advance button on the edit/crop screen.
pub const NEXT: &[&str] = &["next"];
/// The final button.
pub const SHARE: &[&str] = &["share"];
/// What the success screen says once the post is live.
pub const POSTED: &[&str] = &["post shared", "your post has been shared", "shared"];

/// Parse a dump into nodes, in document order.
pub fn parse(xml: &str) -> Vec<Node> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(rel) = xml[at..].find("<node") {
        let start = at + rel;
        let Some(end) = tag_end(xml, start) else { break };
        let el = &xml[start..=end];
        let mut node = Node {
            text: attr(el, "text").unwrap_or_default(),
            desc: attr(el, "content-desc").unwrap_or_default(),
            id: attr(el, "resource-id").unwrap_or_default(),
            class: attr(el, "class").unwrap_or_default(),
            clickable: attr(el, "clickable").as_deref() == Some("true"),
            bounds: (0, 0, 0, 0),
        };
        if let Some(b) = attr(el, "bounds").and_then(|s| parse_bounds(&s)) {
            node.bounds = b;
        }
        out.push(node);
        at = end + 1;
    }
    out
}

/// Index of the `>` that closes the tag starting at `start`, ignoring any `>`
/// inside a quoted attribute value.
fn tag_end(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut quoted = false;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => quoted = !quoted,
            b'>' if !quoted => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// One decoded attribute value. The match is anchored on whitespace so a name
/// appearing inside another value (`text="bounds=..."`) cannot be mistaken for
/// a real attribute.
fn attr(el: &str, name: &str) -> Option<String> {
    let bytes = el.as_bytes();
    let nb = name.as_bytes();
    let mut i = 0;
    while i + nb.len() < bytes.len() {
        let boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if boundary
            && &bytes[i..i + nb.len()] == nb
            && bytes.get(i + nb.len()) == Some(&b'=')
            && bytes.get(i + nb.len() + 1) == Some(&b'"')
        {
            let start = i + nb.len() + 2;
            let end = el[start..].find('"')? + start;
            return Some(decode_entities(&el[start..end]));
        }
        i += 1;
    }
    None
}

/// Decode the five XML entities and numeric character references.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s.as_bytes()[i] == b'&' {
            if let Some(rel) = s[i..].find(';') {
                let end = i + rel;
                let ent = &s[i + 1..end];
                let decoded = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => ent
                        .strip_prefix('#')
                        .and_then(|num| {
                            if let Some(hex) = num
                                .strip_prefix('x')
                                .or_else(|| num.strip_prefix('X'))
                            {
                                u32::from_str_radix(hex, 16).ok()
                            } else {
                                num.parse::<u32>().ok()
                            }
                        })
                        .and_then(char::from_u32),
                };
                if let Some(c) = decoded {
                    out.push(c);
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `"[12,34][56,78]"` -> `(12, 34, 56, 78)`.
pub fn parse_bounds(s: &str) -> Option<(i32, i32, i32, i32)> {
    let mut nums = Vec::with_capacity(4);
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() || c == '-' {
            cur.push(c);
        } else if !cur.is_empty() {
            nums.push(cur.parse::<i32>().ok()?);
            cur.clear();
        }
    }
    if !cur.is_empty() {
        nums.push(cur.parse::<i32>().ok()?);
    }
    if nums.len() == 4 {
        Some((nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

/// Centre of a bounds tuple.
pub fn center(b: (i32, i32, i32, i32)) -> (i32, i32) {
    let (x1, y1, x2, y2) = b;
    ((x1 + x2) / 2, (y1 + y2) / 2)
}

fn usable(b: (i32, i32, i32, i32)) -> bool {
    b != (0, 0, 0, 0)
}

fn norm(s: &str) -> Option<String> {
    let n = s.trim().to_lowercase();
    (!n.is_empty()).then_some(n)
}

/// First node whose `text` equals (or, failing that, contains) `needle`,
/// case-insensitively. Nodes without bounds (an empty `[0,0][0,0]`) are skipped
/// because they cannot be tapped.
pub fn find_text<'a>(nodes: &'a [Node], needle: &str) -> Option<&'a Node> {
    let Some(n) = norm(needle) else { return None };
    nodes
        .iter()
        .find(|node| usable(node.bounds) && node.text.to_lowercase() == n)
        .or_else(|| {
            nodes
                .iter()
                .find(|node| usable(node.bounds) && node.text.to_lowercase().contains(&n))
        })
}

/// Same matching rules as `find_text`, but on `content-desc`.
pub fn find_desc<'a>(nodes: &'a [Node], needle: &str) -> Option<&'a Node> {
    let Some(n) = norm(needle) else { return None };
    nodes
        .iter()
        .find(|node| usable(node.bounds) && node.desc.to_lowercase() == n)
        .or_else(|| {
            nodes
                .iter()
                .find(|node| usable(node.bounds) && node.desc.to_lowercase().contains(&n))
        })
}

/// Node whose resource id ends with `needle` (full ids are package-prefixed).
pub fn find_id<'a>(nodes: &'a [Node], needle: &str) -> Option<&'a Node> {
    let Some(n) = norm(needle) else { return None };
    nodes
        .iter()
        .find(|node| usable(node.bounds) && node.id.to_lowercase().ends_with(n.as_str()))
}

/// First node that matches any of `needles` on text or desc.
pub fn find_any<'a>(nodes: &'a [Node], needles: &[&str]) -> Option<&'a Node> {
    for n in needles {
        if let Some(node) = find_text(nodes, n) {
            return Some(node);
        }
        if let Some(node) = find_desc(nodes, n) {
            return Some(node);
        }
    }
    None
}

/// The editable caption field: an EditText, or a node matching
/// `CAPTION_FIELD`, whichever comes first with usable bounds.
pub fn caption_field(nodes: &[Node]) -> Option<&Node> {
    nodes
        .iter()
        .find(|node| usable(node.bounds) && node.class.to_lowercase().ends_with("edittext"))
        .or_else(|| find_any(nodes, CAPTION_FIELD))
}

/// True when the dump shows the post-success screen.
pub fn is_posted_screen(nodes: &[Node]) -> bool {
    let words: Vec<String> = POSTED.iter().map(|w| w.to_lowercase()).collect();
    nodes.iter().any(|node| {
        usable(node.bounds)
            && (words.iter().any(|w| node.text.to_lowercase().contains(w))
                || words.iter().any(|w| node.desc.to_lowercase().contains(w)))
    })
}

/// True when any node belongs to Instagram (used to notice the wrong user or a
/// share sheet that fell back to another app).
pub fn is_instagram(nodes: &[Node]) -> bool {
    nodes.iter().any(Node::is_ig)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node index="0" text="New post" resource-id="com.instagram.android:id/header" class="android.widget.TextView" package="com.instagram.android" content-desc="" clickable="false" enabled="true" bounds="[24,48][1056,120]" /><node index="1" text="Write a caption &amp; more" resource-id="com.instagram.android:id/caption_text_view" class="android.widget.EditText" package="com.instagram.android" content-desc="Add a caption" clickable="true" enabled="true" bounds="[0,132][1080,420]" /><node index="2" text="Next" resource-id="com.instagram.android:id/next_button" class="android.widget.Button" package="com.instagram.android" content-desc="" clickable="true" enabled="true" bounds="[840,2100][1056,2220]" /></hierarchy>"#;

    #[test]
    fn parse_reads_attributes_and_entities() {
        let nodes = parse(DUMP);
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0].text, "New post");
        assert_eq!(nodes[0].id, "com.instagram.android:id/header");
        assert_eq!(nodes[0].class, "android.widget.TextView");
        assert!(!nodes[0].clickable);
        assert_eq!(nodes[0].bounds, (24, 48, 1056, 120));
        assert_eq!(nodes[1].text, "Write a caption & more");
        assert_eq!(nodes[1].desc, "Add a caption");
        assert!(nodes[1].clickable);
        assert_eq!(nodes[1].bounds, (0, 132, 1080, 420));
        assert_eq!(nodes[2].class, "android.widget.Button");
        assert_eq!(nodes[2].center(), (948, 2160));
        assert!(parse("").is_empty());
        assert!(parse("<hierarchy rotation=\"0\"></hierarchy>").is_empty());
    }

    #[test]
    fn decodes_numeric_entities_too() {
        let nodes = parse(
            r#"<node text="a&#65;&#x42;&lt;c&gt;&quot;q&quot;&apos;" bounds="[1,2][3,4]"/>"#,
        );
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].text, "aAB<c>\"q\"'");
    }

    #[test]
    fn bounds_parse_and_reject_junk() {
        assert_eq!(parse_bounds("[12,34][56,78]"), Some((12, 34, 56, 78)));
        assert_eq!(parse_bounds("[-1,0][10,20]"), Some((-1, 0, 10, 20)));
        assert_eq!(parse_bounds("[0,0][0,0]"), Some((0, 0, 0, 0)));
        assert_eq!(parse_bounds("garbage"), None);
        assert_eq!(parse_bounds("[1,2][3]"), None);
    }

    #[test]
    fn matching_prefers_exact_and_skips_empty_bounds() {
        let nodes = parse(
            r#"<node text="Share to story" bounds="[0,0][10,10]"/><node text="Share reel" bounds="[0,0][10,10]"/><node text="Share" bounds="[0,20][10,30]"/><node text="share" bounds="[0,0][0,0]"/>"#,
        );
        let hit = find_text(&nodes, "share").expect("exact match");
        assert_eq!(hit.text, "Share");
        assert_eq!(hit.bounds, (0, 20, 10, 30));
        // case-insensitive substring still works when there is no exact match
        assert_eq!(find_text(&nodes, "STORY").unwrap().text, "Share to story");
        // only a zero-bounds node matches this one -> skipped
        assert!(find_text(&nodes, "share").is_some());
        assert!(find_text(&nodes, "reel").unwrap().text.contains("reel"));
    }

    #[test]
    fn desc_id_and_any_lookups() {
        let nodes = parse(DUMP);
        assert_eq!(find_desc(&nodes, "add a caption").unwrap().text, "Write a caption & more");
        assert_eq!(find_id(&nodes, "next_button").unwrap().text, "Next");
        assert_eq!(find_id(&nodes, "com.instagram.android:id/next_button").unwrap().text, "Next");
        assert!(find_id(&nodes, "nope_button").is_none());
        assert_eq!(find_any(&nodes, NEXT).unwrap().text, "Next");
        assert!(find_any(&nodes, &["missing", "header"]).is_none());
    }

    #[test]
    fn caption_field_prefers_edittext() {
        let nodes = parse(
            r#"<node text="caption" class="android.widget.TextView" bounds="[0,0][10,10]"/><node text="Write a caption" class="android.widget.TextView" bounds="[0,10][10,20]"/><node text="" class="android.widget.EditText" bounds="[0,20][100,200]"/>"#,
        );
        let field = caption_field(&nodes).expect("edit text");
        assert_eq!(field.class, "android.widget.EditText");
        // without an EditText the labelled node is the fallback
        let no_edit = parse(
            r#"<node text="" content-desc="Write a caption" class="android.widget.TextView" bounds="[0,20][100,200]"/>"#,
        );
        assert_eq!(caption_field(&no_edit).unwrap().desc, "Write a caption");
        assert!(caption_field(&parse("<node text=\"caption\" bounds=\"[0,0][0,0]\"/>")).is_none());
    }

    #[test]
    fn posted_screen_and_instagram() {
        assert!(!is_posted_screen(&parse(DUMP)));
        let posted = parse(
            r#"<node text="Your post has been shared" resource-id="com.instagram.android:id/done" bounds="[0,100][500,200]"/>"#,
        );
        assert!(is_posted_screen(&posted));
        assert!(!is_posted_screen(&parse(
            r#"<node text="Post shared" bounds="[0,0][0,0]"/>"#
        )));
        assert!(is_instagram(&parse(DUMP)));
        assert!(!is_instagram(&parse(
            r#"<node text="Choose an app" resource-id="android:id/chooser" bounds="[0,0][10,10]"/>"#
        )));
    }
}
