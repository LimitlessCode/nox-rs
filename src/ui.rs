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
use crate::types::{Action, Rect};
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

/// Height of a dock card's title bar (STATUS / QUEUE / CONSOLE).
pub const CARD_TITLE_H: i32 = 16;
/// Height of the console's editable input row, measured from the card bottom.
pub const CONSOLE_INPUT_H: i32 = 26;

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
pub const RIGHT: [Action; 6] = [
    Action::ScreenOff,
    Action::Mirror,
    Action::Settings,
    Action::Probe,
    Action::DragStart,
    Action::Quit,
];

/// Every action `glyph()` has a mark for. The glyph-coverage checks (unit test
/// and ui-shot) walk this list so a bad codepoint can never slip through.
pub const GLYPH_ACTIONS: [Action; 14] = [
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
    Action::Settings,
    Action::DragStart,
    Action::Quit,
];

/// The right dock's two cards, in window-relative pixels. All of them are
/// `Rect::new(0, 0, 0, 0)` while the tray is closed, so a hit-test there can
/// never resolve to a card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cards {
    /// device status rows
    pub status: Rect,
    /// scrollback + the input row
    pub console: Rect,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub window: Rect,
    pub video: Rect,
    pub left: Vec<Rect>,
    pub right: Vec<Rect>,
    pub tray: Option<Rect>,
    pub status: Rect,
    /// the two dock cards; all-zero when the tray is closed
    pub cards: Cards,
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
        None
    }

    pub fn quit_btn(&self) -> Option<Rect> {
        self.find(Action::Quit)
    }
    pub fn mirror_btn(&self) -> Option<Rect> {
        self.find(Action::Mirror)
    }

    /// The console's editable row: the card's bottom minus the input band,
    /// inset 8 px like the rest of the card content. Empty when closed.
    pub fn console_input(&self) -> Rect {
        let c = self.cards.console;
        if c.w <= 0 || c.h <= 0 {
            return Rect::new(0, 0, 0, 0);
        }
        Rect::new(
            c.x + 8,
            c.bottom() - CONSOLE_INPUT_H,
            (c.w - 16).max(0),
            CONSOLE_INPUT_H - 4,
        )
    }

    /// The scrollback above the input row: title bar to input row, inset 8 px.
    pub fn console_lines(&self) -> Rect {
        let c = self.cards.console;
        if c.w <= 0 || c.h <= 0 {
            return Rect::new(0, 0, 0, 0);
        }
        let top = c.y + CARD_TITLE_H + 4;
        let bottom = self.console_input().y - 4;
        Rect::new(c.x + 8, top, (c.w - 16).max(0), (bottom - top).max(0))
    }
}

/// Pure geometry: no state, so tests can assert the invariants directly.
pub fn build(base_w: i32, base_h: i32, tray_open: bool, tray_w: i32) -> Layout {
    let avail_x = PAD + STRIP + GAP;
    let avail_w = (base_w - 2 * (PAD + STRIP + GAP)).max(1);
    let avail_h = (base_h - 2 * PAD).max(1);
    // The video keeps the phone's aspect and is centred in the space between
    // the rails, so a live resize reflows instead of distorting. At the
    // reference size (604x982) this lands exactly on the frozen contract rect
    // (66, 6, 472, 970); at any other size the video scales with it.
    const PHONE_AR: f64 = 1440.0 / 2960.0;
    let wide = avail_w as f64 / avail_h as f64 > PHONE_AR;
    let vw = if wide {
        (avail_h as f64 * PHONE_AR).round() as i32
    } else {
        avail_w
    };
    let vh = if wide {
        avail_h
    } else {
        (avail_w as f64 / PHONE_AR).round() as i32
    };
    let video = Rect::new(
        avail_x + ((avail_w - vw) / 2).max(0),
        PAD + ((avail_h - vh) / 2).max(0),
        vw.max(1),
        vh.max(1),
    );
    let total_w = if tray_open {
        base_w + TRAY_GAP + tray_w
    } else {
        base_w
    };
    let window = Rect::new(0, 0, total_w, base_h);

    let lx = PAD;
    let rx = avail_x + avail_w + GAP;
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

    let mut cards = Cards::default();
    if let Some(t) = tray {
        // Frozen card geometry: STATUS 108 px, CONSOLE takes the rest down to
        // the tray's 8 px pad (>= 560 px at base_h = 982 now that the QUEUE
        // card is gone with the transfer pipeline).
        let cw = (t.w - 16).max(0);
        let status = Rect::new(t.x + 8, t.y + 8, cw, 108);
        let cy = status.bottom() + 8;
        let console = Rect::new(t.x + 8, cy, cw, (t.bottom() - 8 - cy).max(0));
        cards = Cards { status, console };
    }
    Layout {
        window,
        video,
        left,
        right,
        tray,
        status: Rect::new(PAD, base_h - PAD - 16, STRIP, 16),
        cards,
    }
}

#[derive(Clone, Debug)]
pub struct Ui {
    pub tray_open: bool,
    pub hover: Option<Action>,
    pub drag: Option<(i32, i32)>,
    pub status: String,
    pub user: String,
    pub mirrors: bool,
    /// coordinate probe armed: a click on the mirror becomes tap(x,y)
    pub probe: bool,
    /// console input line has the keyboard focus
    pub console_focus: bool,
    /// dock is always open by default now; the tray still toggles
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
            hover: None,
            drag: None,
            status: String::new(),
            user: "?".into(),
            mirrors: true,
            probe: false,
            console_focus: false,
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

    /// What a click at (x, y) means.
    pub fn hit(&self, l: &Layout, x: i32, y: i32) -> Action {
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

    pub fn draw(&mut self, p: &mut Painter, f: &mut Fonts, l: &Layout) {
        crate::ui::draw_impl(self, p, f, l);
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
        Action::Settings => "\u{2699}",
        Action::DragStart => "≡",
        Action::Quit => "Q",
        Action::Probe => "◎",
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
    l.find(a)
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
        Action::Settings => t("Settings", "opens the panel: icon pack and options"),
        Action::Probe => t(
            "Probe",
            if ui.probe {
                "probe armed - click the mirror to log tap(x,y)"
            } else {
                "arms the coordinate probe (Ctrl+click the mirror)"
            },
        ),
        Action::DragStart => t("Move", "drag to move this window"),
        Action::Quit => t("Quit", "closes this window and stops the mirror"),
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

// ------------------------------------------------------------------ cards

pub const CARD_BG: u32 = crate::render::rgb(0x16, 0x16, 0x19);
pub const CARD_HEAD: u32 = crate::render::rgb(0x22, 0x22, 0x27);
pub const CARD_EDGE: u32 = crate::render::rgb(0x2c, 0x2c, 0x32);
pub const INPUT_BG: u32 = crate::render::rgb(0x0d, 0x0d, 0x10);

/// A dock card: panel, 1 px edge and a 16 px title bar. Both `Ui::draw` (which
/// owns the frames, per the frozen interface) and the two content painters
/// below call this, so repainting a card after the fact is idempotent.
fn card(p: &mut Painter, f: &mut Fonts, r: Rect, title: &str) {
    p.round_rect(r, CARD_BG, 6);
    p.border(r, CARD_EDGE, 1);
    p.fill(Rect::new(r.x + 1, r.y + 1, r.w - 2, CARD_TITLE_H - 1), CARD_HEAD);
    text_top(p, f, r.x + 8, r.y + 3, title, 10, true, DIM);
}

/// The visible console state. `main.rs` fills this in after `Ui::draw` and hands it
/// back to [`draw_console`], which keeps the editing rules in `console.rs`.
#[derive(Clone, Copy, Debug)]
pub struct ConsoleView<'a> {
    /// oldest first; already trimmed by console.rs
    pub lines: &'a [String],
    /// the line being typed
    pub input: &'a str,
    /// caret index into `input`, in CHARS (not bytes)
    pub cursor: usize,
    /// "$ " idle, "… " running (drawn before the input)
    pub prompt: &'a str,
    /// 0 = live tail, n = n lines scrolled back
    pub scroll: usize,
    /// draw the caret only when true
    pub focus: bool,
}

/// STATUS card content: `pairs` as label/value rows, or `(no data yet)`. Called
/// by `main.rs` after `Ui::draw`; paints the card frame and title itself too.
pub fn draw_status(p: &mut Painter, f: &mut Fonts, r: Rect, pairs: &[(String, String)]) {
    card(p, f, r, "STATUS");
    let inner = Rect::new(r.x + 8, r.y + CARD_TITLE_H + 4, (r.w - 16).max(0), r.h - CARD_TITLE_H - 8);
    if inner.w <= 0 || inner.h <= 0 {
        return;
    }
    if pairs.is_empty() {
        text_top(p, f, inner.x, inner.y, "(no data yet)", 9, false, DIM);
        return;
    }
    // two columns: a fixed label strip, then the value; 14 px pitch fits six
    // rows in the 108 px card with the title bar taken out
    let label_w = 54;
    let pitch = 14;
    for (i, (k, v)) in pairs.iter().enumerate() {
        let y = inner.y + i as i32 * pitch;
        if y + pitch > inner.bottom() {
            break;
        }
        text_fit_top(p, f, inner.x, y, k, 9, DIM, label_w - 6);
        text_fit_top(p, f, inner.x + label_w, y, v, 9, FG, inner.w - label_w);
    }
}

/// CONSOLE card content: title bar, scrollback (bottom-aligned, with a
/// `▲ N more` marker while scrolled back) and the prompt + input + caret in the
/// bottom row. Called by `main.rs` after `Ui::draw`.
pub fn draw_console(p: &mut Painter, f: &mut Fonts, r: Rect, v: &ConsoleView) {
    card(p, f, r, "CONSOLE");
    let pad = 8;
    let inx = r.x + pad;
    let inw = (r.w - 2 * pad).max(0);
    if inw <= 0 || r.h <= CARD_TITLE_H + CONSOLE_INPUT_H + 4 {
        return;
    }
    let lh = Fonts::line_h(9);
    let row_y = r.bottom() - CONSOLE_INPUT_H;
    let mut area = Rect::new(inx, r.y + CARD_TITLE_H + 4, inw, (row_y - 4 - (r.y + CARD_TITLE_H + 4)).max(0));

    // `scroll` counts back from the live tail; the marker takes the bottom row
    // of the scrollback while there is newer output below the view.
    if v.scroll > 0 && area.h > lh {
        let m = format!("▲ {} more", v.scroll);
        text_fit_top(p, f, area.x, area.bottom() - lh, &m, 9, ACC, area.w);
        area.h -= lh;
    }
    let rows_fit = (area.h / lh).max(0) as usize;
    let end = v.lines.len().saturating_sub(v.scroll);
    let start = end.saturating_sub(rows_fit);
    let n = (end - start) as i32;
    let mut y = area.bottom() - n * lh;
    for (i, line) in v.lines[start..end].iter().enumerate() {
        let col = if start + i + 1 == end { FG } else { DIM };
        text_fit_top(p, f, area.x, y, line, 9, col, area.w);
        y += lh;
    }

    // ----------------------------------------------------------- input row
    let row = Rect::new(inx, row_y, inw, CONSOLE_INPUT_H - 4);
    p.round_rect(row, INPUT_BG, 4);
    p.border(row, if v.focus { ACC } else { CARD_EDGE }, 1);
    let tx = row.x + 6;
    let ty = row.y + 5;
    text_top(p, f, tx, ty, v.prompt, 10, false, ACC);
    let pw = f.text_w(v.prompt, 10, false);
    let ix = tx + pw;
    let caret_w = 2;
    let avail = (row.right() - 6 - ix).max(0);

    // caret is a CHAR index: measure the prefix in chars, never in bytes
    let chars: Vec<char> = v.input.chars().collect();
    let cursor = v.cursor.min(chars.len());
    let mut cum = Vec::with_capacity(chars.len() + 1);
    cum.push(0i32);
    for ch in &chars {
        let mut buf = [0u8; 4];
        let w = f.text_w(ch.encode_utf8(&mut buf), 10, false);
        cum.push(cum.last().copied().unwrap_or(0) + w);
    }
    // scroll the text window left just enough for the caret to stay visible
    let mut first = 0usize;
    while first < cursor && cum[cursor] - cum[first] > avail - caret_w {
        first += 1;
    }
    let mut vis = String::new();
    let mut vis_w = 0i32;
    for ch in &chars[first..] {
        let mut buf = [0u8; 4];
        let w = f.text_w(ch.encode_utf8(&mut buf), 10, false);
        if vis_w + w > avail {
            break;
        }
        vis.push(*ch);
        vis_w += w;
    }
    text_top(p, f, ix, ty, &vis, 10, false, FG);
    if v.focus {
        let cx = ix + (cum[cursor] - cum[first]).min(avail - caret_w).max(0);
        p.fill(Rect::new(cx, ty, caret_w, 12), ACC);
    }
}


pub(crate) fn draw_impl(ui: &mut Ui, p: &mut Painter, f: &mut Fonts, l: &Layout) {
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

        // the two dock cards own the tray now: frames + title bars here, their
        // content from `draw_status` / `draw_console`
        card(p, f, l.cards.status, "STATUS");
        card(p, f, l.cards.console, "CONSOLE");
    }
}


#[cfg(test)]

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

    fn inside(r: Rect, o: Rect) -> bool {
        r.x >= o.x && r.y >= o.y && r.right() <= o.right() && r.bottom() <= o.bottom()
    }

    const REG: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";
    const BOLD: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf";

    fn fonts() -> Fonts {
        Fonts::load(REG, BOLD).expect("DejaVuSans must be installed")
    }

    /// (a) the frozen layout contract: window sizes, the fixed video rect and
    /// every button inside the window and clear of the mirror.
    #[test]
    fn layout_matches_contract() {
        let bw = base_w();
        let closed = build(bw, BASE_H, false, TRAY_W);
        let open = build(bw, BASE_H, true, TRAY_W);

        assert_eq!(bw, 604, "base width must stay 604");
        assert_eq!(closed.window.w, 604);
        assert_eq!(open.window.w, 908, "tray adds 4+300");
        assert_eq!(closed.window.h, BASE_H);
        assert_eq!(open.window.h, BASE_H);
        assert_eq!(closed.video, Rect::new(66, 6, 472, 970));
        assert_eq!(open.video, closed.video, "the tray must not move the video");
        assert!(closed.tray.is_none());
        assert!(open.tray.is_some());
        assert!(closed.cards.status == Rect::new(0, 0, 0, 0), "no cards while closed");
        assert!(closed.cards.console == Rect::new(0, 0, 0, 0));

        for l in [&closed, &open] {
            for r in l.left.iter().chain(l.right.iter()) {
                assert!(
                    inside(*r, l.window),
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
    }

    /// (a2) live resize: the video keeps the phone's aspect, is centred in the
    /// space between the rails, and no button ever covers it — at any size.
    #[test]
    fn resized_window_reflows_around_the_video() {
        // wider than the phone aspect: height-limited, centred horizontally
        let l = build(800, 982, false, TRAY_W);
        let v = l.video;
        assert_eq!(v.h, 982 - 2 * PAD, "height-limited video fills the height");
        assert!(v.w < 800 - 2 * (PAD + STRIP + GAP), "width must be aspect-fit");
        let ar = v.w as f64 / v.h as f64;
        assert!((ar - 1440.0 / 2960.0).abs() < 0.01, "aspect broken: {ar}");
        let left_gap = v.x - (PAD + STRIP + GAP);
        assert_eq!(left_gap, (800 - 2 * (PAD + STRIP + GAP)) - v.w - left_gap,
            "video must be centred in the available strip");

        // taller than the phone aspect: width-limited, centred vertically
        let l2 = build(604, 1200, false, TRAY_W);
        assert_eq!(l2.video.w, 604 - 2 * (PAD + STRIP + GAP));
        assert!(l2.video.h < 1200 - 2 * PAD);
        assert!(l2.video.y > PAD, "centred vertically, not pinned to the top");

        // and the rails stay clear of the video at odd sizes
        for r in l.left.iter().chain(l.right.iter()) {
            assert!(!intersects(*r, v), "button {r} covers video {v}");
        }
    }

    /// (b) hit-testing returns exactly the drawn target.
    #[test]
    fn hit_testing_is_exact() {
        let l = build(base_w(), BASE_H, true, TRAY_W);
        let ui = Ui::new();

        let m = l.find(Action::Mirror).expect("mirror button exists");
        assert_eq!(
            ui.hit(&l, m.x + m.w / 2, m.y + m.h / 2),
            Action::Mirror
        );

        // the mirror surface belongs to the reparented scrcpy child
        assert_eq!(ui.hit(&l, l.video.x + 20, l.video.y + 40), Action::None);
        assert_eq!(ui.hit(&l, l.video.x + 20, l.video.y + 40), ui.hit(&l, -5, -5));
    }

    /// (c) every glyph the chrome draws has a real outline in the shipped font,
    /// so nothing renders as a tofu box.
    #[test]
    fn every_glyph_exists_in_dejavu() {
        let data = std::fs::read(REG).expect("DejaVuSans.ttf must be installed");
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

    /// (d) every hoverable button has a non-empty tooltip, and every tooltip
    /// sits inside the window without covering the button it describes.
    #[test]
    fn tooltips_cover_every_button_and_never_cover_it() {
        let mut f = fonts();
        for tray in [false, true] {
            let l = build(base_w(), BASE_H, tray, TRAY_W);
            let mut ui = Ui::new();
            ui.tray_open = tray;
            for a in GLYPH_ACTIONS {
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
                    inside(at, l.window),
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

    /// (e) the dwell: nothing before TIP_DWELL_MS, the tip after, one repaint
    /// per appearance, and a new hover restarts the clock.
    #[test]
    fn tooltip_waits_for_the_dwell() {
        let l = build(base_w(), BASE_H, false, TRAY_W);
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
        let l = build(base_w(), BASE_H, false, TRAY_W);
        let shot = |f: &mut Fonts, pack: &str| -> Vec<u32> {
            let mut ui = Ui::new();
            assert!(ui.set_pack(pack), "pack {pack} must be known");
            let mut pix = vec![0u32; (l.window.w * l.window.h) as usize];
            let mut p = Painter::new(&mut pix, l.window.w, l.window.h);
            ui.draw(&mut p, f, &l);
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

    /// (i) Settings and Probe are the real rail: order, glyph, tooltip and
    /// atlas coverage all pinned, so a rail edit that breaks one is caught.
    #[test]
    fn right_rail_is_wired_in() {
        assert_eq!(RIGHT, [
            Action::ScreenOff,
            Action::Mirror,
            Action::Settings,
            Action::Probe,
            Action::DragStart,
            Action::Quit,
        ]);
        assert!(!RIGHT.contains(&Action::None), "no holes in the rail");
        assert_eq!(GLYPH_ACTIONS.len(), 14);
        assert!(GLYPH_ACTIONS.contains(&Action::Settings));
        // Probe has no atlas icon: it draws ◎ from the font
        assert!(!GLYPH_ACTIONS.contains(&Action::Probe));
        assert_eq!(glyph(Action::Probe), "◎");
        assert!(icons::icon_name(Action::Probe).is_none());
        assert!(icons::icon_name(Action::Settings).is_some());
        assert!(
            hover_label(Action::Settings, &Ui::new()).is_some(),
            "Settings must have a tooltip"
        );
        assert!(
            hover_label(Action::Probe, &Ui::new()).is_some(),
            "Probe must have a tooltip"
        );

        let l = build(base_w(), BASE_H, false, TRAY_W);
        let r = l.find(Action::Probe).expect("Probe is a button");
        assert_eq!(r, l.right[3]);

        // and the probe glyph is real ink in DejaVu, not a tofu box
        let data = std::fs::read(REG).expect("DejaVuSans.ttf must be installed");
        let font = fontdue::Font::from_bytes(data, fontdue::FontSettings::default())
            .expect("DejaVuSans.ttf must parse");
        assert_ne!(font.lookup_glyph_index('◎'), 0, "◎ is missing from DejaVuSans");
    }

    /// (j) the two dock cards: zero when the tray is closed, otherwise inside
    /// the tray, clear of the video and never overlapping.
    #[test]
    fn cards_sit_inside_the_tray_and_never_overlap() {
        let closed = build(base_w(), BASE_H, false, TRAY_W);
        let zero = Rect::new(0, 0, 0, 0);
        assert_eq!(closed.cards.status, zero);
        assert_eq!(closed.cards.console, zero);
        assert_eq!(closed.console_input(), zero, "no console while closed");
        assert_eq!(closed.console_lines(), zero, "no console while closed");

        let open = build(base_w(), BASE_H, true, TRAY_W);
        let t = open.tray.expect("open tray");
        let cards = [open.cards.status, open.cards.console];
        for c in cards {
            assert!(inside(c, t), "card {c} escapes the tray {t}");
            assert!(inside(c, open.window), "card {c} escapes the window");
            assert!(!intersects(c, open.video), "card {c} covers the video");
        }
        assert!(!intersects(cards[0], cards[1]), "cards overlap");
        assert!(cards[0].y < cards[1].y, "top-down order: STATUS above CONSOLE");
    }

    /// (k) the console keeps at least 560 px of height at the reference size
    /// now that the QUEUE card is gone, and starts right under STATUS.
    #[test]
    fn console_card_fills_the_dock_under_status() {
        let l = build(base_w(), 982, true, TRAY_W);
        let c = l.cards.console;
        assert!(c.h >= 560, "console card is only {} px tall", c.h);
        assert_eq!(c.y, l.cards.status.bottom() + 8);
        assert_eq!(c.bottom(), l.tray.unwrap().bottom() - 8);
        assert!(l.console_lines().h > 500, "scrollback got {} px", l.console_lines().h);
    }

    /// (l) the console hit-testing geometry: the input row is inside the card,
    /// below the scrollback, and the two never overlap.
    #[test]
    fn console_input_is_inside_the_card_and_clear_of_the_lines() {
        let l = build(base_w(), BASE_H, true, TRAY_W);
        let c = l.cards.console;
        let input = l.console_input();
        let lines = l.console_lines();
        assert!(inside(input, c), "input row {input} escapes the console card {c}");
        assert!(inside(lines, c), "scrollback {lines} escapes the console card {c}");
        assert!(!intersects(input, lines), "input {input} covers scrollback {lines}");
        assert!(lines.bottom() <= input.y, "the scrollback must sit above the input");
        assert!(input.y > c.y + CARD_TITLE_H, "input row under the title bar");
        assert!(input.w > 0 && input.h > 0, "the input row is empty: {input}");
        // and it is where a click would be expected: bottom of the card
        assert!(input.bottom() <= c.bottom() && input.bottom() > c.bottom() - 8);
    }

    /// (m) the two content painters put ink inside their own card and nowhere
    /// else, and the caret appears only while the console has the focus.
    #[test]
    fn status_and_console_paint_inside_their_cards() {
        let mut f = fonts();
        let l = build(base_w(), BASE_H, true, TRAY_W);
        let (w, h) = (l.window.w, l.window.h);
        let paint = |f: &mut Fonts, which: Rect, pairs_empty: bool| -> Vec<u32> {
            let mut pix = vec![0u32; (w * h) as usize];
            {
                let mut p = Painter::new(&mut pix, w, h);
                if pairs_empty {
                    draw_status(&mut p, f, which, &[]);
                } else {
                    let pairs = vec![
                        ("battery".to_string(), "78%  32.4C".to_string()),
                        (
                            "focus".to_string(),
                            "com.android.chrome".to_string(),
                        ),
                    ];
                    draw_status(&mut p, f, which, &pairs);
                }
            }
            pix
        };
        let ink = |pix: &[u32]| -> Option<Rect> {
            let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            for y in 0..h {
                for x in 0..w {
                    if pix[(y * w + x) as usize] != 0 {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x);
                        y1 = y1.max(y);
                    }
                }
            }
            if x0 == i32::MAX {
                None
            } else {
                Some(Rect::new(x0, y0, x1 - x0 + 1, y1 - y0 + 1))
            }
        };

        let card = l.cards.status;
        let full = paint(&mut f, card, false);
        let b = ink(&full).expect("draw_status painted nothing");
        assert!(inside(b, card), "status ink {b} escapes its card {card}");
        let empty = paint(&mut f, card, true);
        assert!(ink(&empty).is_some(), "(no data yet) must paint something");

        let card = l.cards.console;
        let lines = vec![
            "$ echo hi".to_string(),
            "hi".to_string(),
            "$ adb devices".to_string(),
            "List of devices attached".to_string(),
            "emu-5554\tdevice".to_string(),
        ];
        let draw = |f: &mut Fonts, focus: bool, scroll: usize| -> Vec<u32> {
            let mut pix = vec![0u32; (w * h) as usize];
            {
                let mut p = Painter::new(&mut pix, w, h);
                draw_console(
                    &mut p,
                    f,
                    card,
                    &ConsoleView {
                        lines: &lines,
                        input: "ls -la /sdcard",
                        cursor: 6,
                        prompt: "$ ",
                        scroll,
                        focus,
                    },
                );
            }
            pix
        };
        let live = draw(&mut f, true, 0);
        let b = ink(&live).expect("draw_console painted nothing");
        assert!(inside(b, card), "console ink {b} escapes its card {card}");
        let back = draw(&mut f, true, 12);
        assert_ne!(live, back, "the ▲ N more marker must change the pixels");
        assert!(ink(&back).is_some());
        let unfocused = draw(&mut f, false, 0);
        assert_ne!(live, unfocused, "the caret must only be drawn while focused");
    }
}
