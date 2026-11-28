# Dock + console + probe — frozen interface (swarm split)

> **2026-11-28 addendum:** the QUEUE card and the transfer pipeline were removed
> with the Instagram carousel panel (see `AUTOMATION-IDEAS.md` §6.2). The dock
> is now **STATUS + CONSOLE** (`Cards` has no `queue` field), `build()` takes
> four arguments (no `n_rows`), the right rail is
> `[ScreenOff, Mirror, Settings, Probe, DragStart, Quit]` (length 6),
> `Ui::draw(p, f, l)` has no items/drop-hot arguments, and `hit(l, x, y)` has
> no `n_rows`. The transfer `Action`s (`Transfers`, `PickFiles`, `ArmIg`,
> `ClearDone`, `ShareRow`, `RemoveRow`, `IgPost`) are gone from `types.rs`.
> The geometry notes below describe the pre-removal contract and are kept for
> the swarm-split history.

Backlog items 1-3 from `docs/AUTOMATION-IDEAS.md`. Three workers run in parallel
on **disjoint files**; the lead keeps `main.rs`, `types.rs`, `lib.rs` and does the
wiring afterwards. Everything here is agreed **before** the work starts — if a
worker needs a change, it says so in the report instead of editing outside its
scope.

## Ownership — do not edit outside your column

| who | files | slice |
| --- | --- | --- |
| **W-A (dock)** | `src/ui.rs`, `src/icons.rs` | right dock: STATUS / QUEUE / CONSOLE cards, geometry, paint, hit-test |
| **W-B (console+status)** | `src/console.rs` (new), `src/status.rs` (new) | console state machine, adb status parsers |
| **W-C (input)** | `src/probe.rs` (new), `src/x11.rs` (additive only) | pointer grab, keyboard decode, video→device coordinate math |
| lead | `src/main.rs`, `src/types.rs`, `src/lib.rs`, `docs/*` | wiring, event routing, action dispatch |

Rules for every worker:

- `cargo build --release && cargo test --release` must stay green. Stubs already
  exist in your files; replace them, keep the public API.
- **Do not touch `src/main.rs`, `src/types.rs`, `src/lib.rs`.** Any `Action`
  variant you think you need is already there or the lead adds it.
- Do not start, kill, or restart the running `nox-rs` process or `scrcpy` — it
  owns the X window the user is looking at (pid in `/tmp/nox.pid`). Headless
  tests only; `cargo test` and `cargo run --bin ui-shot` are fine.
- Do not change the left rail, the video rect, or the window width contract.
- Rust 2021, no new crates (`x11rb`, `serde_json`, `libc`, `fontdue` only).

## Frozen geometry (W-A owns the implementation)

Window stays `604` wide when the dock is closed; with the dock open it is
`604 + TRAY_GAP + tray_w`. `build(base_w, base_h, tray_open, tray_w, n_rows)`
keeps its exact signature, so `main.rs` and the existing tests keep working.

```rust
pub struct Cards {
    pub status: Rect,   // t.x+8, t.y+8, t.w-16, 108
    pub queue:  Rect,   // t.x+8, status.bottom()+8, t.w-16, 260
    pub console: Rect,  // t.x+8, queue.bottom()+8 .. t.bottom()-8   (>=300 at base_h=982)
}
// Layout gains:  pub cards: Cards
// All three are Rect::new(0,0,0,0) when the tray is closed.
```

Inside `cards.queue`, the existing chips (`+ files`, `IG on drop`, `clear`) sit
in the card's header row, then the transfer rows (`l.rows`, unchanged shape).
`cards.status` and `cards.console` are cards with a 16 px title bar each.

New painting API (called by `main.rs` after `Ui::draw`, so `Ui::draw`'s signature
does **not** change):

```rust
pub struct ConsoleView<'a> {
    pub lines: &'a [String],   // oldest first; already trimmed by console.rs
    pub input: &'a str,        // the line being typed
    pub cursor: usize,         // caret index into input, in CHARS (not bytes)
    pub prompt: &'a str,       // "$ " idle, "… " running  (drawn before input)
    pub scroll: usize,         // 0 = live tail, n = n lines scrolled back
    pub focus: bool,           // draw the caret only when true
}

pub fn draw_status(p: &mut Painter, f: &mut Fonts, r: Rect, pairs: &[(String, String)]);
pub fn draw_console(p: &mut Painter, f: &mut Fonts, r: Rect, v: &ConsoleView);
```

`draw_status` renders `pairs` as label/value rows (label `DIM`, value `FG`,
`text_fit_top` so a long `focus` package truncates with an ellipsis), and prints
`(no data yet)` when `pairs` is empty. `draw_console` renders, inside `r`: title
bar `CONSOLE`, the scrollback above the input row, the prompt + input + caret in
the bottom row, and a `▲ 12 more` marker when `scroll > 0`.

Hit-testing additions (pure geometry, no state):

```rust
impl Layout {
    pub fn console_input(&self) -> Rect;  // the input row: console card bottom - 26, inset 8
    pub fn console_lines(&self) -> Rect;  // the scrollback area above it
}
impl Ui {
    pub console_focus: bool;              // pub field, main.rs toggles it
    pub probe: bool;                      // pub field, main.rs toggles it
}
```

W-A also puts the new action in the rail: `RIGHT[7] = Action::Probe` (it replaces
the `Action::None` hole — keep array length 10), adds a `Action::Probe` arm to
`glyph()` (`"◎"`), **does not** add it to `GLYPH_ACTIONS` (there is no atlas icon
for it, and `icons.rs`'s coverage test would fail), and adds `Action::Probe =>
return None` to `icons::icon_name`.

New tests W-A must add: cards never overlap each other or the video; cards are
inside the tray; console card is at least 300 px tall at `base_h = 982`; the
queue card fits its chips + rows; `console_input` is inside `cards.console` and
clear of `console_lines`; existing `layout_matches_contract` numbers still hold
for the closed tray (604) and open tray (`604 + 4 + tray_w`); and the `◎` glyph
renders from DejaVuSans (assert `f.text_w("◎", 16, false) > 0` in a test, since
Probe is deliberately not in `GLYPH_ACTIONS` and would otherwise never be
exercised).

`Ui` already carries the two new public fields (`probe`, `console_focus`) and
`hover_label` already has its `Action::Probe` arm — both landed by the lead, do
not remove them.

## W-B: `console.rs`

```rust
pub const MAX_LINES: usize = 500;
pub const MAX_HISTORY: usize = 100;

pub struct Console { /* private */ }

impl Console {
    pub fn new() -> Self;

    // scrollback
    pub fn push(&mut self, line: impl Into<String>);   // evicts the oldest past MAX_LINES
    pub fn lines(&self) -> &[String];
    pub fn scroll(&mut self, delta_lines: i32);
    pub fn scroll_offset(&self) -> usize;
    pub fn is_live(&self) -> bool;                     // scroll_offset() == 0

    // the editable line
    pub fn input(&self) -> &str;
    pub fn cursor(&self) -> usize;                     // in chars
    pub fn insert(&mut self, c: char);
    pub fn backspace(&mut self);
    pub fn delete(&mut self);
    pub fn left(&mut self);
    pub fn right(&mut self);
    pub fn home(&mut self);
    pub fn end(&mut self);

    // history: Up/Down recall submitted commands, editing a recalled line keeps it
    pub fn history_prev(&mut self);
    pub fn history_next(&mut self);

    // Enter: takes the line, pushes it to history (no duplicates adjacent), clears input
    pub fn submit(&mut self) -> Option<String>;
    pub fn set_running(&mut self, running: bool);
    pub fn prompt(&self) -> &'static str;              // "$ " | "… "
    pub fn is_running(&self) -> bool;
}
```

Required tests: multibyte-safe `insert`/`backspace`/`delete`/`cursor` (e.g.
`"héllo"`, `"🖥"` — cursor is char-indexed and never panics on a boundary);
`MAX_LINES` eviction; history wrap-around and adjacent-duplicate suppression;
`submit` on an empty/whitespace line returns `None`; scroll clamps at both ends
and resets to live on `push` while live; `scroll` while scrolled back does not
yank the view.

## W-B: `status.rs`

Pure parsers (no I/O) + one polling helper. `poll` must never panic and must
degrade to `None` fields on any error.

```rust
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub battery_pct: Option<u8>,
    pub temp_c: Option<f32>,
    pub user: Option<String>,      // "10 Pi" | "0 Owner" | "10"
    pub focus: Option<String>,     // short app/activity, trimmed
    pub screen: Option<String>,    // "on" | "off"
    pub storage: Option<String>,   // "41G free"
    pub uptime: Option<String>,    // "3d 4h"
}

pub fn parse_battery(dumpsys_battery: &str) -> (Option<u8>, Option<f32>);  // level, temperature/10
pub fn parse_focus(dumpsys_window: &str) -> Option<String>;               // mCurrentFocus/mFocusedApp
pub fn parse_users(pm_list_users: &str, current: &str) -> Option<String>; // "10 Pi"
pub fn parse_screen(dumpsys_power: &str) -> Option<String>;
pub fn parse_storage(df_output: &str) -> Option<String>;                  // free on /data
pub fn parse_uptime(uptime_output: &str) -> Option<String>;

pub fn poll(cfg: &crate::transfer::Cfg) -> Status;   // worker thread only
impl Status { pub fn pairs(&self) -> Vec<(String, String)>; }
```

Use these exact adb reads inside `poll` (one `adb -s <serial> shell …` each, via
`transfer::shell`):

```
dumpsys battery | grep -E 'level|temperature'
dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'
pm list users           + am get-current-user
dumpsys power | grep -E 'mWakefulness=|Display Power'
df /data | tail -1
uptime
```

`pairs()` returns dock-ready rows, in this order, omitting unknown values:
`("battery", "78%  32.4C")`, `("user", "10 Pi")`, `("screen", "on")`,
`("focus", "com.instagram.android")`, `("storage", "41G free")`, `("uptime", "3d 4h")`.

Fixture tests (real output shapes, keep them in the file):

```
  level: 78
  temperature: 324
```
```
  mCurrentFocus=Window{8f2c1e u0 com.instagram.android/com.instagram.android.activity.MainTabActivity}
  mFocusedApp=ActivityRecord{7e1 u0 com.instagram.android/.activity.MainTabActivity t42}
```
```
Users:
	UserInfo{0:Owner:c13} running
	UserInfo{10:Pi:410} running
```
```
Filesystem      1K-blocks     Used Available Use% Mounted on
/dev/block/dm-42 110321664 70321152  40000512  64% /data
```
plus: garbage input -> `None`, never a panic; battery temp `324` -> `32.4`;
focus on a system window (`StatusBar`) still returns the package.

## W-C: `probe.rs` + additive `x11.rs`

The mirror is a **child X window**, so `main.rs` never sees clicks that land on
it. Probe mode therefore takes a **pointer grab** for as long as it is armed.

```rust
// x11.rs  (additive; do not change existing functions)
impl X {
    /// XGrabPointer(grab_win = win, owner_events = false, confine_to = None,
    /// pointer mode Async). While the grab is active EVERY pointer event of the
    /// session goes to `win`, including over the reparented mirror child — that
    /// is the whole point. Confinement is deliberately NOT used: XGrabPointer
    /// confines to a *window*, not a rect, and main.rs already decides what a
    /// click means from its coordinates. Returns false when the server refuses
    /// (check the cookie; log `eprintln!("probe: grab refused")`).
    pub fn grab_pointer(&self, win: Window) -> bool;
    pub fn ungrab_pointer(&self);
    /// set_input_focus(win, RevertToPointerRoot, CURRENT_TIME), checked.
    pub fn focus(&self, win: Window) -> bool;
    pub fn grab_keyboard(&self, win: Window) -> bool;
    pub fn ungrab_keyboard(&self);
    /// Decode one key event into a console character. Handles shift for
    /// printable ASCII, Return -> '\n', BackSpace -> '\u{8}', Tab -> '\t',
    /// Escape -> '\u{1b}', printable ASCII and Latin-1 accents; None otherwise.
    pub fn key_char(&self, keycode: u8, state: u16) -> Option<char>;
    pub fn key_name(&self, keycode: u8, state: u16) -> Option<&'static str>; // "Left","Right","Home","End","Up","Down","Delete"
}
```

`X.conn` is public (`RustConnection`), so all of these are `self.conn.<request>…
.check()`. Probe semantics the lead implements on top: arming grabs the pointer
and ungrab happens on disarm; while armed the mirror is a coordinate picker and
the phone is not touchable, which the rail button + status text must make
obvious.

```rust
// probe.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tap { pub x: i32, pub y: i32 }

/// Video-rect pixel -> device pixel. `video` is window-relative, the pointer
/// coords come in root/window relative the same way. None when the point is
/// outside the video rect or the device size is unknown.
pub fn device_of(video: crate::types::Rect, dev_w: i32, dev_h: i32, px: i32, py: i32) -> Option<Tap>;

/// One recipe step, newline-free, trailing comma included:
///     {"tap":{"x":700,"y":1400}},
pub fn recipe_line(t: &Tap) -> String;

/// `wm size` output -> (1440, 2960). Handles "Override size:" lines.
pub fn parse_wm_size(s: &str) -> Option<(i32, i32)>;
```

Required tests: centre/border mapping (`video` 472x970, device 1440x2960 ->
corners map to 0/1439 and 0/2959, centre maps to ~720/1480), outside -> `None`,
unknown size -> `None`, `recipe_line` exact string, `parse_wm_size` for both
`Physical size:` and `Override size:` shapes, and `key_char` mapping for a
handful of keycodes (a-z, 0-9, shift+a, Return, BackSpace) if `x11.rs` can do it
without a live X server — otherwise cover the keysym->char helper only.

The grab itself cannot be unit-tested headlessly; make `grab_pointer` log
`eprintln!("probe: grab refused")` on failure so the lead can see it in
`/tmp/nox-rs.log`.

## Report format (every worker)

1. Files touched, with a one-line summary each.
2. Public API actually delivered vs the contract above; any deviation spelled out.
3. Test names added, and the exact verify command output tail.
4. Anything the lead must wire in `main.rs` that is not obvious from the contract.
5. Known gaps / things you deliberately did not do.

## Status: implemented and verified (2026-10-21)

All three slices landed (swarm run `2026-10-21T03-59-11-stzz9`, 3/3 tasks) and
`main.rs` is wired against the frozen API. Verified live on the Pixel 3 XL:

- dock permanent at 968x982 (`604 + 4 + 360`), STATUS populated
  (`100% 29.7C`, user `10 Pi`, `screen on`, focus, uptime),
- console: click card -> type `getprop ro.product.model` -> Enter ->
  `Pixel 3 XL` in the scrollback; history repeats on Up,
- probe: armed with ◎, two mirror clicks logged
  `{"tap":{"x":715,"y":1509}},` and `{"tap":{"x":1326,"y":1869}},` with the phone
  untouched; the pointer grab is released on the second ◎ click.

`cargo build --release` and `cargo test --release` (65 tests) are green.
