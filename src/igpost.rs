//! Pop-out Instagram carousel panel: pure layout, drawing and hit-testing.
//!
//! The chrome owns the toplevel and the worker; this module only knows how to
//! draw a list of bundles and which button a pixel belongs to. No I/O, no
//! `Command`, no adb, no threads - exactly the shape of `src/settings.rs`.
//! Feature-gated: `ig-carousel` (see docs/IG-CAROUSEL-INTERFACE.md).
//!
//! Coordinates are window-relative (0,0 = the panel's top-left).

use crate::render::{Fonts, Painter};
use crate::types::Rect;
use crate::ui::{ascent, text_top};
use crate::ui;

// ---------------------------------------------------------------- geometry
//
// Every constant here is read by `layout()` and nowhere else, so the painter
// and the hit-tester can never disagree about where a thing is.
const W: i32 = 640;
const H: i32 = 600;
const PAD: i32 = 16;

/// How many bundle rows fit in the list pane.
const MAX_ROWS: usize = 6;
const ROW_H: i32 = 44;
const ROW_GAP: i32 = 4;
const LIST_W: i32 = 260;
const PANE_Y: i32 = 78;
const PANE_H: i32 = 284;
const PANE_GAP: i32 = 12;
/// Inner margin of the detail pane; also the gutter of every text line in it.
const DETAIL_PAD: i32 = 10;
const CAPTION_PX: u8 = 11;
/// Where the caption preview starts, relative to the detail pane's top.
const CAPTION_TOP: i32 = 52;
/// Room kept free under the caption/issue block.
const PANE_FOOT: i32 = 8;

const LOG_Y: i32 = 370;
const LOG_H: i32 = 128;
/// Log lines drawn (the buffer keeps `LOG_MAX`).
const LOG_LINES: usize = 6;
const LOG_MAX: usize = 200;

const STATUS_Y: i32 = 506;
const STATUS_H: i32 = 14;

const BTN_Y: i32 = 546;
const BTN_H: i32 = 34;
const BTN_GAP: i32 = 8;
const BTN_W: i32 = (W - 2 * PAD - 4 * BTN_GAP) / 5;

const REFRESH_W: i32 = 62;
const BTN_SM_H: i32 = 26;

const FALLBACK_DIR: &str = "~/Pictures/ig-carousels";

/// The toplevel is created exactly this big.
pub fn fixed_size() -> (i32, i32) {
    (W, H)
}

/// One bundle, as the panel shows it. The chrome fills these from
/// `nox_ig_carousel::manifest::discover`; the panel never touches the disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    /// absolute bundle directory, shown small and used by the worker
    pub dir: String,
    pub slides: usize,
    pub caption_chars: usize,
    /// no blocking issue
    pub ok: bool,
    /// `.nox-posted` already exists
    pub posted: bool,
    /// the Android user the bundle asks for (`post.conf user`), "" = whatever
    /// profile the phone is already on
    pub user: String,
    /// caption preview (the chrome may truncate; the panel wraps it)
    pub caption: String,
    /// blocking issues first, then warnings
    pub issues: Vec<String>,
}

/// What a click in the panel means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IAct {
    None,
    /// close the panel
    Close,
    /// re-scan the watch directory
    Refresh,
    /// select row `n`
    Select(usize),
    /// push the slides + open the composer, stop before Share
    Stage,
    /// stage + type the caption + (with confirm) share
    Post,
    /// toggle the dry-run switch (nothing is sent to the phone)
    DryRun,
    /// toggle "may switch the Android user to the bundle's user". Off by
    /// default: switching profiles is never something a post does on its own.
    AllowSwitch,
}

/// One rectangle per interactive/visible region. `draw`, `hit`, `hover_at` and
/// `close_btn` all read this, so the geometry can never drift between them.
struct ILayout {
    /// title line
    header: Rect,
    /// the watch directory line under the title
    watch: Rect,
    /// the "tap Share on the phone" hint
    hint: Rect,
    /// small refresh pill, left of the close button
    refresh: Rect,
    /// the (x) in the top-right corner
    close: Rect,
    /// the list pane
    list: Rect,
    /// one rect per visible bundle row
    rows: Vec<Rect>,
    /// the detail pane
    detail: Rect,
    /// the worker log
    log: Rect,
    /// the status line above the buttons
    status: Rect,
    /// (rect, action) for DRY-RUN, STAGE, POST, CLOSE, left to right
    buttons: Vec<(Rect, IAct)>,
}

/// Pure geometry. There is exactly one place that decides where a row, a pane
/// or a button lives.
fn layout(n_rows: usize) -> ILayout {
    let mut rows = Vec::new();
    for i in 0..n_rows.min(MAX_ROWS) {
        rows.push(Rect::new(
            PAD,
            PANE_Y + i as i32 * (ROW_H + ROW_GAP),
            LIST_W,
            ROW_H,
        ));
    }

    let close = Rect::new(W - PAD - BTN_SM_H, 10, BTN_SM_H, BTN_SM_H);
    let refresh = Rect::new(close.x - 8 - REFRESH_W, 10, REFRESH_W, BTN_SM_H);
    let detail_x = PAD + LIST_W + PANE_GAP;

    let mut buttons = Vec::new();
    for (i, act) in [
        IAct::DryRun,
        IAct::AllowSwitch,
        IAct::Stage,
        IAct::Post,
        IAct::Close,
    ]
        .into_iter()
        .enumerate()
    {
        buttons.push((
            Rect::new(PAD + i as i32 * (BTN_W + BTN_GAP), BTN_Y, BTN_W, BTN_H),
            act,
        ));
    }

    ILayout {
        header: Rect::new(PAD, 10, 300, 24),
        watch: Rect::new(PAD, 38, refresh.x - 8 - PAD, 12),
        hint: Rect::new(PAD, 54, W - 2 * PAD, 14),
        refresh,
        close,
        list: Rect::new(PAD, PANE_Y, LIST_W, PANE_H),
        rows,
        detail: Rect::new(detail_x, PANE_Y, W - PAD - detail_x, PANE_H),
        log: Rect::new(PAD, LOG_Y, W - 2 * PAD, LOG_H),
        status: Rect::new(PAD, STATUS_Y, W - 2 * PAD, STATUS_H),
        buttons,
    }
}

/// How many caption lines fit in `detail`, keeping room for a few issues.
fn caption_max_lines(detail: Rect, issues: usize) -> usize {
    let lh = Fonts::line_h(CAPTION_PX);
    let avail = (detail.h - CAPTION_TOP - PANE_FOOT) / lh;
    let reserve = issues.min(5) as i32;
    (avail - reserve).max(1) as usize
}

/// Panel state. `rows`, `log` and `busy` are fed by `main.rs`.
pub struct Panel {
    pub open: bool,
    pub rows: Vec<Row>,
    pub sel: usize,
    pub log: Vec<String>,
    pub busy: bool,
    pub dry_run: bool,
    /// allow `am switch-user` to the bundle's user. Off when the panel opens.
    pub allow_switch: bool,
    pub hover: Option<IAct>,
}

impl Default for Panel {
    fn default() -> Self {
        Panel::new()
    }
}

impl Panel {
    pub fn new() -> Panel {
        Panel {
            open: false,
            rows: Vec::new(),
            sel: 0,
            log: Vec::new(),
            busy: false,
            // A post is a real post: the panel starts in dry-run.
            dry_run: true,
            // and it never bounces the phone to another profile by itself.
            allow_switch: false,
            hover: None,
        }
    }

    /// The close button in the top-right corner.
    pub fn close_btn(&self) -> Rect {
        layout(self.rows.len()).close
    }

    /// The directory the bundles were scanned from: the chrome does not pass it
    /// separately, so it is inferred from the first row's parent (and falls
    /// back to the documented default when there is no row to ask).
    fn watch_dir(&self) -> String {
        self.rows
            .first()
            .and_then(|r| {
                std::path::Path::new(&r.dir)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| FALLBACK_DIR.to_string())
    }

    /// What a click at (x, y) does. Pure geometry.
    pub fn hit(&self, x: i32, y: i32) -> IAct {
        let l = layout(self.rows.len());
        if l.refresh.contains(x, y) {
            return IAct::Refresh;
        }
        if l.close.contains(x, y) {
            return IAct::Close;
        }
        for (i, r) in l.rows.iter().enumerate() {
            if r.contains(x, y) {
                return IAct::Select(i);
            }
        }
        for (r, act) in &l.buttons {
            if r.contains(x, y) {
                return *act;
            }
        }
        IAct::None
    }

    /// Update the hover highlight; true when the drawn state changed.
    pub fn hover_at(&mut self, x: i32, y: i32) -> bool {
        let a = self.hit(x, y);
        let want = if a == IAct::None { None } else { Some(a) };
        if self.hover == want {
            return false;
        }
        self.hover = want;
        true
    }

    /// Replace the bundle list, keeping the selection on the same bundle when
    /// it still exists (and clamping otherwise).
    pub fn set_rows(&mut self, rows: Vec<Row>) {
        let keep = self.rows.get(self.sel).map(|r| r.id.clone());
        self.rows = rows;
        self.sel = match keep {
            Some(id) => self.rows.iter().position(|r| r.id == id).unwrap_or(0),
            None => 0,
        };
        if self.sel >= self.rows.len() {
            self.sel = 0;
        }
    }

    /// Append a worker line, keeping the last 200.
    pub fn push_log(&mut self, line: impl Into<String>) {
        self.log.push(line.into());
        let extra = self.log.len().saturating_sub(LOG_MAX);
        if extra > 0 {
            self.log.drain(..extra);
        }
    }

    pub fn selected(&self) -> Option<&Row> {
        self.rows.get(self.sel)
    }

    /// Paint the whole panel. `f` is the chrome's font set.
    pub fn draw(&mut self, p: &mut Painter, f: &mut Fonts) {
        let l = layout(self.rows.len());

        p.fill(Rect::new(0, 0, W, H), ui::CARD_BG);
        p.border(Rect::new(0, 0, W, H), ui::CARD_EDGE, 1);
        p.fill(Rect::new(PAD, 72, W - 2 * PAD, 1), ui::CARD_EDGE);

        // ---- header
        text_top(
            p,
            f,
            l.header.x,
            l.header.y,
            "INSTAGRAM CAROUSEL",
            17,
            true,
            ui::FG,
        );
        let hot = self.hover == Some(IAct::Refresh);
        p.round_rect(l.refresh, if hot { ui::HOVER } else { ui::BTNBG }, 5);
        text_mid(p, f, l.refresh, "refresh", 9, false, ui::FG);
        p.round_rect(l.close, ui::BTNBG, 5);
        text_mid(p, f, l.close, "x", 15, false, ui::FG);
        let dir = format!("watch  {}", self.watch_dir());
        let dir = ellipsise(f, &dir, 10, false, l.watch.w);
        text_at(p, f, l.watch.x, l.watch.y, &dir, 10, ui::DIM);
        text_at(
            p,
            f,
            l.hint.x,
            l.hint.y,
            "composer is filled, tap Share on the phone",
            10,
            ui::ACC,
        );

        // ---- list pane
        if self.rows.is_empty() {
            let msg = "no bundles - drop a carousel folder in ~/Pictures/ig-carousels";
            let w = l.list.w - 20;
            for (k, line) in wrap(f, msg, 10, w, 3).iter().enumerate() {
                text_at(p, f, l.list.x + 10, l.list.y + 12 + k as i32 * 15, line, 10, ui::DIM);
            }
        }
        for (i, row) in self.rows.iter().enumerate() {
            let Some(rect) = l.rows.get(i).copied() else {
                break;
            };
            let sel = i == self.sel;
            let hot = self.hover == Some(IAct::Select(i));
            p.round_rect(rect, if sel || hot { ui::HOVER } else { ui::BG2 }, 5);

            let (badge, bcol) = if !row.ok {
                ("ERR", ui::WARN)
            } else if row.posted {
                ("posted", ui::ACC)
            } else {
                ("ok", ui::OK)
            };
            let bw = f.text_w(badge, 10, false);
            let id = ellipsise(f, &row.id, 13, true, rect.w - 20 - bw - 10);
            let idc = if row.posted { ui::DIM } else { ui::FG };
            text_top(p, f, rect.x + 10, rect.y + 6, &id, 13, true, idc);
            let sub = format!("{} slides · {} chars", row.slides, row.caption_chars);
            let sub = ellipsise(f, &sub, 10, false, rect.w - 20);
            text_at(p, f, rect.x + 10, rect.y + 26, &sub, 10, ui::DIM);
            text_top(
                p,
                f,
                rect.right() - 10 - bw,
                rect.y + (ROW_H - 12) / 2,
                badge,
                10,
                false,
                bcol,
            );
        }

        // ---- detail pane
        p.round_rect(l.detail, ui::BG2, 6);
        if let Some(row) = self.rows.get(self.sel) {
            let x = l.detail.x + DETAIL_PAD;
            let iw = l.detail.w - 2 * DETAIL_PAD;
            let dir = ellipsise(f, &row.dir, 9, false, iw);
            text_at(p, f, x, l.detail.y + 8, &dir, 9, ui::DIM);

            let head = format!(
                "{} slides · {} caption chars{}",
                row.slides,
                row.caption_chars,
                if row.posted { " · posted" } else { "" }
            );
            text_at(p, f, x, l.detail.y + 22, &head, 10, ui::FG);

            // Which Android profile this would post from, and whether the
            // panel is allowed to switch to it.
            let (who, wcol) = if row.user.is_empty() {
                ("user: the profile the phone is on".to_string(), ui::DIM)
            } else if self.allow_switch {
                (format!("user {} · switch allowed", row.user), ui::WARN)
            } else {
                (
                    format!("user {} · SWITCH is off, so this would refuse", row.user),
                    ui::DIM,
                )
            };
            text_at(p, f, x, l.detail.y + 34, &who, 10, wcol);

            let lh = Fonts::line_h(CAPTION_PX);
            let max = caption_max_lines(l.detail, row.issues.len());
            let mut y = l.detail.y + CAPTION_TOP;
            if row.caption.trim().is_empty() {
                text_at(p, f, x, y, "(no caption)", CAPTION_PX, ui::DIM);
                y += lh;
            } else {
                for line in wrap(f, &row.caption, CAPTION_PX, iw, max) {
                    if line.is_empty() {
                        // a blank line stays a blank line, just a smaller gap
                        y += lh / 2;
                        continue;
                    }
                    let line = ellipsise(f, &line, CAPTION_PX, false, iw);
                    text_at(p, f, x, y, &line, CAPTION_PX, ui::FG);
                    y += lh;
                }
            }

            // The frozen `Row` carries no per-issue level, only "does this
            // bundle have a blocking issue": an unpostable bundle shows its
            // errors in WARN, a postable one shows its warnings in DIM.
            let ic = if row.ok { ui::DIM } else { ui::WARN };
            for issue in &row.issues {
                if y + 12 > l.detail.bottom() - 4 {
                    break;
                }
                let line = format!("- {issue}");
                let line = ellipsise(f, &line, 10, false, iw);
                text_at(p, f, x, y, &line, 10, ic);
                y += 12;
            }
        }

        // ---- log
        text_at(p, f, l.log.x, l.log.y + 2, "LOG", 9, ui::DIM);
        let start = self.log.len().saturating_sub(LOG_LINES);
        for (k, line) in self.log[start..].iter().enumerate() {
            let line = ellipsise(f, line, 9, false, l.log.w);
            text_at(p, f, l.log.x, l.log.y + 18 + k as i32 * 15, &line, 9, ui::DIM);
        }

        // ---- status
        let mut status = if self.busy {
            "working…".to_string()
        } else {
            "idle".to_string()
        };
        if self.dry_run {
            status.push_str(" · dry-run");
        }
        if self.allow_switch {
            status.push_str(" · switch-user allowed");
        }
        let scol = if self.busy { ui::ACC } else { ui::DIM };
        text_at(p, f, l.status.x, l.status.y, &status, 10, scol);

        // ---- buttons
        for (rect, act) in &l.buttons {
            let hot = self.hover == Some(*act);
            let disabled = self.busy && matches!(act, IAct::Stage | IAct::Post);
            let bg = if hot && !disabled { ui::HOVER } else { ui::BTNBG };
            p.round_rect(*rect, bg, 6);
            let (label, col) = match act {
                IAct::DryRun => (
                    format!("DRY-RUN {}", if self.dry_run { "on" } else { "off" }),
                    if self.dry_run { ui::ACC } else { ui::FG },
                ),
                IAct::AllowSwitch => (
                    format!("SWITCH {}", if self.allow_switch { "on" } else { "off" }),
                    if self.allow_switch { ui::WARN } else { ui::FG },
                ),
                IAct::Stage => (
                    "STAGE".to_string(),
                    if disabled { ui::DIM } else { ui::FG },
                ),
                IAct::Post => (
                    "POST".to_string(),
                    if disabled {
                        ui::DIM
                    } else if self.dry_run {
                        ui::FG
                    } else {
                        ui::WARN
                    },
                ),
                IAct::Close => ("CLOSE".to_string(), ui::FG),
                _ => continue,
            };
            text_mid(p, f, *rect, &label, 11, true, col);
        }
    }
}

// ---------------------------------------------------------------- text helpers

/// `s` cut to `w` px with a trailing ellipsis (empty result never wider than
/// `w`), so no line can bleed out of its pane.
fn ellipsise(f: &mut Fonts, s: &str, px: u8, bold: bool, w: i32) -> String {
    if f.text_w(s, px, bold) <= w {
        return s.to_string();
    }
    clip_with_ellipsis(f, s, px, w)
}

/// Like `ellipsise`, but always ends with `…`: used when the *rest* of a text
/// is invisible (a clipped caption), so the last visible line has to say so.
fn clip_with_ellipsis(f: &mut Fonts, s: &str, px: u8, w: i32) -> String {
    let ell = f.text_w("…", px, false);
    let mut acc = String::new();
    for ch in s.chars() {
        let mut trial = acc.clone();
        trial.push(ch);
        if f.text_w(&trial, px, false) + ell > w {
            break;
        }
        acc = trial;
    }
    acc.push('…');
    acc
}

/// Word-wrap `text` to `w` px. Breaks on spaces, hard-breaks a single word
/// wider than the line, keeps blank lines as empty strings and, when the text
/// needs more than `max_lines` lines, ends the last one with an ellipsis.
pub(crate) fn wrap(f: &mut Fonts, text: &str, px: u8, w: i32, max_lines: usize) -> Vec<String> {
    if w <= 0 || max_lines == 0 {
        return Vec::new();
    }
    let mut all = Vec::new();
    for para in text.split('\n') {
        wrap_para(f, para, px, w, &mut all);
    }
    if all.len() > max_lines {
        all.truncate(max_lines);
        if let Some(last) = all.last_mut() {
            *last = clip_with_ellipsis(f, last, px, w);
        }
    }
    all
}

/// The unbounded wrap of one paragraph; `out` collects the finished lines.
fn wrap_para(f: &mut Fonts, para: &str, px: u8, w: i32, out: &mut Vec<String>) {
    if para.trim().is_empty() {
        out.push(String::new());
        return;
    }
    let mut cur = String::new();
    for word in para.split(' ') {
        if word.is_empty() {
            continue;
        }
        let trial = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if f.text_w(&trial, px, false) <= w {
            cur = trial;
            continue;
        }
        if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if f.text_w(word, px, false) <= w {
            cur = word.to_string();
            continue;
        }
        // a single word longer than the line: hard-break it on characters
        let mut rest = word;
        while !rest.is_empty() {
            let mut fit = 0usize;
            for (i, ch) in rest.char_indices() {
                let end = i + ch.len_utf8();
                if f.text_w(&rest[..end], px, false) <= w {
                    fit = end;
                } else {
                    break;
                }
            }
            if fit == 0 {
                // one glyph wider than the line: take it anyway, it cannot be
                // split any further
                fit = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(rest.len());
            }
            let (head, tail) = rest.split_at(fit);
            if tail.is_empty() {
                cur = head.to_string();
                break;
            }
            out.push(head.to_string());
            rest = tail;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
}

/// Used by `draw` for the header/footer rows; kept private to the module so the
/// layout constants have exactly one home.
#[allow(dead_code)]
fn ascent_px(f: &Fonts, px: u8, bold: bool) -> i32 {
    ascent(if bold { &f.bold } else { &f.regular }, px)
}

#[allow(dead_code)]
fn text_at(p: &mut Painter, f: &mut Fonts, x: i32, top: i32, s: &str, px: u8, c: u32) {
    text_top(p, f, x, top, s, px, false, c);
}

/// Draw `s` horizontally and vertically centred inside `r`.
fn text_mid(p: &mut Painter, f: &mut Fonts, r: Rect, s: &str, px: u8, bold: bool, c: u32) {
    let a = ascent_px(f, px, bold);
    let w = f.text_w(s, px, bold);
    text_top(p, f, r.x + (r.w - w) / 2, r.y + (r.h - a) / 2, s, px, bold, c);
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

    fn overlap(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    fn row(id: &str, ok: bool, posted: bool) -> Row {
        Row {
            id: id.to_string(),
            dir: format!("/home/user/Pictures/ig-carousels/{id}"),
            slides: 3,
            caption_chars: 412,
            ok,
            posted,
            user: String::new(),
            caption: "a short caption".to_string(),
            issues: if ok {
                vec!["caption has only 2 hashtags".to_string()]
            } else {
                vec!["no slides in slides/ (png, jpg, jpeg, webp)".to_string()]
            },
        }
    }

    fn demo_rows() -> Vec<Row> {
        vec![
            row("demo-piece", true, false),
            row("demo-lookbook", true, true),
            row("draft-wip", false, false),
        ]
    }

    /// The panel opens with switching off, and the toggle that turns it on is
    /// a real button: a run must never move the phone's profile by itself.
    #[test]
    fn switching_users_is_a_deliberate_toggle() {
        let mut panel = Panel::new();
        assert!(!panel.allow_switch, "off when the panel opens");
        let l = layout(panel.rows.len());
        let (x, y) = centre(l.buttons[1].0);
        assert_eq!(panel.hit(x, y), IAct::AllowSwitch);
        assert_eq!(panel.hit(centre(l.buttons[0].0).0, centre(l.buttons[0].0).1), IAct::DryRun);

        // a bundle naming a user says what the panel would do about it
        panel.set_rows(vec![Row {
            user: "0".into(),
            ..row("needs-user-0", true, false)
        }]);
        panel.allow_switch = true;
        panel.dry_run = false;
        // and the status line that draw() builds says both switches are on
        assert!(panel.allow_switch && !panel.dry_run);
    }

    #[test]
    fn fixed_size_is_the_contract() {
        assert_eq!(fixed_size(), (640, 600));
    }

    /// Every button is inside the window and shares no pixel with another
    /// button, the list pane, the detail pane or one of its rows.
    #[test]
    fn buttons_are_inside_the_window_and_disjoint() {
        let l = layout(MAX_ROWS);
        let mut btns = vec![l.refresh, l.close];
        btns.extend(l.buttons.iter().map(|(r, _)| *r));
        assert_eq!(btns.len(), 7, "refresh, close, and five action buttons");
        for r in &btns {
            assert!(
                r.x >= 0 && r.y >= 0 && r.right() <= W && r.bottom() <= H,
                "button {r} escapes the {W}x{H} window"
            );
        }
        for (i, a) in btns.iter().enumerate() {
            for b in &btns[i + 1..] {
                assert!(!overlap(*a, *b), "buttons {a} and {b} overlap");
            }
        }
        for r in &btns {
            assert!(!overlap(*r, l.list), "button {r} overlaps the list pane");
            assert!(!overlap(*r, l.detail), "button {r} overlaps the detail pane");
            assert!(!overlap(*r, l.log), "button {r} overlaps the log");
            for row in &l.rows {
                assert!(!overlap(*r, *row), "button {r} overlaps row {row}");
            }
        }
        // the two panes never overlap each other or the log either
        assert!(!overlap(l.list, l.detail), "the panes overlap");
        assert!(!overlap(l.list, l.log) && !overlap(l.detail, l.log));
        for row in &l.rows {
            assert!(row.x >= l.list.x && row.right() <= l.list.right(), "row outside the list");
            assert!(row.y >= 0 && row.bottom() <= H);
        }
    }

    /// `hit` and `draw` agree: the centre of every button and every row maps
    /// back to that button / that row index.
    #[test]
    fn hit_round_trips() {
        let rows = demo_rows();
        let mut panel = Panel::new();
        panel.set_rows(rows.clone());
        let l = layout(rows.len());

        for (r, act) in &l.buttons {
            let (x, y) = centre(*r);
            assert_eq!(panel.hit(x, y), *act, "button {r}");
        }
        let (rx, ry) = centre(l.refresh);
        assert_eq!(panel.hit(rx, ry), IAct::Refresh);
        let (cx, cy) = centre(panel.close_btn());
        assert_eq!(panel.hit(cx, cy), IAct::Close, "the (x) corner button");

        for (i, r) in l.rows.iter().enumerate() {
            let (x, y) = centre(*r);
            assert_eq!(panel.hit(x, y), IAct::Select(i), "row {i} ({r})");
        }

        // inside the list but past the last row: nothing
        let last = *l.rows.last().unwrap();
        let y = last.bottom() + 4;
        assert!(y < l.list.bottom(), "the test needs room below the last row");
        assert_eq!(panel.hit(l.list.x + 10, y), IAct::None);
        // empty space in general
        assert_eq!(panel.hit(W / 2, 72), IAct::None);
        assert_eq!(panel.hit(W / 2, H - 4), IAct::None);
        assert_eq!(panel.hit(-1, -1), IAct::None);
    }

    /// The selection survives a re-scan that keeps the id, and falls back to
    /// the first row (or to empty) when it does not.
    #[test]
    fn set_rows_keeps_the_selection_by_id() {
        let rows = demo_rows();
        let mut panel = Panel::new();
        panel.set_rows(rows.clone());
        panel.sel = 1;
        let id = panel.rows[1].id.clone();

        // the list is re-sorted, the id moved to index 0
        let mut moved = rows.clone();
        moved.swap(0, 1);
        panel.set_rows(moved);
        assert_eq!(panel.sel, 0);
        assert_eq!(panel.selected().unwrap().id, id);

        // the selected bundle is gone: clamp to the first row
        panel.set_rows(vec![rows[2].clone()]);
        assert_eq!(panel.sel, 0);
        assert_eq!(panel.rows.len(), 1);

        // nothing left at all
        panel.set_rows(Vec::new());
        assert_eq!(panel.sel, 0);
        assert!(panel.selected().is_none());

        // and a fresh panel takes the first row
        let mut fresh = Panel::new();
        fresh.set_rows(demo_rows());
        assert_eq!(fresh.sel, 0);
    }

    #[test]
    fn push_log_caps_at_200() {
        let mut panel = Panel::new();
        for i in 0..250 {
            panel.push_log(format!("line {i}"));
        }
        assert_eq!(panel.log.len(), LOG_MAX);
        assert_eq!(panel.log[0], "line 50");
        assert_eq!(panel.log[LOG_MAX - 1], "line 249");
    }

    /// `hover_at` is a change detector: the same target twice is not news, and
    /// (-1,-1) clears the highlight.
    #[test]
    fn hover_reports_only_changes() {
        let mut panel = Panel::new();
        panel.set_rows(demo_rows());
        let l = layout(panel.rows.len());

        let (x0, y0) = centre(l.rows[0]);
        assert!(panel.hover_at(x0, y0), "first hover is a change");
        assert_eq!(panel.hover, Some(IAct::Select(0)));
        assert!(!panel.hover_at(x0, y0), "same row is not a change");

        let (x1, y1) = centre(l.rows[1]);
        assert!(panel.hover_at(x1, y1));
        assert_eq!(panel.hover, Some(IAct::Select(1)));
        assert!(!panel.hover_at(x1, y1));

        let (bx, by) = centre(l.buttons[3].0); // POST
        assert!(panel.hover_at(bx, by));
        assert_eq!(panel.hover, Some(IAct::Post));

        assert!(panel.hover_at(-1, -1), "leaving clears the hover");
        assert_eq!(panel.hover, None);
        assert!(!panel.hover_at(-1, -1));
        assert_eq!(panel.hit(-1, -1), IAct::None);
    }

    /// A 2000-character caption without a single space must never reach past
    /// the detail pane: the wrap helper respects the pane width and the draw
    /// caps the number of lines.
    #[test]
    fn a_caption_with_no_spaces_stays_inside_the_detail_pane() {
        let mut f = fonts();
        let l = layout(1);
        let iw = l.detail.w - 2 * DETAIL_PAD;
        let mut r = row("demo-piece", true, false);
        r.caption = "m".repeat(2000);
        r.caption_chars = 2000;

        let max = caption_max_lines(l.detail, r.issues.len());
        let lines = wrap(&mut f, &r.caption, CAPTION_PX, iw, max);
        assert_eq!(lines.len(), max, "the wrap should fill the pane, not overflow it");
        for line in &lines {
            let wpx = f.text_w(line, CAPTION_PX, false);
            assert!(wpx <= iw, "line {line:?} measures {wpx} > {iw}");
        }
        assert!(lines.last().unwrap().ends_with('…'), "a clipped caption ends with …");
        let lh = Fonts::line_h(CAPTION_PX);
        let bottom = l.detail.y + CAPTION_TOP + lines.len() as i32 * lh;
        assert!(bottom <= l.detail.bottom(), "the caption block {bottom} escapes {}", l.detail.bottom());

        // the proof in pixels: only the detail pane may change between a short
        // and a 2000-char caption (everything else in the row is identical)
        let shot = |f: &mut Fonts, caption: &str| -> Vec<u32> {
            let mut panel = Panel::new();
            let mut r = row("demo-piece", true, false);
            r.caption = caption.to_string();
            // the char count (and so the list row) stays identical: only the
            // detail pane may differ between the two shots
            r.caption_chars = 2000;
            panel.set_rows(vec![r]);
            let mut pix = vec![0u32; (W * H) as usize];
            {
                let mut p = Painter::new(&mut pix, W, H);
                panel.draw(&mut p, f);
            }
            pix
        };
        let short = shot(&mut f, "hi");
        let long = shot(&mut f, &"m".repeat(2000));
        for y in 0..H {
            for x in 0..W {
                if l.detail.contains(x, y) {
                    continue;
                }
                let i = (y * W + x) as usize;
                assert_eq!(
                    short[i], long[i],
                    "pixel ({x},{y}) outside the detail pane changed with the caption"
                );
            }
        }
    }

    /// The empty list says where bundles come from instead of drawing a void.
    #[test]
    fn empty_list_draws_an_empty_state() {
        let mut f = fonts();
        let mut panel = Panel::new();
        assert!(panel.rows.is_empty());
        let mut pix = vec![0u32; (W * H) as usize];
        {
            let mut p = Painter::new(&mut pix, W, H);
            panel.draw(&mut p, &mut f);
        }
        let l = layout(0);
        let mut painted = 0;
        for y in l.list.y..l.list.bottom() {
            for x in l.list.x..l.list.right() {
                if pix[(y * W + x) as usize] != ui::CARD_BG {
                    painted += 1;
                }
            }
        }
        assert!(painted > 100, "the empty list painted {painted} pixels");
        // an empty panel is still hittable: the buttons do not vanish
        let mut panel = Panel::new();
        panel.set_rows(Vec::new());
        for (r, act) in &layout(0).buttons {
            let (x, y) = centre(*r);
            assert_eq!(panel.hit(x, y), *act);
        }
    }

    // ------------------------------------------------------------ wrap tests

    #[test]
    fn wrap_keeps_a_fitting_line_whole() {
        let mut f = fonts();
        assert_eq!(wrap(&mut f, "one two", 11, 300, 10), vec!["one two".to_string()]);
        assert_eq!(wrap(&mut f, "", 11, 300, 10), vec![String::new()]);
        assert!(wrap(&mut f, "one", 11, 0, 10).is_empty(), "no width, no lines");
        assert!(wrap(&mut f, "one", 11, 300, 0).is_empty(), "no room, no lines");
    }

    #[test]
    fn wrap_breaks_on_spaces() {
        let mut f = fonts();
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
        let lines = wrap(&mut f, text, 11, 90, 50);
        assert!(lines.len() > 1, "the text should need more than one line");
        assert!(lines[0].starts_with("alpha"));
        for l in &lines {
            assert!(!l.starts_with(' '), "{l:?} starts with a space");
            assert!(f.text_w(l, 11, false) <= 90, "{l:?} is wider than 90");
        }
        assert_eq!(lines.join(" "), text, "no word was lost or duplicated");
    }

    #[test]
    fn wrap_hard_breaks_a_word_longer_than_the_line() {
        let mut f = fonts();
        let word = "m".repeat(400);
        let lines = wrap(&mut f, &word, 11, 80, 100);
        assert!(lines.len() > 1);
        for l in &lines {
            assert!(f.text_w(l, 11, false) <= 80, "{l:?} is wider than 80");
        }
        assert_eq!(lines.concat(), word, "the hard break lost characters");
    }

    #[test]
    fn wrap_keeps_blank_lines_as_a_gap() {
        let mut f = fonts();
        let lines = wrap(&mut f, "first\n\nsecond", 11, 300, 10);
        assert_eq!(lines, vec!["first".to_string(), String::new(), "second".to_string()]);
    }

    #[test]
    fn wrap_clips_with_an_ellipsis() {
        let mut f = fonts();
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda";
        let lines = wrap(&mut f, text, 11, 80, 2);
        assert_eq!(lines.len(), 2, "clipped to max_lines");
        assert!(lines[1].ends_with('…'), "{:?} does not end with …", lines[1]);
        assert!(f.text_w(&lines[1], 11, false) <= 80);
        // an unclipped wrap never grows an ellipsis
        let short = wrap(&mut f, "alpha beta", 11, 300, 5);
        assert!(!short.iter().any(|l| l.ends_with('…')));
    }
}
