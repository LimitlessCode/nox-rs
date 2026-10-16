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
use crate::icons;
use crate::render::{Fonts, Painter};
use crate::types::{Action, Item, ItemState, Rect};
use fontdue::Font;
use std::time::Instant;

pub const PAD: i32 = 6;
pub const STRIP: i32 = 46;
pub const GAP: i32 = 14;
pub const BTN: i32 = 46;
pub const PITCH: i32 = 50;
pub const TRAY_GAP: i32 = 4;

/// How long the pointer has to rest on a button before its tooltip appears.
/// 400 ms is the usual desktop dwell: long enough not to flash while the
/// pointer crosses the rail, short enough to feel immediate when it settles.
pub const TIP_DWELL_MS: u128 = 400;
/// Gap between the button and its tooltip. Must stay > 0: the pointer sits
/// inside the button, so a gap guarantees the tooltip is never under the
/// pointer. Otherwise the tip would take the pointer into a child window and
/// the LeaveNotify would hide it again, one frame later.
pub const TIP_GAP: i32 = 8;
pub const TIP_PAD: i32 = 8;
const TIP_H: i32 = 38;
pub const TIP_TITLE_PX: u8 = 11;
pub const TIP_HINT_PX: u8 = 9;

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
    Action::Settings,
    Action::None,
    Action::DragStart,
    Action::Quit,
];

/// Every action `glyph()` has a mark for. The glyph-coverage checks (unit test
/// and ui-shot) walk this list so a bad codepoint can never slip through.
pub const GLYPH_ACTIONS: [Action; 18] = [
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
    Action::Settings,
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
    /// active icon pack id (`icons::packs()`); unknown ids never land here
    pub pack: String,
    /// when the current hover began; `None` while nothing is hovered
    pub hover_since: Option<Instant>,
    /// the tooltip for the current hover has already been put on screen
    pub tip_shown: bool,
    /// where the overlay window was last placed, in window coordinates
    pub tip_rect: Option<Rect>,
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
            pack: icons::default_pack().to_string(),
            hover_since: None,
            tip_shown: false,
            tip_rect: None,
        }
    }
}

impl Ui {
    pub fn new() -> Self {
        let mut ui = Ui::default();
        // `NOX_ICONS` may name a pack; an unknown id leaves the default in place
        if let Ok(v) = std::env::var("NOX_ICONS") {
            ui.set_pack(&v);
        }
        ui
    }

    /// Select the icon pack. Returns false and leaves the current pack alone
    /// when `p` is not a registered pack id.
    pub fn set_pack(&mut self, p: &str) -> bool {
        if !icons::has_pack(p) {
            return false;
        }
        self.pack = p.to_string();
        true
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

    /// Record the hovered action. A change (including to/from nothing) restarts
    /// the dwell and takes any tooltip off screen. Returns true when it changed,
    /// so the caller knows to repaint.
    pub fn note_hover(&mut self, a: Option<Action>, now: Instant) -> bool {
        let a = match a {
            Some(Action::None) | None => None,
            other => other,
        };
        if self.hover == a {
            return false;
        }
        self.hover = a;
        self.hover_since = a.map(|_| now);
        self.tip_shown = false;
        true
    }

    /// Take the tooltip off screen and make the next one wait for a full dwell
    /// (used after a click, when the window is about to move or resize).
    pub fn forget_tip(&mut self, now: Instant) {
        self.tip_shown = false;
        self.tip_rect = None;
        if self.hover.is_some() {
            self.hover_since = Some(now);
        }
    }

    /// Where the tooltip overlay is, if it is up. Used to tell a real pointer
    /// exit from the pointer crossing into the overlay's own window.
    pub fn tip_at(&self) -> Option<Rect> {
        self.tip_rect
    }

    /// True once the pointer has rested on a button for the dwell time and the
    /// tooltip has not been drawn yet. The event loop uses this to wake up even
    /// though no X event arrives during a still hover.
    pub fn tip_pending(&self, now: Instant) -> bool {
        match (self.hover, self.hover_since) {
            (Some(_), Some(t)) if !self.tip_shown => {
                now.duration_since(t).as_millis() >= TIP_DWELL_MS
            }
            _ => false,
        }
    }

    /// The tooltip to show right now, or `None` to leave it hidden. Marks the
    /// tip as drawn so `tip_pending` settles after exactly one extra repaint.
    pub fn take_tooltip(&mut self, l: &Layout, now: Instant, f: &mut Fonts) -> Option<Tip> {
        if !self.tip_pending(now) {
            return None;
        }
        let a = self.hover?;
        let (title, hint) = hover_label(a, self)?;
        let anchor = anchor_of(l, a)?;
        let want = f
            .text_w(title, TIP_TITLE_PX, false)
            .max(f.text_w(&hint, TIP_HINT_PX, false))
            + 2 * TIP_PAD;
        // never wider than the window: long hints get an ellipsis in tip_paint
        let tw = want.clamp(80, (l.window.w - 2 * TIP_GAP - TIP_GAP).max(80));
        let at = tip_place(l, anchor, tw, TIP_H);
        self.tip_shown = true;
        self.tip_rect = Some(at);
        Some(Tip {
            action: a,
            title,
            hint,
            at,
        })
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
pub const TIPBG: u32 = crate::render::rgb(0x08, 0x08, 0x0b);
pub const TIPEDGE: u32 = crate::render::rgb(0x46, 0x52, 0x6a);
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
        Action::Settings => "\u{2699}",
        Action::DragStart => "≡",
        Action::Quit => "Q",
        _ => "·",
    }
}

/// fontdue's `ascent` is the distance from the top of the line to the baseline.
/// A top-left origin therefore needs `top + ascent` to become a real baseline
/// (`.abs()` keeps us correct whether the font reports it positive or negative).
pub(crate) fn ascent(f: &Font, px: u8) -> i32 {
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
pub(crate) fn text_top(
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

// ---------------------------------------------------------------- tooltips

/// A tooltip that is ready to be painted: the label, the hint, and where the
/// overlay window for it goes (window-relative).
#[derive(Clone, Debug)]
pub struct Tip {
    pub action: Action,
    pub title: &'static str,
    pub hint: String,
    pub at: Rect,
}

/// The button a tooltip points at.
pub fn anchor_of(l: &Layout, a: Action) -> Option<Rect> {
    match a {
        Action::ShareRow(i) => l.rows.get(i).map(|(_, share, _)| *share),
        Action::RemoveRow(i) => l.rows.get(i).map(|(_, _, rm)| *rm),
        other => l.find(other),
    }
}

/// What a button means: a short title plus one line of hint. Mentions the
/// current state where the button is a toggle, so a hover answers "what does
/// this do" and "which way is it set" at once.
pub fn hover_label(a: Action, ui: &Ui) -> Option<(&'static str, String)> {
    let t = |title: &'static str, hint: &str| Some((title, hint.to_string()));
    match a {
        Action::Power => t("Power", "sleeps or wakes the phone"),
        Action::VolUp => t("Volume up", "presses the phone's volume up"),
        Action::VolDown => t("Volume down", "presses the phone's volume down"),
        Action::Mute => t("Mute", "toggles the phone's mute"),
        Action::Home => t("Home", "presses the phone's Home key"),
        Action::Back => t("Back", "presses the phone's Back key"),
        Action::Recents => t("Recents", "opens the phone's app switcher"),
        Action::TypeInput => t("Type", "sends text to the phone (not wired yet)"),
        Action::Rotate => t("Rotate", "rotates the phone's screen"),
        Action::ScreenOff => t("Screen off", "turns the phone's display off"),
        Action::Mirror => t(
            "Mirror",
            if ui.mirrors {
                "live feed is on - click to stop it"
            } else {
                "live feed is off - click to start it"
            },
        ),
        Action::Transfers => t(
            "Transfers",
            if ui.tray_open {
                "hides the transfer panel"
            } else {
                "shows the transfer panel (widens the window)"
            },
        ),
        Action::PickFiles => t("Send files", "picks files on this PC to send"),
        Action::Settings => t("Settings", "opens the panel: icon pack and options"),
        Action::ArmIg => t(
            "Instagram",
            if ui.arm_ig {
                "armed: every send opens Instagram"
            } else {
                "click to arm sending to Instagram"
            },
        ),
        Action::ClearDone => t("Clear", "drops the finished rows from the list"),
        Action::DragStart => t("Move", "drag to move this window"),
        Action::Quit => t("Quit", "closes this window and stops the mirror"),
        Action::ShareRow(_) => t("Share", "opens Instagram's share sheet for this file"),
        Action::RemoveRow(_) => t("Remove", "takes this row off the list"),
        Action::None => None,
    }
}

/// Next to the button, on whichever side has room, clamped into the window.
/// The gap also guarantees the tooltip never covers the button: the pointer is
/// inside the button, so a tip under it would steal the pointer into a child
/// window and the resulting LeaveNotify would hide the tip one frame later.
pub fn tip_place(l: &Layout, anchor: Rect, tw: i32, th: i32) -> Rect {
    let right = anchor.right() + TIP_GAP;
    let left = anchor.x - TIP_GAP - tw;
    let x = if right + tw <= l.window.w {
        right
    } else if left >= 0 {
        left
    } else {
        (l.window.w - TIP_GAP - tw).max(0)
    };
    let y = (anchor.y + (anchor.h - th) / 2)
        .min(l.window.h - th)
        .max(0);
    Rect::new(x, y, tw, th)
}

/// Paint the tooltip panel. `r` is the whole of its own little window, so the
/// text can never be clipped by a neighbouring surface.
pub fn tip_paint(p: &mut Painter, f: &mut Fonts, r: Rect, title: &str, hint: &str) {
    p.round_rect(r, TIPBG, 6);
    p.border(r, TIPEDGE, 1);
    let inner = r.w - 2 * TIP_PAD;
    text_fit_top(p, f, r.x + TIP_PAD, r.y + 5, title, TIP_TITLE_PX, FG, inner);
    text_fit_top(p, f, r.x + TIP_PAD, r.y + 21, hint, TIP_HINT_PX, DIM, inner);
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
        let col = if hot { FG } else { DIM };
        if let Some(m) = icons::for_action(a, &ui.pack, icons::RAIL_PX) {
            p.blit_alpha(
                &m,
                r.x + (r.w - m.w as i32) / 2,
                r.y + (r.h - m.h as i32) / 2,
                col,
                255,
            );
        } else {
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
                col,
            );
        }
    }
    for (i, r) in l.right.iter().enumerate() {
        let a = RIGHT[i];
        let hot = a != Action::None && ui.hover == Some(a);
        p.round_rect(*r, if hot { HOVER } else { BTNBG }, 8);
        let col = match a {
            Action::Quit => WARN,
            Action::Mirror if ui.mirrors => OK,
            Action::ArmIg if ui.arm_ig => OK,
            _ => DIM,
        };
        let col = if hot { FG } else { col };
        if let Some(m) = icons::for_action(a, &ui.pack, icons::RAIL_PX) {
            p.blit_alpha(
                &m,
                r.x + (r.w - m.w as i32) / 2,
                r.y + (r.h - m.h as i32) / 2,
                col,
                255,
            );
        } else {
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
                col,
            );
        }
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
            // The chips stay TEXT, not icons: at 58/75/48 px wide there is no
            // room for an icon plus a label, and "IG on drop"/"IG armed" is a
            // state the icon cannot carry. The rails and the rows are where the
            // pack icons belong.
            {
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
            let col = if rhot { FG } else { WARN };
            if let Some(m) = icons::for_action(Action::ClearDone, &ui.pack, icons::ROW_PX) {
                p.blit_alpha(
                    &m,
                    rm.x + (rm.w - m.w as i32) / 2,
                    rm.y + (rm.h - m.h as i32) / 2,
                    col,
                    255,
                );
            } else {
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
                    col,
                );
            }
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

    const REG: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";
    const BOLD: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf";

    fn fonts() -> Fonts {
        Fonts::load(REG, BOLD).expect("DejaVuSans must be installed")
    }

    /// (d) every hoverable button has a non-empty tooltip, and every tooltip
    /// sits inside the window without covering the button it describes.
    #[test]
    fn tooltips_cover_every_button_and_never_cover_it() {
        let mut f = fonts();
        for tray in [false, true] {
            let l = build(base_w(), BASE_H, tray, TRAY_W, 3);
            let mut ui = Ui::new();
            ui.tray_open = tray;
            let mut actions: Vec<Action> = GLYPH_ACTIONS.to_vec();
            if !l.rows.is_empty() {
                // per-row targets only exist while the tray is open
                actions.push(Action::ShareRow(0));
                actions.push(Action::RemoveRow(0));
            }
            for a in actions {
                let (title, hint) = hover_label(a, &ui)
                    .unwrap_or_else(|| panic!("no tooltip for {a:?} (tray={tray})"));
                assert!(!title.is_empty(), "{a:?} has an empty title");
                assert!(!hint.is_empty(), "{a:?} has an empty hint");
                let anchor = anchor_of(&l, a)
                    .unwrap_or_else(|| panic!("no button for {a:?} (tray={tray})"));
                let want = f
                    .text_w(title, TIP_TITLE_PX, false)
                    .max(f.text_w(&hint, TIP_HINT_PX, false))
                    + 2 * TIP_PAD;
                let at = tip_place(&l, anchor, want, TIP_H);
                assert!(
                    at.x >= l.window.x
                        && at.y >= l.window.y
                        && at.right() <= l.window.right()
                        && at.bottom() <= l.window.bottom(),
                    "tooltip {at} for {a:?} escapes window {}",
                    l.window
                );
                assert!(
                    !intersects(at, anchor),
                    "tooltip {at} for {a:?} covers its own button {anchor}"
                );
            }
        }
        assert!(hover_label(Action::None, &Ui::new()).is_none(), "None is not a button");
    }

    /// (f) the panel is sized from the font metrics and painted by the same
    /// code: if the two ever disagree the last glyphs get clipped at the border.
    /// (That bug shipped once: a hint reading "...volume up k".) Paint every
    /// tooltip against an empty-panel reference and check the ink of the text
    /// sits inside the panel with its padding, and that nothing was truncated.
    #[test]
    fn tip_text_never_touches_the_border() {
        let mut f = fonts();
        let l = build(base_w(), BASE_H, true, TRAY_W, 3);
        let dwell = std::time::Duration::from_millis(TIP_DWELL_MS as u64);
        let mut actions: Vec<Action> = GLYPH_ACTIONS.to_vec();
        actions.push(Action::ShareRow(0));
        actions.push(Action::RemoveRow(0));
        for a in actions {
            let mut ui = Ui::new();
            ui.tray_open = true;
            let t0 = Instant::now();
            ui.note_hover(Some(a), t0);
            let t = ui
                .take_tooltip(&l, t0 + dwell, &mut f)
                .unwrap_or_else(|| panic!("no tooltip for {a:?}"));
            let (tw, th) = (t.at.w, t.at.h);
            let r = Rect::new(0, 0, tw, th);
            let mut pix = vec![0u32; (tw * th) as usize];
            let mut ref_pix = vec![0u32; (tw * th) as usize];
            {
                let mut p = Painter::new(&mut pix, tw, th);
                tip_paint(&mut p, &mut f, r, t.title, &t.hint);
            }
            {
                let mut p = Painter::new(&mut ref_pix, tw, th);
                tip_paint(&mut p, &mut f, r, "", "");
            }
            let (mut lo, mut hi) = (i32::MAX, i32::MIN);
            for i in 0..(tw * th) as usize {
                if pix[i] != ref_pix[i] {
                    let x = i as i32 % tw;
                    lo = lo.min(x);
                    hi = hi.max(x);
                }
            }
            assert!(lo != i32::MAX, "{a:?}: the tooltip painted no text");
            assert!(lo >= TIP_PAD - 2, "{a:?}: text starts at {lo}, inside the border");
            assert!(
                hi <= tw - TIP_PAD + 1,
                "{a:?}: text ink reaches {hi} in a {tw}px panel ({}, {}), so it is clipped \
                 by the border at {}",
                t.title,
                t.hint,
                tw - 1
            );
            // and it must not have been shortened to fit either
            for (s, px) in [(t.title, TIP_TITLE_PX), (t.hint.as_str(), TIP_HINT_PX)] {
                assert!(
                    f.text_w(s, px, false) <= tw - 2 * TIP_PAD,
                    "{a:?}: {s:?} is wider than the panel and would be ellipsised"
                );
            }
        }
    }

    /// (e) the dwell: nothing before TIP_DWELL_MS, the tip after, one repaint
    /// per appearance, and a new hover restarts the clock.
    #[test]
    fn tooltip_waits_for_the_dwell() {
        let l = build(base_w(), BASE_H, false, TRAY_W, 0);
        let mut f = fonts();
        let mut ui = Ui::new();
        let ms = |n: u128| std::time::Duration::from_millis(n as u64);
        let t0 = Instant::now();

        assert!(ui.note_hover(Some(Action::Home), t0), "hover change repaints");
        assert!(!ui.note_hover(Some(Action::Home), t0), "same hover is a no-op");
        assert!(!ui.tip_pending(t0));
        assert!(ui.take_tooltip(&l, t0, &mut f).is_none(), "no tip at once");
        assert!(!ui.tip_pending(t0 + ms(TIP_DWELL_MS - 1)), "not yet");

        let t2 = t0 + ms(TIP_DWELL_MS);
        assert!(ui.tip_pending(t2));
        let tip = ui.take_tooltip(&l, t2, &mut f).expect("tip after the dwell");
        assert_eq!(tip.action, Action::Home);
        assert!(
            !intersects(tip.at, l.find(Action::Home).unwrap()),
            "the tip must not sit on its own button"
        );
        assert!(!ui.tip_pending(t2), "one repaint per appearance");

        // hovering another button takes the old tip away and restarts the clock
        assert!(ui.note_hover(Some(Action::Back), t2));
        assert!(!ui.tip_shown);
        assert!(!ui.tip_pending(t2));
        let t3 = t2 + ms(TIP_DWELL_MS);
        assert_eq!(ui.take_tooltip(&l, t3, &mut f).unwrap().action, Action::Back);

        // leaving the chrome, or the video/tray gaps, hides it for good
        assert!(ui.note_hover(None, t3));
        assert!(ui.take_tooltip(&l, t3 + ms(5000), &mut f).is_none());
        assert!(!ui.note_hover(Some(Action::None), t3), "None == nothing hovered");
        assert!(!ui.tip_pending(t3 + ms(5000)));

        // clicking takes it away until the pointer rests again
        ui.note_hover(Some(Action::Home), t3);
        assert!(ui.tip_pending(t3 + ms(TIP_DWELL_MS)));
        ui.forget_tip(t3 + ms(TIP_DWELL_MS));
        assert!(!ui.tip_pending(t3 + ms(TIP_DWELL_MS)));
        assert!(ui.take_tooltip(&l, t3 + ms(TIP_DWELL_MS + 10), &mut f).is_none());
        assert!(ui.tip_pending(t3 + ms(2 * TIP_DWELL_MS + 10)));
    }

    /// (g) two packs are genuinely different art: the same rails must paint
    /// differently, which fails if the painter ignores `Ui::pack`.
    #[test]
    fn switching_packs_changes_the_rail_pixels() {
        let mut f = fonts();
        let l = build(base_w(), BASE_H, false, TRAY_W, 0);
        let shot = |f: &mut Fonts, pack: &str| -> Vec<u32> {
            let mut ui = Ui::new();
            assert!(ui.set_pack(pack), "pack {pack} must be known");
            let mut pix = vec![0u32; (l.window.w * l.window.h) as usize];
            let mut p = Painter::new(&mut pix, l.window.w, l.window.h);
            ui.draw(&mut p, f, &l, &[], false);
            pix
        };
        let lucide = shot(&mut f, "lucide");
        let feather = shot(&mut f, "feather");
        assert_ne!(
            lucide, feather,
            "the pack field is ignored: lucide and feather painted identical rails"
        );
    }

    /// (h) `set_pack` accepts a known id and refuses an unknown one without
    /// touching the current pack.
    #[test]
    fn set_pack_refuses_an_unknown_id() {
        let mut ui = Ui::new();
        let before = ui.pack.clone();
        assert!(!ui.set_pack("no-such-pack"), "unknown id must be refused");
        assert_eq!(ui.pack, before, "a refused id must not change the pack");
        assert!(ui.set_pack("phosphor"));
        assert_eq!(ui.pack, "phosphor");
    }

    /// (i) Settings is a real button: in RIGHT at the first spacer, in
    /// GLYPH_ACTIONS between ClearDone and DragStart, with a glyph and tooltip.
    #[test]
    fn settings_button_is_wired_in() {
        assert_eq!(RIGHT.len(), 10);
        assert_eq!(RIGHT[6], Action::Settings, "Settings takes the first spacer");
        assert!(RIGHT.contains(&Action::Settings));
        assert_eq!(GLYPH_ACTIONS.len(), 18);
        assert!(GLYPH_ACTIONS.contains(&Action::Settings));
        let pos = |a: Action| GLYPH_ACTIONS.iter().position(|x| *x == a).unwrap();
        assert!(pos(Action::ClearDone) < pos(Action::Settings));
        assert!(pos(Action::Settings) < pos(Action::DragStart));
        assert_eq!(glyph(Action::Settings), "\u{2699}");
        assert!(
            hover_label(Action::Settings, &Ui::new()).is_some(),
            "Settings must have a tooltip"
        );
    }
}
