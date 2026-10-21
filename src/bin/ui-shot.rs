//! Headless UI renderer: draws the chrome into a framebuffer and writes a PPM,
//! so the layout can be checked without a compositor.
//!
//! Usage: ui-shot [--tray] [--rows N] [--tip ACTION] [--out PATH]
//!                 [--icons [PACK]] [--settings [PACK]] [--ig [DIR]]
//!
//! `--tip ACTION` runs the real hover path (dwell + label + placement) and
//! paints the resulting panel, so the tooltip can be checked without a
//! compositor: the output line carries its rect for the gate to assert on.
//!
//! `--icons [PACK]` and `--settings [PACK]` render the pack contact sheet and
//! the pop-out settings panel through the real painter into a PNG. Both are
//! completely headless: no X connection is opened at all.
//!
//! `--ig [DIR]` does the same for the Instagram carousel pop-out: it reads the
//! bundles in DIR (read-only) when one is given and otherwise paints the demo
//! rows, so the PNG always shows a list. `--no-default-features` drops the
//! flag's body with the `ig-carousel` module it draws.
use nox_rs::render::{Fonts, Painter};
use nox_rs::types::{Action, Item, ItemState};
use nox_rs::{icons, icons_gen, ui, x11};
use std::time::{Duration, Instant};

// `src/settings.rs` is a library module (`nox_rs::settings`, see
// docs/ICONS-INTERFACE.md) -- the same one main.rs paints. Nothing here is
// duplicated: the panel is drawn through its real public API.
use nox_rs::settings;

const REG: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";
const BOLD: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf";

/// `--tip` takes the Debug name of an action ("Mirror"), or "share"/"remove"
/// for the per-row targets.
fn parse_action(s: &str) -> Option<Action> {
    let want = s.trim().trim_start_matches("Action::");
    for a in ui::GLYPH_ACTIONS {
        if format!("{a:?}").eq_ignore_ascii_case(want) {
            return Some(a);
        }
    }
    match want.to_ascii_lowercase().as_str() {
        "share" => Some(Action::ShareRow(0)),
        "remove" => Some(Action::RemoveRow(0)),
        _ => None,
    }
}

/// Every char drawn by `ui::glyph()` must have a real glyph in the font, or it
/// shows up as a tofu box. Returns the (action, char) pairs that are missing.
fn check_glyphs(path: &str) -> Vec<(Action, char)> {
    let Ok(data) = std::fs::read(path) else {
        return Vec::new();
    };
    let Ok(font) = fontdue::Font::from_bytes(data, fontdue::FontSettings::default()) else {
        return Vec::new();
    };
    let mut missing = Vec::new();
    for a in ui::GLYPH_ACTIONS {
        for ch in ui::glyph(a).chars() {
            if font.lookup_glyph_index(ch) == 0 {
                missing.push((a, ch));
            }
        }
    }
    missing
}

/// Consume the optional directory argument after `--ig`. A following `--flag`
/// is never taken as a directory.
fn take_dir(args: &[String], i: &mut usize) -> Option<String> {
    if let Some(a) = args.get(*i + 1) {
        if !a.starts_with("--") {
            *i += 1;
            return Some(a.clone());
        }
    }
    None
}

/// Consume the optional pack argument after `--icons` / `--settings`, or fall
/// back to the default pack. A following `--flag` is never taken as a pack.
fn take_pack(args: &[String], i: &mut usize) -> String {
    if let Some(a) = args.get(*i + 1) {
        if !a.starts_with("--") {
            *i += 1;
            return a.clone();
        }
    }
    icons::default_pack().to_string()
}

fn load_fonts() -> Fonts {
    match Fonts::load(REG, BOLD) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("ui-shot: {e}");
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- text helper
//
// Same correction as `ui::text_top`: Painter::text positions glyphs with the
// fontdue `ymin` inverted, so pass `top + ascent - 2*(ymin+height)` per glyph.

fn ascent(f: &fontdue::Font, px: u8) -> i32 {
    f.horizontal_line_metrics(px as f32)
        .map(|m| m.ascent.abs().round() as i32)
        .unwrap_or((px as i32 * 3) / 4)
}

fn text_top(
    p: &mut Painter,
    f: &mut Fonts,
    x: i32,
    top: i32,
    s: &str,
    px: u8,
    bold: bool,
    c: u32,
) -> i32 {
    let a = ascent(if bold { &f.bold } else { &f.regular }, px);
    let mut pen = x;
    let mut buf = [0u8; 4];
    for ch in s.chars() {
        let m = if bold {
            f.bold.metrics(ch, px as f32)
        } else {
            f.regular.metrics(ch, px as f32)
        };
        let off = m.ymin + m.height as i32;
        let cs = ch.encode_utf8(&mut buf);
        p.text(f, pen, top + a - 2 * off, cs, px, c);
        pen += m.advance_width.round() as i32;
    }
    pen - x
}

// ---------------------------------------------------------------- PNG writer
//
// A dependency-free PNG: zlib with *stored* deflate blocks (BTYPE=00), RGB8.
// That is a fully valid PNG stream, just uncompressed, which is plenty for a
// few hundred kilobytes of screenshot.

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    crc ^ 0xffff_ffff
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Write `rgb` (w*h*3 bytes) as an RGB8 PNG.
fn write_png(path: &str, w: u32, h: u32, rgb: &[u8]) -> std::io::Result<()> {
    let stride = (w * 3) as usize;
    let mut raw = Vec::with_capacity((stride + 1) * h as usize);
    for y in 0..h as usize {
        raw.push(0u8); // filter: none
        raw.extend_from_slice(&rgb[y * stride..(y + 1) * stride]);
    }

    let mut z: Vec<u8> = vec![0x78, 0x01]; // zlib, deflate, 32K window
    let mut i = 0;
    while i < raw.len() {
        let n = (raw.len() - i).min(65535);
        let last = i + n == raw.len();
        z.push(if last { 1 } else { 0 }); // BFINAL + BTYPE=00, byte aligned
        z.extend_from_slice(&(n as u16).to_le_bytes());
        z.extend_from_slice(&(!(n as u16)).to_le_bytes());
        z.extend_from_slice(&raw[i..i + n]);
        i += n;
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // depth 8, colour type 2 (RGB)
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &z);
    png_chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}

fn rgb_bytes(pix: &[u32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(pix.len() * 3);
    for &c in pix {
        v.push(((c >> 16) & 0xff) as u8);
        v.push(((c >> 8) & 0xff) as u8);
        v.push((c & 0xff) as u8);
    }
    v
}

// ---------------------------------------------------------------- jobs

/// The icon contact sheet: 18 columns, each showing the pack's icon at 34, 26
/// and 18 px with the canonical name underneath.
fn run_icons(pack: &str, out: Option<&str>) {
    if !icons::has_pack(pack) {
        eprintln!("ui-shot: unknown pack {pack:?}");
        std::process::exit(2);
    }
    let out = out
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("assets/icons-app-{pack}.png"));

    let canons = icons_gen::CANON;
    let n = canons.len();
    let col_w = 64;
    let margin = 12;
    let y34 = 48;
    let y26 = y34 + 34 + 8;
    let y18 = y26 + 26 + 8;
    let name_top = y18 + 18 + 6;
    let w = margin * 2 + col_w * n as i32;
    let h = name_top + 14 + margin;

    let mut fonts = load_fonts();
    let mut pix = vec![0u32; (w * h) as usize];
    {
        let mut p = Painter::new(&mut pix, w, h);
        p.clear(ui::BG);
        text_top(&mut p, &mut fonts, margin, 12, &format!("ICONS  {pack}"), 14, true, ui::FG);
        for (ci, canon) in canons.iter().enumerate() {
            let cx = margin + ci as i32 * col_w;
            for (px, y) in [(icons::BIG_PX, y34), (icons::RAIL_PX, y26), (icons::ROW_PX, y18)] {
                if let Some(m) = icons::lookup(canon, pack, px) {
                    let x = cx + (col_w - m.w as i32) / 2;
                    p.blit_alpha(&m, x, y, ui::FG, 255);
                }
            }
            let tw = fonts.text_w(canon, 9, false);
            text_top(&mut p, &mut fonts, cx + (col_w - tw) / 2, name_top, canon, 9, false, ui::DIM);
        }
    }

    if let Err(e) = write_png(&out, w as u32, h as u32, &rgb_bytes(&pix)) {
        eprintln!("ui-shot: {e}");
        std::process::exit(1);
    }
    println!("icons={pack} n={n} sizes=34,26,18 out={out}");
}

/// The pop-out settings panel at its exact toplevel size.
fn run_settings(pack: &str, out: Option<&str>) {
    if !icons::has_pack(pack) {
        eprintln!("ui-shot: unknown pack {pack:?}");
        std::process::exit(2);
    }
    let out = out
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("assets/icons-settings-{pack}.png"));

    let (w, h) = settings::fixed_size();
    let mut fonts = load_fonts();
    let mut s = settings::Settings::new();
    let mut pix = vec![0u32; (w * h) as usize];
    {
        let mut p = Painter::new(&mut pix, w, h);
        s.draw(&mut p, &mut fonts, pack);
    }

    if let Err(e) = write_png(&out, w as u32, h as u32, &rgb_bytes(&pix)) {
        eprintln!("ui-shot: {e}");
        std::process::exit(1);
    }
    println!(
        "settings={pack} size={w}x{h} rows={} out={out}",
        icons::packs().len()
    );
}

// ---------------------------------------------------------------- IG panel

/// The rows `--ig` paints when no directory was given (or the directory had
/// no bundles): one ready bundle with a real-looking caption, one already
/// posted, one that cannot be posted. Bumped by hand only.
#[cfg(feature = "ig-carousel")]
fn demo_rows() -> Vec<nox_rs::igpost::Row> {
    use nox_rs::igpost::Row;
    vec![
        Row {
            id: "demo-piece".into(),
            dir: "/home/user/Pictures/ig-carousels/demo-piece".into(),
            slides: 3,
            caption_chars: 412,
            ok: true,
            posted: false,
            user: String::new(),
            caption: "the demo bust, three ways\n\nplaster, resin, and a 3d print \
                      straight off the printer before sanding.\n\nthe middle one is still \
                      my favourite - the seam line is part of the story now.\n\n\
                      #sculpture #process #demo"
                .into(),
            issues: vec![
                "slide 2 is 1080x1440 (4:5 target is 1080x1350)".into(),
                "caption has only 3 hashtags".into(),
            ],
        },
        Row {
            id: "demo-lookbook".into(),
            dir: "/home/user/Pictures/ig-carousels/demo-lookbook".into(),
            slides: 5,
            caption_chars: 980,
            ok: true,
            posted: true,
            user: "0".into(),
            caption: "demo lookbook, shot on the walk back down.\n\n#lookbook #ridge".into(),
            issues: Vec::new(),
        },
        Row {
            id: "draft-wip".into(),
            dir: "/home/user/Pictures/ig-carousels/draft-wip".into(),
            slides: 0,
            caption_chars: 64,
            ok: false,
            posted: false,
            user: String::new(),
            caption: "still writing this one".into(),
            issues: vec!["no slides in slides/ (png, jpg, jpeg, webp)".into()],
        },
    ]
}

/// One `Bundle` from the carousel crate as the panel wants it. Read-only: the
/// shot never touches a bundle, it only reads what `discover` already found.
#[cfg(feature = "ig-carousel")]
fn row_of(b: &nox_ig_carousel::Bundle) -> nox_rs::igpost::Row {
    nox_rs::igpost::Row {
        id: b.id.clone(),
        dir: b.dir.clone(),
        slides: b.slides.len(),
        caption_chars: b.caption.chars().count(),
        ok: b.ok(),
        posted: nox_ig_carousel::plan::is_posted_dir(&b.dir),
        user: b.meta.user.clone().unwrap_or_default(),
        caption: b.caption.clone(),
        issues: b.issues.iter().map(|i| i.msg.clone()).collect(),
    }
}

/// The Instagram carousel pop-out at its exact toplevel size.
#[cfg(feature = "ig-carousel")]
fn run_ig(dir: Option<&str>, out: Option<&str>) {
    use nox_rs::igpost;

    let out = out
        .map(|s| s.to_string())
        .unwrap_or_else(|| "assets/ig-panel.png".to_string());

    let (rows, src) = match dir {
        Some(d) => {
            let rows: Vec<igpost::Row> = nox_ig_carousel::manifest::discover(d)
                .iter()
                .map(row_of)
                .collect();
            if rows.is_empty() {
                // an empty (or missing) root must still write a useful shot
                (demo_rows(), "demo")
            } else {
                (rows, d)
            }
        }
        None => (demo_rows(), "demo"),
    };
    let n = rows.len();

    let (w, h) = igpost::fixed_size();
    let mut fonts = load_fonts();
    let mut panel = igpost::Panel::new();
    panel.open = true;
    panel.set_rows(rows);
    panel.push_log(format!("discovered {n} bundle(s)"));
    panel.push_log("dry-run: nothing is sent to the phone");
    let mut pix = vec![0u32; (w * h) as usize];
    {
        let mut p = Painter::new(&mut pix, w, h);
        panel.draw(&mut p, &mut fonts);
    }

    if let Err(e) = write_png(&out, w as u32, h as u32, &rgb_bytes(&pix)) {
        eprintln!("ui-shot: {e}");
        std::process::exit(1);
    }
    println!("ig={src} size={w}x{h} rows={n} out={out}");
}

/// `--no-default-features` drops the panel module, so the flag reports itself
/// instead of silently painting the chrome.
#[cfg(not(feature = "ig-carousel"))]
fn run_ig(_dir: Option<&str>, _out: Option<&str>) {
    eprintln!("ui-shot: --ig needs the ig-carousel feature (default on)");
    std::process::exit(2);
}

/// The existing chrome shot: unchanged behaviour and stdout line.
fn run_chrome(tray: bool, rows: usize, out: Option<String>, tip: Option<Action>) {
    let out = out.unwrap_or_else(|| "/tmp/nox-rs-ui.ppm".to_string());

    let base_h = 982;
    let pad = ui::PAD;
    let vh = base_h - 2 * pad;
    let vw = ((vh as f64) * (1440.0 / 2960.0)).round() as i32;
    let base_w = 2 * (pad + ui::STRIP + ui::GAP) + vw;
    let tray_w = 300;
    let l = ui::build(base_w, base_h, tray, tray_w, rows);

    let mut items: Vec<Item> = Vec::new();
    for n in 0..rows {
        let mut it = Item::new(&format!("/tmp/nox-shot-{n}.png"));
        match n {
            0 => {
                it.state = ItemState::Sent;
                it.uri = Some("content://media/external/images/media/1000000400".into());
            }
            1 => {
                it.state = ItemState::Sending;
            }
            2 => {
                it.state = ItemState::Failed;
                it.note = "device offline".into();
            }
            _ => {}
        }
        items.push(it);
    }

    // Prove the glyph table against the same font the painter uses: a codepoint
    // DejaVuSans lacks renders as a tofu box, so refuse to write an image with
    // one. This is the headless equivalent of eyeballing every button.
    let missing = check_glyphs(REG);
    if !missing.is_empty() {
        for (a, ch) in &missing {
            eprintln!(
                "ui-shot: glyph {a:?} uses U+{:04X} {ch:?} which DejaVuSans.ttf does not have",
                *ch as u32
            );
        }
        eprintln!("ui-shot: {} missing glyph(s)", missing.len());
        std::process::exit(2);
    }

    let mut fonts = load_fonts();

    let (w, h) = (l.window.w, l.window.h);
    let mut pix = vec![0u32; (w * h) as usize];
    let mut tip_line = "tip=none".to_string();
    {
        let mut p = Painter::new(&mut pix, w, h);
        let mut u = ui::Ui::new();
        u.tray_open = tray;
        u.arm_ig = true;
        u.mirrors = true;
        u.user = "U10".into();
        u.status = "idle".into();
        u.draw(&mut p, &mut fonts, &l, &items, false);
        if let Some(a) = tip {
            // the real path: a hover that started `TIP_DWELL_MS` ago is due
            u.note_hover(Some(a), Instant::now() - Duration::from_millis(ui::TIP_DWELL_MS as u64));
            match u.take_tooltip(&l, Instant::now(), &mut fonts) {
                Some(t) => {
                    ui::tip_paint(&mut p, &mut fonts, t.at, t.title, &t.hint);
                    tip_line = format!(
                        "tip={:?} rect=({},{},{},{}) title={:?} hint={:?}",
                        t.action, t.at.x, t.at.y, t.at.w, t.at.h, t.title, t.hint
                    );
                }
                None => tip_line = format!("tip=none for {a:?}"),
            }
        }
    }

    // write a P6 PPM (no image crate needed)
    let mut buf = format!("P6\n{w} {h}\n255\n").into_bytes();
    for px in &pix {
        buf.push(((px >> 16) & 0xff) as u8);
        buf.push(((px >> 8) & 0xff) as u8);
        buf.push((px & 0xff) as u8);
    }
    if let Err(e) = std::fs::write(&out, &buf) {
        eprintln!("ui-shot: {e}");
        std::process::exit(1);
    }
    println!(
        "ui-shot: {} {}x{} tray={} rows={} video={} {} (X depth probe: {})",
        out,
        w,
        h,
        tray,
        rows,
        l.video,
        tip_line,
        x11::DEPTH_FROM_PARENT
    );
}

enum Job {
    Chrome,
    Icons(String),
    Settings(String),
    Ig(Option<String>),
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut tray = false;
    let mut rows: usize = 2;
    let mut out: Option<String> = None;
    let mut tip: Option<Action> = None;
    let mut job = Job::Chrome;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--tray" => tray = true,
            "--tip" => {
                i += 1;
                tip = args.get(i).and_then(|s| parse_action(s));
            }
            "--rows" => {
                i += 1;
                rows = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(2);
            }
            "--out" => {
                i += 1;
                out = args.get(i).cloned();
            }
            "--icons" => job = Job::Icons(take_pack(&args, &mut i)),
            "--settings" => job = Job::Settings(take_pack(&args, &mut i)),
            "--ig" => job = Job::Ig(take_dir(&args, &mut i)),
            _ => {}
        }
        i += 1;
    }

    match job {
        Job::Icons(pack) => run_icons(&pack, out.as_deref()),
        Job::Settings(pack) => run_settings(&pack, out.as_deref()),
        Job::Ig(dir) => run_ig(dir.as_deref(), out.as_deref()),
        Job::Chrome => run_chrome(tray, rows, out, tip),
    }
}
