//! Headless UI renderer: draws the chrome into a framebuffer and writes a PPM,
//! so the layout can be checked without a compositor. Owner: w3.
//!
//! Usage: ui-shot [--tray] [--rows N] [--tip ACTION] [--out /tmp/nox-rs-ui.ppm]
//!
//! `--tip ACTION` runs the real hover path (dwell + label + placement) and
//! paints the resulting panel, so the tooltip can be checked without a
//! compositor: the output line carries its rect for the gate to assert on.
use nox_rs::render::{Fonts, Painter};
use nox_rs::types::{Action, Item, ItemState};
use nox_rs::{ui, x11};
use std::time::{Duration, Instant};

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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut tray = false;
    let mut rows: usize = 2;
    let mut out = "/tmp/nox-rs-ui.ppm".to_string();
    let mut tip: Option<Action> = None;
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
                out = args.get(i).cloned().unwrap_or(out);
            }
            _ => {}
        }
        i += 1;
    }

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
    let missing = check_glyphs("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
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

    let mut fonts = match Fonts::load(
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("ui-shot: {e}");
            std::process::exit(1);
        }
    };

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
