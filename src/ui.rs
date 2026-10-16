//! Geometry + drawing + hit-testing for the chrome. Owned by w3: extend freely,
//! but keep the signatures below (they are the frozen interface).
//!
//! Layout contract, in WINDOW-RELATIVE pixels:
//!   * the video child sits at (PAD+STRIP+GAP, PAD) and NEVER moves: the tray
//!     extends the window to the right instead of covering the mirror, because
//!     the reparented scrcpy window is an X child stacked ABOVE our pixels.
//!   * window width  = PAD + STRIP + GAP + VW + GAP + STRIP + PAD
//!   * tray open     = that, plus TRAY_GAP + tray_w on the right
//!   * VH            = base_h - 2*PAD
use crate::render::{Fonts, Painter};
use crate::types::{Action, Item, ItemState, Rect};
use fontdue::Font;

pub const PAD: i32 = 6;
pub const STRIP: i32 = 46;
pub const GAP: i32 = 14;
pub const BTN: i32 = 46;
pub const PITCH: i32 = 50;
pub const TRAY_GAP: i32 = 4;

/// Left rail, top to bottom.
pub const LEFT: [Action; 9] = [
    Action::Power,
    Action::VolUp,
    Action::VolDown,
    Action::Mute,
    Action::Home,
    Action::Back,
    Action::Recents,
    Action::TypeInput,
    Action::Rotate,
];

/// Right rail, top to bottom.
pub const RIGHT: [Action; 10] = [
    Action::ScreenOff,
    Action::Mirror,
    Action::Transfers,
    Action::PickFiles,
    Action::ArmIg,
    Action::ClearDone,
    Action::None,
    Action::None,
    Action::DragStart,
    Action::Quit,
];

/// Every action `glyph()` has a mark for. The glyph-coverage checks (unit test
/// and ui-shot) walk this list so a bad codepoint can never slip through.
pub const GLYPH_ACTIONS: [Action; 17] = [
    Action::Power,
    Action::VolUp,
    Action::VolDown,
    Action::Mute,
    Action::Home,
    Action::Back,
    Action::Recents,
    Action::TypeInput,
    Action::Rotate,
    Action::ScreenOff,
    Action::Mirror,
    Action::Transfers,
    Action::PickFiles,
    Action::ArmIg,
    Action::ClearDone,
    Action::DragStart,
    Action::Quit,
];

#[derive(Clone, Debug)]
pub struct Layout {
    pub window: Rect,
    pub video: Rect,
    pub left: Vec<Rect>,
    pub right: Vec<Rect>,
    pub tray: Option<Rect>,
    /// (row, share button, remove button)
    pub rows: Vec<(Rect, Rect, Rect)>,
    /// the three tray chips: files, IG-on-drop, clear
    pub chips: Vec<(Rect, Action)>,
    pub status: Rect,
}

impl Layout {
    pub fn video_width(base_w: i32) -> i32 {
        (base_w - 2 * (PAD + STRIP + GAP)).max(1)
    }

    pub fn find(&self, a: Action) -> Option<Rect> {
        for (i, act) in LEFT.iter().enumerate() {
            if *act == a {
                return self.left.get(i).copied();
            }
        }
        for (i, act) in RIGHT.iter().enumerate() {
            if *act == a {
                return self.right.get(i).copied();
            }
        }
        for (r, act) in &self.chips {
            if *act == a {
                return Some(*r);
            }
        }
        None
    }

    pub fn transfers_btn(&self) -> Option<Rect> {
        self.find(Action::Transfers)
    }
    pub fn quit_btn(&self) -> Option<Rect> {
        self.find(Action::Quit)
    }
    pub fn mirror_btn(&self) -> Option<Rect> {
        self.find(Action::Mirror)
    }
}

/// Pure geometry: no state, so tests can assert the invariants directly.
pub fn build(base_w: i32, base_h: i32, tray_open: bool, tray_w: i32, n_rows: usize) -> Layout {
    let vh = base_h - 2 * PAD;
    let vw = Layout::video_width(base_w);
    let video = Rect::new(PAD + STRIP + GAP, PAD, vw, vh);
    let total_w = if tray_open {
        base_w + TRAY_GAP + tray_w
    } else {
        base_w
    };
    let window = Rect::new(0, 0, total_w, base_h);

    let lx = PAD;
    let rx = PAD + STRIP + GAP + vw + GAP;
    let left: Vec<Rect> = (0..LEFT.len())
        .map(|i| Rect::new(lx, PAD + 4 + i as i32 * PITCH, BTN, BTN))
        .collect();
    let right: Vec<Rect> = (0..RIGHT.len())
        .map(|i| Rect::new(rx, PAD + 4 + i as i32 * PITCH, BTN, BTN))
        .collect();

    let tray = if tray_open {
        Some(Rect::new(base_w + TRAY_GAP, PAD, tray_w, vh))
    } else {
        None
    };

    let mut rows = Vec::new();
    let mut chips = Vec::new();
    if let Some(t) = tray {
        let cx = t.x + 8;
        let cy = t.y + 8;
        chips.push((Rect::new(cx, cy + 44, 58, 20), Action::PickFiles));
        chips.push((Rect::new(cx + 62, cy + 44, 75, 20), Action::ArmIg));
        chips.push((Rect::new(cx + 141, cy + 44, 48, 20), Action::ClearDone));
        let mut ry = cy + 76;
        for _ in 0..n_rows {
            if ry + 34 > t.bottom() {
                break;
            }
            // share and remove are separate, non-overlapping targets so a click
            // on either one always resolves to exactly that action
            let rm = Rect::new(t.right() - 26, ry + 7, 18, 18);
            let share = Rect::new(t.right() - 100, ry + 7, 70, 18);
            rows.push((Rect::new(cx, ry, t.w - 16, 32), share, rm));
            ry += 38;
        }
    }
    Layout {
        window,
        video,
        left,
        right,
        tray,
        rows,
        chips,
        status: Rect::new(PAD, base_h - PAD - 16, STRIP, 16),
    }
}

#[derive(Clone, Debug)]
pub struct Ui {
    pub tray_open: bool,
    pub arm_ig: bool,
    pub drop_hot: bool,
    pub hover: Option<Action>,
    pub drag: Option<(i32, i32)>,
    pub status: String,
    pub user: String,
    pub mirrors: bool,
}

impl Default for Ui {
    fn default() -> Self {
        Ui {
            tray_open: false,
            arm_ig: false,
            drop_hot: false,
            hover: None,
            drag: None,
            status: String::new(),
            user: "?".into(),
            mirrors: true,
        }
    }
}

impl Ui {
    pub fn new() -> Self {
        Ui::default()
    }

    /// Window size for the current UI state (tray state changes the width).
    pub fn window_size(&self, base_w: i32, base_h: i32, tray_w: i32) -> (i32, i32) {
        if self.tray_open {
            (base_w + TRAY_GAP + tray_w, base_h)
        } else {
            (base_w, base_h)
        }
    }

    /// What a click at (x, y) means. `n_rows` gates the per-row targets.
    pub fn hit(&self, l: &Layout, x: i32, y: i32, n_rows: usize) -> Action {
        for (r, a) in l.chips.iter() {
            if r.contains(x, y) {
                return *a;
            }
        }
        for i in 0..n_rows.min(l.rows.len()) {
            let (row, share, rm) = l.rows[i];
            if rm.contains(x, y) {
                return Action::RemoveRow(i);
            }
            if share.contains(x, y) {
                return Action::ShareRow(i);
            }
            if row.contains(x, y) {
                return Action::ShareRow(i);
            }
        }
        for (i, r) in l.left.iter().enumerate() {
            if r.contains(x, y) {
                return LEFT[i];
            }
        }
        for (i, r) in l.right.iter().enumerate() {
            if r.contains(x, y) {
                return RIGHT[i];
            }
        }
        Action::None
    }

    pub fn draw(
        &mut self,
        p: &mut Painter,
        f: &mut Fonts,
        l: &Layout,
        items: &[Item],
        drop_hot: bool,
    ) {
        crate::ui::draw_impl(self, p, f, l, items, drop_hot);
    }
}

pub const BG: u32 = crate::render::rgb(0x12, 0x12, 0x12);
pub const BG2: u32 = crate::render::rgb(0x1b, 0x1b, 0x1d);
pub const BTNBG: u32 = crate::render::rgb(0x1a, 0x1a, 0x1e);
pub const HOVER: u32 = crate::render::rgb(0x2d, 0x38, 0x4a);
pub const FG: u32 = crate::render::rgb(0xdc, 0xdc, 0xdc);
pub const DIM: u32 = crate::render::rgb(0x8a, 0x8a, 0x8f);
pub const ACC: u32 = crate::render::rgb(0x4f, 0x9d, 0xf7);
pub const OK: u32 = crate::render::rgb(0x4c, 0xaf, 0x50);
pub const WARN: u32 = crate::render::rgb(0xd0, 0x50, 0x50);
pub const WHITE: u32 = crate::render::rgb(0xff, 0xff, 0xff);

/// Glyph shown for a rail button. Every codepoint here is present in
/// DejaVuSans.ttf (checked by the unit test and by ui-shot); the previous set
/// used U+23FB/U+24DC/... which the font does not have and rendered as tofu.
pub fn glyph(a: Action) -> &'static str {
    match a {
        Action::Power => "P",
        Action::VolUp => "▲",
        Action::VolDown => "▼",
        Action::Mute => "M",
        Action::Home => "⌂",
        Action::Back => "◀",
        Action::Recents => "▤",
        Action::TypeInput => "⌨",
        Action::Rotate => "⟳",
        Action::ScreenOff => "☾",
        Action::Mirror => "▶",
        Action::Transfers => "⇅",
        Action::PickFiles => "+",
        Action::ArmIg => "@",
        Action::ClearDone => "✕",
        Action::DragStart => "≡",
        Action::Quit => "Q",
        _ => "·",
    }
}

/// fontdue's `ascent` is the distance from the top of the line to the baseline.
/// A top-left origin therefore needs `top + ascent` to become a real baseline
/// (`.abs()` keeps us correct whether the font reports it positive or negative).
fn ascent(f: &Font, px: u8) -> i32 {
    f.horizontal_line_metrics(px as f32)
        .map(|m| m.ascent.abs().round() as i32)
        .unwrap_or((px as i32 * 3) / 4)
}

/// Draw `s` with the top of its line at `top`. Returns the advance width.
///
/// `Painter::text` takes a baseline, but it positions each glyph bitmap with
/// `screen_top = baseline + ymin + height`. fontdue's `ymin` is the *bottom* of
/// the glyph in a positive-y-up space, so the correct screen top is really
/// `baseline - ymin - height`. Passing `baseline - 2*(ymin+height)` per glyph
/// cancels that error; without it caps and x-height letters land at different
/// heights and descenders ride up into the line above.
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
    let base = top + ascent(if bold { &f.bold } else { &f.regular }, px);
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
        p.text(f, pen, base - 2 * off, cs, px, c);
        pen += m.advance_width.round() as i32;
    }
    pen - x
}

/// `text_top` truncated to `max_w` with an ellipsis, so a long name/status can
/// never bleed over the buttons next to it.
fn text_fit_top(
    p: &mut Painter,
    f: &mut Fonts,
    x: i32,
    top: i32,
    s: &str,
    px: u8,
    c: u32,
    max_w: i32,
) {
    if f.text_w(s, px, false) <= max_w {
        text_top(p, f, x, top, s, px, false, c);
        return;
    }
    let ell = f.text_w("…", px, false);
    let mut acc = String::new();
    for ch in s.chars() {
        let mut trial = acc.clone();
        trial.push(ch);
        if f.text_w(&trial, px, false) + ell > max_w {
            break;
        }
        acc = trial;
    }
    acc.push('…');
    text_top(p, f, x, top, &acc, px, false, c);
}

/// The numeric media id at the end of a `content://...` uri.
fn media_id(it: &Item) -> &str {
    it.uri
        .as_deref()
        .and_then(|u| u.rsplit('/').next())
        .unwrap_or("")
}

pub(crate) fn draw_impl(
    ui: &mut Ui,
    p: &mut Painter,
    f: &mut Fonts,
    l: &Layout,
    items: &[Item],
    drop_hot: bool,
) {
    p.clear(BG);

    // ---------------------------------------------------------------- rails
    let asc16 = ascent(&f.regular, 16);
    for (i, r) in l.left.iter().enumerate() {
        let a = LEFT[i];
        let hot = a != Action::None && ui.hover == Some(a);
        p.round_rect(*r, if hot { HOVER } else { BTNBG }, 8);
        if a == Action::Power && ui.mirrors {
            p.round_rect(Rect::new(r.x + 3, r.y + 3, 6, 6), OK, 2);
        }
        let g = glyph(a);
        let gw = f.text_w(g, 16, false);
        text_top(
            p,
            f,
            r.x + (r.w - gw) / 2,
            r.y + (r.h - asc16) / 2,
            g,
            16,
            false,
            if hot { FG } else { DIM },
        );
    }
    for (i, r) in l.right.iter().enumerate() {
        let a = RIGHT[i];
        let hot = a != Action::None && ui.hover == Some(a);
        p.round_rect(*r, if hot { HOVER } else { BTNBG }, 8);
        let g = glyph(a);
        let col = match a {
            Action::Quit => WARN,
            Action::Mirror if ui.mirrors => OK,
            Action::ArmIg if ui.arm_ig => OK,
            _ => DIM,
        };
        let gw = f.text_w(g, 16, false);
        text_top(
            p,
            f,
            r.x + (r.w - gw) / 2,
            r.y + (r.h - asc16) / 2,
            g,
            16,
            false,
            if hot { FG } else { col },
        );
    }
    // user badge at the foot of the left rail
    let uw = f.text_w(&ui.user, 11, false);
    text_top(
        p,
        f,
        l.status.x + (l.status.w - uw) / 2,
        l.status.y + (l.status.h - ascent(&f.regular, 11)) / 2,
        &ui.user,
        11,
        false,
        DIM,
    );

    // ---------------------------------------------------------------- tray
    if let Some(t) = l.tray {
        p.fill(t, BG2);
        p.fill(Rect::new(t.x, t.y, 1, t.h), crate::render::rgb(0x2a, 0x2a, 0x2e));
        let cx = t.x + 8;
        text_top(p, f, cx, t.y + 10, "SEND TO PIXEL", 12, false, FG);
        text_top(p, f, cx, t.y + 28, "drop files anywhere on the window", 10, false, DIM);

        for (r, a) in l.chips.iter() {
            let armed = *a == Action::ArmIg && ui.arm_ig;
            let hot = ui.hover == Some(*a);
            let bgc = if armed {
                OK
            } else if hot {
                HOVER
            } else {
                ACC
            };
            p.round_rect(*r, bgc, 4);
            let label = match a {
                Action::PickFiles => "+ files",
                Action::ArmIg => {
                    if ui.arm_ig {
                        "IG armed"
                    } else {
                        "IG on drop"
                    }
                }
                Action::ClearDone => "clear",
                _ => "?",
            };
            let lw = f.text_w(label, 10, false);
            text_top(
                p,
                f,
                r.x + (r.w - lw) / 2,
                r.y + (r.h - ascent(&f.regular, 10)) / 2,
                label,
                10,
                false,
                WHITE,
            );
        }

        for (i, (row, share, rm)) in l.rows.iter().enumerate() {
            if i >= items.len() {
                break;
            }
            let it = &items[i];
            let col = match it.state {
                ItemState::Queued => DIM,
                ItemState::Sending => ACC,
                ItemState::Sent => OK,
                ItemState::Failed => WARN,
            };
            p.round_rect(*row, BG, 4);
            // state stripe: the row's colour, visible at a glance
            p.fill(Rect::new(row.x, row.y + 5, 3, row.h - 10), col);
            let text_max = share.x - row.x - 10;
            text_fit_top(p, f, row.x + 8, row.y + 5, &it.name, 11, FG, text_max);
            let note = match it.state {
                ItemState::Queued => "queued".to_string(),
                ItemState::Sending => "sending…".to_string(),
                ItemState::Sent => format!("sent #{}", media_id(it)),
                ItemState::Failed => format!("failed: {}", it.note),
            };
            text_fit_top(p, f, row.x + 8, row.y + 18, &note, 9, col, text_max);

            // share target
            let shot = ui.hover == Some(Action::ShareRow(i));
            p.round_rect(*share, if shot { HOVER } else { BG2 }, 3);
            let sl = "instagram";
            let sw = f.text_w(sl, 9, false);
            text_top(
                p,
                f,
                share.x + (share.w - sw) / 2,
                share.y + (share.h - ascent(&f.regular, 9)) / 2,
                sl,
                9,
                false,
                if shot { FG } else { ACC },
            );
            // remove target
            let rhot = ui.hover == Some(Action::RemoveRow(i));
            p.round_rect(*rm, if rhot { HOVER } else { BG2 }, 3);
            let xl = glyph(Action::ClearDone);
            let xw = f.text_w(xl, 10, false);
            text_top(
                p,
                f,
                rm.x + (rm.w - xw) / 2,
                rm.y + (rm.h - ascent(&f.regular, 10)) / 2,
                xl,
                10,
                false,
                if rhot { FG } else { WARN },
            );
        }

        if items.is_empty() {
            text_top(p, f, cx, t.y + 88, "nothing queued", 10, false, DIM);
        }

        if !ui.status.is_empty() {
            text_fit_top(p, f, t.x + 8, t.bottom() - 18, &ui.status, 9, DIM, t.w - 16);
        }
    }

    // drop target highlight: outlines the video rect while a drag hovers us
    if drop_hot {
        let b = 2;
        let v = l.video;
        p.fill(Rect::new(v.x - b, v.y - b, v.w + 2 * b, b), ACC);
        p.fill(Rect::new(v.x - b, v.bottom(), v.w + 2 * b, b), ACC);
        p.fill(Rect::new(v.x - b, v.y, b, v.h), ACC);
        p.fill(Rect::new(v.right(), v.y, b, v.h), ACC);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_H: i32 = 982;
    const TRAY_W: i32 = 300;

    fn base_w() -> i32 {
        let vh = BASE_H - 2 * PAD;
        let vw = ((vh as f64) * (1440.0 / 2960.0)).round() as i32;
        2 * (PAD + STRIP + GAP) + vw
    }

    fn intersects(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    /// (a) the frozen layout contract: window sizes, the fixed video rect and
    /// every button inside the window and clear of the mirror.
    #[test]
    fn layout_matches_contract() {
        let bw = base_w();
        let closed = build(bw, BASE_H, false, TRAY_W, 0);
        let open = build(bw, BASE_H, true, TRAY_W, 4);

        assert_eq!(bw, 604, "base width must stay 604");
        assert_eq!(closed.window.w, 604);
        assert_eq!(open.window.w, 908, "tray adds 4+300");
        assert_eq!(closed.window.h, BASE_H);
        assert_eq!(open.window.h, BASE_H);
        assert_eq!(closed.video, Rect::new(66, 6, 472, 970));
        assert_eq!(open.video, closed.video, "the tray must not move the video");
        assert!(closed.tray.is_none());
        assert!(open.tray.is_some());

        for l in [&closed, &open] {
            for r in l.left.iter().chain(l.right.iter()) {
                assert!(
                    r.x >= l.window.x
                        && r.y >= l.window.y
                        && r.right() <= l.window.right()
                        && r.bottom() <= l.window.bottom(),
                    "button {r} escapes window {}",
                    l.window
                );
                assert!(
                    !intersects(*r, l.video),
                    "button {r} intersects the video rect {}",
                    l.video
                );
            }
            if let Some(t) = l.tray {
                assert!(t.right() <= l.window.right(), "tray {t} escapes the window");
            }
        }

        // the two per-row targets are disjoint; otherwise remove is unreachable
        for (_, share, rm) in &open.rows {
            assert!(!intersects(*share, *rm), "share {share} overlaps remove {rm}");
        }
    }

    /// (b) hit-testing returns exactly the drawn target.
    #[test]
    fn hit_testing_is_exact() {
        let l = build(base_w(), BASE_H, true, TRAY_W, 3);
        let ui = Ui::new();

        let t = l.transfers_btn().expect("transfers button exists");
        assert_eq!(
            ui.hit(&l, t.x + t.w / 2, t.y + t.h / 2, 3),
            Action::Transfers
        );

        // the mirror surface belongs to the reparented scrcpy child
        assert_eq!(
            ui.hit(&l, l.video.x + 20, l.video.y + 40, 3),
            Action::None
        );

        let (_, share, rm) = l.rows[1];
        assert_eq!(
            ui.hit(&l, share.x + share.w / 2, share.y + share.h / 2, 3),
            Action::ShareRow(1)
        );
        assert_eq!(
            ui.hit(&l, rm.x + rm.w / 2, rm.y + rm.h / 2, 3),
            Action::RemoveRow(1)
        );
    }

    /// (c) every glyph the chrome draws has a real outline in the shipped font,
    /// so nothing renders as a tofu box.
    #[test]
    fn every_glyph_exists_in_dejavu() {
        let data = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
            .expect("DejaVuSans.ttf must be installed");
        let font = fontdue::Font::from_bytes(data, fontdue::FontSettings::default())
            .expect("DejaVuSans.ttf must parse");
        assert_ne!(font.lookup_glyph_index('…'), 0, "ellipsis is used by text_fit");
        let mut missing = Vec::new();
        for a in GLYPH_ACTIONS {
            for ch in glyph(a).chars() {
                if font.lookup_glyph_index(ch) == 0 {
                    missing.push((format!("{a:?}"), ch));
                }
            }
        }
        assert!(missing.is_empty(), "glyphs absent from DejaVuSans: {missing:?}");
    }
}
