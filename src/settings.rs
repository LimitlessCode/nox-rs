//! Pop-out settings panel: pure layout, drawing and hit-testing for the icon
//! pack picker. No X, no adb, no threads, no file access and no `Command`.
//! `main.rs` owns the toplevel and feeds this module a `Painter`; everything
//! here is window-relative (0,0 = the panel's top-left). FROZEN INTERFACE:
//! see docs/ICONS-INTERFACE.md.
use crate::icons;
use crate::icons_gen;
use crate::render::{Fonts, Painter};
use crate::types::Rect;
// The panel's type is laid out by the chrome's own helpers, not a copy of
// them: `ascent` + `text_top` own the inverted-ymin arithmetic.
use crate::ui::{ascent, text_top};
use crate::ui;

/// What a click in the settings panel means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SAct {
    None,
    /// select this pack id
    Pick(&'static str),
    /// close the panel
    Done,
}

const W: i32 = 560;
const H: i32 = 500;
const PAD: i32 = 16;
const ROW_H: i32 = 34;
const ROW_GAP: i32 = 2;
const ROWS_Y: i32 = 74;
const PREVIEW_Y: i32 = 246;
const COLS: i32 = 6;
const CELL_H: i32 = 50;
const ICON: i32 = icons::BIG_PX as i32;
const LINE: u32 = crate::render::rgb(0x2e, 0x2e, 0x34);

/// The toplevel is created exactly this big.
pub fn fixed_size() -> (i32, i32) {
    (W, H)
}

/// One rectangle per interactive/visible region. `draw`, `hit`, `hover_at` and
/// `close_btn` all read this, so the geometry can never drift between them.
struct SLayout {
    header: Rect,
    close: Rect,
    pack_title: Rect,
    /// (row rect, pack id), one per registered pack
    pack_rows: Vec<(Rect, &'static str)>,
    preview_title: Rect,
    /// (cell rect, canonical name), one per canonical icon
    preview: Vec<(Rect, &'static str)>,
    footer: Rect,
}

/// Pure geometry. Called by every public entry point; there is exactly one
/// place that decides where a row / icon / the close button lives.
fn layout() -> SLayout {
    let mut pack_rows = Vec::new();
    for (i, id) in icons::packs().iter().enumerate() {
        let y = ROWS_Y + i as i32 * (ROW_H + ROW_GAP);
        pack_rows.push((Rect::new(PAD, y, W - 2 * PAD, ROW_H), *id));
    }

    let cell_w = (W - 2 * PAD) / COLS;
    let mut preview = Vec::new();
    for (k, canon) in icons_gen::CANON.iter().enumerate() {
        let col = k as i32 % COLS;
        let row = k as i32 / COLS;
        let r = Rect::new(PAD + col * cell_w, PREVIEW_Y + row * CELL_H, cell_w, CELL_H);
        preview.push((r, *canon));
    }

    SLayout {
        header: Rect::new(PAD, 12, W - 2 * PAD, 26),
        close: Rect::new(W - PAD - 26, 12, 26, 26),
        pack_title: Rect::new(PAD, 52, W - 2 * PAD, 16),
        pack_rows,
        preview_title: Rect::new(PAD, 224, W - 2 * PAD, 16),
        preview,
        footer: Rect::new(PAD, 419, W - 2 * PAD, 62),
    }
}

/// The settings panel state. `hover` is the index of the hovered pack row.
pub struct Settings {
    pub open: bool,
    pub hover: Option<usize>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            open: false,
            hover: None,
        }
    }
}

impl Settings {
    pub fn new() -> Self {
        Settings::default()
    }

    /// The close button in the top-right corner.
    pub fn close_btn(&self) -> Rect {
        layout().close
    }

    /// What a click at `(x, y)` means.
    pub fn hit(&self, x: i32, y: i32) -> SAct {
        let l = layout();
        if l.close.contains(x, y) {
            return SAct::Done;
        }
        for (r, id) in &l.pack_rows {
            if r.contains(x, y) {
                return SAct::Pick(id);
            }
        }
        SAct::None
    }

    /// Record the hovered pack row. Returns true when the look changed (a new
    /// row highlighted, or the old one un-highlighted), false when it did not.
    pub fn hover_at(&mut self, x: i32, y: i32) -> bool {
        let l = layout();
        let idx = l.pack_rows.iter().position(|(r, _)| r.contains(x, y));
        if self.hover == idx {
            return false;
        }
        self.hover = idx;
        true
    }

    /// Paint the whole panel in `0,0..fixed_size()`. `cur` is the selected pack
    /// id; the preview always follows it.
    pub fn draw(&mut self, p: &mut Painter, f: &mut Fonts, cur: &str) {
        let l = layout();

        p.fill(Rect::new(0, 0, W, H), ui::BG);
        p.border(Rect::new(0, 0, W, H), ui::BTNBG, 1);
        p.fill(Rect::new(PAD, 44, W - 2 * PAD, 1), LINE);

        // header: title + close
        text_top(p, f, l.header.x, l.header.y, "SETTINGS", 17, true, ui::FG);
        p.round_rect(l.close, ui::BTNBG, 5);
        text_mid(p, f, l.close, "x", 15, false, ui::FG);

        // section: ICON PACK
        text_top(p, f, l.pack_title.x, l.pack_title.y, "ICON PACK", 11, true, ui::DIM);
        for (i, (r, id)) in l.pack_rows.iter().enumerate() {
            let hot = self.hover == Some(i);
            p.round_rect(*r, if hot { ui::HOVER } else { ui::BG2 }, 5);
            if *id == cur {
                let dot = Rect::new(r.x + 14, r.y + (r.h - 8) / 2, 8, 8);
                p.round_rect(dot, ui::ACC, 4);
            }
            let label = icons::pack_labels()
                .iter()
                .find(|(p, _)| p == id)
                .map(|(_, l)| *l)
                .unwrap_or(*id);
            text_left_mid(p, f, r.x + 32, *r, label, 13, false, ui::FG);
            let lic = icons::pack_license(id);
            let lw = f.text_w(lic, 11, false);
            text_left_mid(p, f, r.right() - 14 - lw, *r, lic, 11, false, ui::DIM);
        }

        // section: PREVIEW
        text_top(p, f, l.preview_title.x, l.preview_title.y, "PREVIEW", 11, true, ui::DIM);
        for (cell, canon) in &l.preview {
            if let Some(m) = icons::lookup(canon, cur, icons::BIG_PX) {
                let x = cell.x + (cell.w - m.w as i32) / 2;
                p.blit_alpha(&m, x, cell.y, ui::FG, 255);
            }
            let name = Rect::new(cell.x, cell.y + ICON + 2, cell.w, 12);
            text_mid(p, f, name, canon, 9, false, ui::DIM);
        }

        // footer
        let lic = icons::pack_license(cur);
        let line = if lic.is_empty() {
            cur.to_string()
        } else {
            format!("{cur} - {lic}")
        };
        text_top(p, f, l.footer.x, 424, &line, 12, true, ui::FG);
        text_top(p, f, l.footer.x, 444, "click a pack to try it", 10, false, ui::DIM);
    }
}

// ---------------------------------------------------------------- text helpers
//
// `text_top` (ui.rs) takes the top of the line and cancels fontdue's inverted
// `ymin`; these two are the panel's centring conveniences on top of it.

/// Draw `s` horizontally and vertically centred inside `r`.
fn text_mid(p: &mut Painter, f: &mut Fonts, r: Rect, s: &str, px: u8, bold: bool, c: u32) {
    let a = ascent(if bold { &f.bold } else { &f.regular }, px);
    let w = f.text_w(s, px, bold);
    text_top(p, f, r.x + (r.w - w) / 2, r.y + (r.h - a) / 2, s, px, bold, c);
}

/// Draw `s` left-aligned at `x` and vertically centred inside `r`.
fn text_left_mid(p: &mut Painter, f: &mut Fonts, x: i32, r: Rect, s: &str, px: u8, bold: bool, c: u32) {
    let a = ascent(if bold { &f.bold } else { &f.regular }, px);
    text_top(p, f, x, r.y + (r.h - a) / 2, s, px, bold, c);
}

#[cfg(test)]
mod tests {
    use super::*;

    const REG: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";
    const BOLD: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf";

    fn fonts() -> Fonts {
        Fonts::load(REG, BOLD).expect("DejaVuSans must be installed")
    }

    fn centre(r: Rect) -> (i32, i32) {
        (r.x + r.w / 2, r.y + r.h / 2)
    }

    #[test]
    fn fixed_size_is_the_contract() {
        assert_eq!(fixed_size(), (560, 500));
        assert_eq!(layout().pack_rows.len(), icons::packs().len());
    }

    /// Every pack row is hittable at its centre and returns that pack's id.
    #[test]
    fn every_pack_row_is_hittable() {
        let l = layout();
        let s = Settings::new();
        for (r, id) in &l.pack_rows {
            let (x, y) = centre(*r);
            match s.hit(x, y) {
                SAct::Pick(p) => assert_eq!(p, *id, "row {r} selected the wrong pack"),
                other => panic!("row {r} centre gave {other:?}, not Pick({id})"),
            }
        }
    }

    /// A point inside the panel but outside every row (and the close button)
    /// is `SAct::None` -- the preview is not interactive.
    #[test]
    fn inside_panel_outside_rows_is_none() {
        let s = Settings::new();
        assert_eq!(s.hit(W / 2, PREVIEW_Y + 10), SAct::None);
        assert_eq!(s.hit(W / 2, H - 20), SAct::None);
        assert_eq!(s.hit(PAD + 2, 50), SAct::None, "the gap above the rows");
    }

    /// The close button's centre closes the panel.
    #[test]
    fn close_button_returns_done() {
        let s = Settings::new();
        let (x, y) = centre(s.close_btn());
        assert_eq!(s.hit(x, y), SAct::Done);
    }

    /// Hovering reports a change only when the highlighted row changes.
    #[test]
    fn hover_reports_only_changes() {
        let l = layout();
        let mut s = Settings::new();
        let (x0, y0) = centre(l.pack_rows[0].0);
        assert!(s.hover_at(x0, y0), "first hover is a change");
        assert_eq!(s.hover, Some(0));
        assert!(!s.hover_at(x0, y0), "same row is not a change");
        let (x1, y1) = centre(l.pack_rows[1].0);
        assert!(s.hover_at(x1, y1), "a new row is a change");
        assert_eq!(s.hover, Some(1));
        assert!(!s.hover_at(x1, y1));
        assert!(s.hover_at(W / 2, PREVIEW_Y + 10), "leaving the rows un-highlights");
        assert_eq!(s.hover, None);
        assert!(!s.hover_at(W / 2, PREVIEW_Y + 10));
    }

    /// The preview lays out all 18 canonical names, and every pack supplies a
    /// 34px mask for each of them (so no cell is ever blank).
    #[test]
    fn preview_covers_all_canonical_icons() {
        let l = layout();
        assert_eq!(l.preview.len(), icons_gen::CANON.len());
        let names: Vec<&str> = l.preview.iter().map(|(_, n)| *n).collect();
        for canon in icons_gen::CANON {
            assert!(names.contains(canon), "preview missing {canon}");
        }
        for pack in icons::packs() {
            for canon in icons_gen::CANON {
                assert!(
                    icons::lookup(canon, pack, icons::BIG_PX).is_some(),
                    "no {canon}@34 for {pack}"
                );
            }
        }
    }

    /// Nothing is laid out, and nothing is drawn, outside `fixed_size()`.
    #[test]
    fn nothing_is_drawn_outside_the_panel() {
        let l = layout();
        let rects: Vec<Rect> = std::iter::once(l.header)
            .chain(std::iter::once(l.close))
            .chain(std::iter::once(l.pack_title))
            .chain(l.pack_rows.iter().map(|(r, _)| *r))
            .chain(std::iter::once(l.preview_title))
            .chain(l.preview.iter().map(|(r, _)| *r))
            .chain(std::iter::once(l.footer))
            .collect();
        for r in &rects {
            assert!(
                r.x >= 0 && r.y >= 0 && r.right() <= W && r.bottom() <= H,
                "rect {r} escapes the {W}x{H} panel"
            );
        }

        // a full render must not panic on a buffer that is exactly the panel
        let mut f = fonts();
        let mut s = Settings::new();
        let mut pix = vec![0u32; (W * H) as usize];
        {
            let mut p = Painter::new(&mut pix, W, H);
            s.draw(&mut p, &mut f, "lucide");
        }
        assert!(pix.iter().any(|c| *c != 0), "the panel painted nothing");
    }

    /// The preview is a function of `cur`: render two packs and compare the
    /// icon cells only, so the moving selection dot cannot explain the diff.
    #[test]
    fn preview_pixels_follow_the_selected_pack() {
        let mut f = fonts();
        let shot = |f: &mut Fonts, pack: &str| -> Vec<u32> {
            let mut s = Settings::new();
            let mut pix = vec![0u32; (W * H) as usize];
            let mut p = Painter::new(&mut pix, W, H);
            s.draw(&mut p, f, pack);
            pix
        };
        let lucide = shot(&mut f, "lucide");
        let material = shot(&mut f, "material");
        let mut diff = 0usize;
        for (cell, _) in &layout().preview {
            for y in cell.y..cell.bottom() {
                for x in cell.x..cell.right() {
                    let i = (y * W + x) as usize;
                    if lucide[i] != material[i] {
                        diff += 1;
                    }
                }
            }
        }
        assert!(diff > 0, "the preview ignored the selected pack");
    }
}
