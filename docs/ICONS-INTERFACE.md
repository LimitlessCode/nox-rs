# Icon packs + the pop-out settings panel — frozen interface

Everything below is agreed before the parallel work starts. `main.rs` and
`x11.rs` stay with the lead; the two workers own the files listed for them.

## Already done (lead, on disk)

| path | what |
| --- | --- |
| `assets/icons/packs.tsv` | pack registry: id, label, licence, url template, stroke `weight`, `scale` |
| `assets/icons/manifest.tsv` | canonical name -> (pack, upstream file) for all 72 icons |
| `assets/icons/<pack>/*.svg` + `LICENSE` | vendored icons (lucide, feather, material, phosphor) |
| `assets/icons/SOURCES.txt` | provenance: sha256 + url of every vendored file |
| `assets/icons.bin` | 155232 bytes: 216 alpha masks, one byte per pixel |
| `assets/icons-preview.png` | contact sheet (raw atlas, white on dark) |
| `src/icons_gen.rs` | `@generated` data + 2 generated tests |
| `tools/fetch-icons.sh` | re-vendor (`--force` to refetch) |
| `tools/icons-gen.py` | regenerate atlas + table + sheet (`--check` = drift gate) |
| `src/types.rs` | `Action::Settings` added |

`src/icons_gen.rs` exports (do not edit, do not duplicate):

```rust
pub const PACKS: &[&str];                       // ["lucide","feather","material","phosphor"]
pub const LABELS: &[(&str, &str)];              // ("lucide","Lucide") ...
pub const LICENSES: &[(&str, &str)];            // ("lucide","ISC") ...
pub const SIZES: &[u16];                        // [34, 26, 18]
pub const CANON: &[&str];                       // 18 canonical icon names
pub const DEFAULT_PACK: &str;                   // "lucide"
pub const ATLAS: &[u8];                         // include_bytes!("../assets/icons.bin")
pub const ATLAS_SHA: &str;
pub const ATLAS_LEN: usize;
pub const SHEET: &[(&str, &str, u16, usize, usize)];  // canon, pack, px, offset, len
```

## W1 owns: `src/icons.rs` (new), `src/render.rs`, `src/ui.rs`

### `src/icons.rs` — the lookup layer

```rust
pub struct Mask { pub w: u16, pub h: u16, pub alpha: &'static [u8] }  // w*h bytes

pub fn packs() -> &'static [&'static str];                 // icons_gen::PACKS
pub fn pack_labels() -> &'static [(&'static str, &'static str)];
pub fn pack_license(pack: &str) -> &'static str;           // "" if unknown
pub fn has_pack(pack: &str) -> bool;
pub fn default_pack() -> &'static str;                     // icons_gen::DEFAULT_PACK
pub fn lookup(canon: &str, pack: &str, px: u16) -> Option<Mask>;   // exact size only, never scales
pub fn for_action(a: Action, pack: &str, px: u16) -> Option<Mask>;
pub fn icon_name(a: Action) -> Option<&'static str>;       // None for None/ShareRow/RemoveRow
pub const RAIL_PX: u16 = 26;   // rail buttons (46 px)
pub const ROW_PX: u16 = 18;    // tray rows / chips
pub const BIG_PX: u16 = 34;    // settings preview
```

Canonical names come from `assets/icons/manifest.tsv`; the mapping is
`Action::Power => "power"`, `VolUp => "vol-up"`, `VolDown => "vol-down"`,
`Mute => "vol-mute"`, `Home => "home"`, `Back => "back"`, `Recents => "recents"`,
`TypeInput => "type-input"`, `Rotate => "rotate"`, `ScreenOff => "screen-off"`,
`Mirror => "mirror"`, `Transfers => "transfers"`, `PickFiles => "pick-files"`,
`ArmIg => "arm-ig"`, `ClearDone => "clear-done"`, `Settings => "settings"`,
`DragStart => "drag"`, `Quit => "quit"`.

### `src/render.rs` — one new method

```rust
pub fn blit_alpha(&mut self, m: &Mask, x: i32, y: i32, tint: u32, a: u8);
```

Blends the mask over the framebuffer: `dst = mix(dst, tint, m.alpha * a / 255)`
using the **same rounding as `text()`'s glyph blend**, so icons and text
antialias identically. It must clip safely (an icon whose box leaves the
painter is clipped, never a panic) and must be a no-op where `alpha == 0`.

### `src/ui.rs`

* `Ui` gains `pub pack: String`; `Ui::new()` reads `NOX_ICONS` else
  `icons::default_pack()`, and a bad id falls back to the default.
* add `pub fn set_pack(&mut self, p: &str) -> bool` (false = unknown pack, no change).
* rails, chips and tray rows draw the pack icon when `icons::for_action(...)`
  returns one, **centred in the button exactly where `glyph()` is drawn today**
  (rail = `RAIL_PX`, rows/chips = `ROW_PX`), tinted like the glyph is now
  (`FG` when hovered, else the same colour that glyph uses). `glyph()` stays as
  the fallback for actions with no icon (and as the DejaVu-based safety net).
* `Action::Settings` gets **`RIGHT[6]`** — the first of the two `Action::None`
  spacers — and joins `GLYPH_ACTIONS` (now 18) between `ClearDone` and
  `DragStart`. `glyph(Action::Settings)` = `"⚙"` (U+2699, present in DejaVuSans),
  and `hover_label` gets `("Settings", hint about choosing the icon pack)`.
* tests: keep every existing test green, and add —
  1. every action in `GLYPH_ACTIONS` has an icon in **every** pack at `RAIL_PX`
     (walks `icons::packs()`; a missing icon fails);
  2. `lookup()` rejects an unknown pack / unknown name / a size that is not in
     `SIZES`, and returns a mask whose `w*h == alpha.len()`;
  3. switching `Ui::pack` changes the pixels the rail draws (two packs, same
     button, different framebuffer — catches "the pack is ignored");
  4. `Ui::set_pack` refuses an unknown id;
  5. `Action::Settings` is in `RIGHT`, `GLYPH_ACTIONS` and has a tooltip.

## W2 owns: `src/settings.rs` (new), `src/bin/ui-shot.rs`

### `src/settings.rs` — layout + draw + hit-test, no X, no adb

```rust
pub enum SAct { None, Pick(&'static str), Done }   // Pick carries the pack id

pub fn fixed_size() -> (i32, i32);                 // the toplevel is created exactly this big

pub struct Settings { pub open: bool, pub hover: Option<usize>, /* ... */ }

impl Settings {
    pub fn new() -> Self;
    pub fn draw(&mut self, p: &mut Painter, f: &mut Fonts, cur: &str);  // draws in 0,0..fixed_size
    pub fn hit(&self, x: i32, y: i32) -> SAct;      // click at window coords
    pub fn hover_at(&mut self, x: i32, y: i32) -> bool;  // true if the look changed
    pub fn close_btn(&self) -> Rect;
}
```

Panel content, fixed size **560 x 500**:

* title `SETTINGS`, and a close button (x) in the top-right corner → `SAct::Done`;
* section `ICON PACK`: one row per pack — label in `FG`, licence in `DIM`, and a
  tick/dot in `ACC` on the row of `cur`. Click → `SAct::Pick(id)`. Hover → the
  row highlights (`ui::HOVER`).
* section `PREVIEW`: every canonical icon of `cur` at `icons::BIG_PX` (34) laid
  out in a grid that fits the panel, with the canonical name under each at 9 px
  in `DIM`. Use `icons::for_action(action, cur, icons::BIG_PX)`; the preview
  must show the pack that is currently selected.
* footer: `cur` + licence, e.g. `lucide - ISC`, and `click a pack to try it`.
* tests: every pack row is hittable at its centre and returns that pack's id;
  `hit` outside every row = `SAct::None`; the close button returns `SAct::Done`;
  the preview covers all 18 canonical names of whatever `cur` is; nothing is
  drawn outside `fixed_size()`.

### `src/bin/ui-shot.rs`

Keep it working as it is (`--tip ACTION` etc.) and add:

* `--icons [PACK]` — render the pack's 18 icons at 34/26/18 through the **real
  painter** into one PNG (`assets/icons-app-<pack>.png` by default, `--out`
  overrides) with the canonical name under each, and print `icons=<pack> n=18
  sizes=34,26,18 out=<path>`. This is the contact sheet the human approves.
* `--settings [PACK]` — render the settings panel through the real painter at
  `settings::fixed_size()`, `--out` override, and print
  `settings=<pack> size=WxH rows=N out=<path>`.

## Invariants for both workers

* `cargo test --release` stays green, `cargo build --release` clean (no new deps).
* No new crates. No `Command::new` anywhere new. Nothing that blocks/fork/execs
  on the UI thread.
* Do not touch: `src/main.rs`, `src/types.rs`, `src/x11.rs`, `src/hypr.rs`,
  `src/icons_gen.rs`, `src/embed.rs`, `src/dnd.rs`, `src/transfer.rs`,
  `src/queue.rs`, `assets/`, `tools/`.
* The frozen signatures in `types.rs` / `x11.rs` / `render.rs` stay as they are;
  new methods are fine.
* Regenerating assets: `python3 tools/icons-gen.py` then
  `python3 tools/icons-gen.py --check` must print `IDENTICAL`.
