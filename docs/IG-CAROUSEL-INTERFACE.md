# IG carousel uploader — frozen interface (swarm split)

Feature: take a finished carousel (1–10 PNG/JPEG slides + the caption that was
written for it), stage it on the phone, and post it to Instagram — from the
**`nox-ig` CLI** (the path pi drives) or from a **pop-out panel** in the chrome.

Two hard requirements from the user:

1. the caption travels *with* the slides (one bundle = slides + caption), and
2. the whole feature must be **shippable separately**.

So it lives in its own crate, `crates/nox-ig-carousel` (std only, no deps), with
its own binary, and the chrome opts in through a cargo feature
(`ig-carousel`, on by default; `--no-default-features` removes it entirely).

**Integration doc:** `docs/IG-CAROUSEL.md` (usage). **This file** is the contract
between workers; the lead owns `plan.rs`, `lib.rs`, `Cargo.toml`, `main.rs`,
`ui.rs`, `types.rs` and the wiring. Read `docs/DOCK-INTERFACE.md` first: same
rules apply (disjoint files, frozen API, headless tests only).

## Rules for every worker

- `cargo build --release && cargo test --release` must stay green.
- `crates/nox-ig-carousel` must stay **dependency free**. `Cargo.toml` there has
  an empty `[dependencies]`; do not add to it. No `serde`, no `image`, no
  `regex`, no `xml`.
- **Never touch `src/main.rs`, `src/types.rs`, `src/lib.rs`, `src/ui.rs`,
  `Cargo.toml` (root or crate), or `crates/nox-ig-carousel/src/plan.rs` /
  `lib.rs`** unless the lead says so. If you need a change there, say it in the
  report.
- Do **not** run anything that writes to the phone. The current session is
  Android user **10 (Pi)**; Instagram and its gallery are user **0**, and this
  session must not touch user 0's MediaStore. Every test here is offline
  (`FakeDevice`, temp dirs, string fixtures). `adb shell` reads are allowed;
  `push`, `content delete`, share intents and `am switch-user 0` are not.
- Never start/kill the running `nox-rs` or `scrcpy` (`/tmp/nox.pid`).
- Do not fork/exec from the UI thread. Anything device-shaped belongs behind
  `Device` and runs on a worker thread in `main.rs`.
- Errors are `Result<_, String>`, messages lower-case, actionable, and they name
  the file or node they are about.

## Bundle on disk

```
~/Pictures/ig-carousels/demo-piece/          <- one directory per post
  slides/slide-1.png                           <- 1..=10; natural sort
  slides/slide-2.png
  slides/slide-3.png
  caption.txt                                  <- or caption.md / COPY.md / post.conf
  post.conf                                    <- optional metadata
  .nox-posted                                  <- written ONLY after "Post shared"
  .confirm                                     <- opt-in auto-share for this bundle
```

Rules:

- Slides: `slides/` when it exists, else the bundle root. Only `png|jpg|jpeg|webp`
  (by extension), natural-sorted (`slide-2` before `slide-10`).
- Caption precedence: `caption.txt` → `caption.md` → `post.conf` `caption=` →
  `COPY.md` (the section under the first heading containing "caption").
- `post.conf` is `key = value`, `#` comments, blank lines ignored. Keys:
  `user` (optional: absent = stay on the phone's current profile), `app`
(`instagram`|`chooser`), `mime`, `first_comment`, `alt`
  (repeatable, slide order), `caption`. Unknown keys ignored.
- `.nox-posted` is **one `key=value` per line**, written by `post.rs`:
  `bundle=…`, `posted=<unix ts>`, `slides=N`, `caption_sha=<8 hex>`,
  `run=<run id>`. A bundle that has it refuses to post again without `--force`.
- `.confirm` is an empty marker file (or one line of text): the second,
  per-bundle signal that auto-share is allowed. Presence must be renewed by the
  human for each post.

## Frozen crate API

Signatures exist as stubs at `crates/nox-ig-carousel/src/*.rs`; replace the
bodies, keep the names, the parameter types and the return types.

`plan.rs` (lead-owned, already implemented — do not edit):

```rust
pub const MAX_SLIDES: usize = 10;
pub const MAX_CAPTION_CHARS: usize = 2200;
pub const MAX_HASHTAGS: usize = 30;
pub const ASPECT_LO: f64 = 0.79;   // 4:5 with slack
pub const ASPECT_HI: f64 = 1.92;   // 1.91:1 with slack
pub const TARGET_ASPECT: f64 = 0.8;

pub enum Level { Warn, Error }
pub struct Issue { pub level: Level, pub msg: String }
pub struct Slide { pub path: String, pub name: String, pub w: u32, pub h: u32 }
pub struct Meta  { pub user, app, mime, first_comment: Option<String>, alt: Vec<String> }
pub struct Bundle { dir, id, slides: Vec<Slide>, caption, caption_source, meta, issues }
pub struct Plan   { bundle, user, app, mime, caption, hashtags, first_comment }
impl Plan { slides(), id(), dir(), caption_chars(), posted_marker(), is_posted(),
            marker_contents(ts, run) }
pub fn validate(&Bundle) -> Vec<Issue>;
pub fn plan(Bundle, user: Option<&str>) -> Result<Plan, Vec<Issue>>;
pub fn posted_marker_for(&str) -> PathBuf;  pub fn is_posted_dir(&str) -> bool;
pub fn read_marker(&str) -> Vec<(String, String)>;  pub fn short_sha(&str) -> String;
```

`imageinfo.rs` (W1) — header sniffing only, never a full decode:

```rust
pub enum ImageKind { Png, Jpeg, Webp, Gif, Unknown }
pub fn sniff(bytes: &[u8]) -> Option<(ImageKind, u32, u32)>;
pub fn dimensions(path: &str) -> Result<(u32, u32), String>;
pub fn kind(path: &str) -> ImageKind;
pub fn is_image_path(path: &str) -> bool;  // png|jpg|jpeg|webp
```

PNG: `\x89PNG\r\n\x1a\n`, then IHDR (`w`/`h` big-endian u32 at offsets 16/20).
JPEG: walk `FFxx` markers, skip standalone/filler, stop at `SOF0..SOF3`,
`SOF5..SOF7`, `SOF9..SOF11`, `SOF13..SOF15`, height at `+5`, width at `+7`
(2 bytes each, big-endian); an `SOS`/`EOI` before any `SOF` is an error. WebP:
`RIFF....WEBP` + `VP8 ` / `VP8L` / `VP8X` (VP8X: 24-bit le minus-one at +24).
Cap the reads (first 64 KiB is plenty).

`caption.rs` (W2):

```rust
pub fn read_caption(dir: &str) -> Result<(String, String), String>;  // (caption, source)
pub fn from_copy_md(md: &str) -> Option<String>;
pub fn clean(s: &str) -> String;
pub fn hashtags(s: &str) -> Vec<String>;   // lowercased, deduped, first-seen order
pub fn adb_quote(line: &str) -> String;    // '…' with '\'' escapes
pub fn type_lines(caption: &str) -> Vec<String>;  // one escaped `input text` payload per line
pub fn char_len(s: &str) -> usize;
```

`type_lines` rules: split on `\n`, drop a trailing empty line, keep interior
blank lines as empty payloads, replace spaces with `%s`, tabs with `\t`, and run
the result through `adb_quote`. Nothing in a caption may be able to close a quote
or start a second shell command (`$(…)`, backticks, `;`, `&&`, newlines all stay
inside the quotes).

`manifest.rs` (W1):

```rust
pub fn default_root() -> PathBuf;            // NOX_IG_ROOT, else ~/Pictures/ig-carousels
pub fn load(dir: &str) -> Result<Bundle, String>;
pub fn discover(root: &str) -> Vec<Bundle>;  // sorted by id, missing root -> vec![]
pub fn slide_files(dir: &str) -> Vec<PathBuf>;
pub fn bundle_id(dir: &str) -> String;
pub fn natural_cmp(a: &str, b: &str) -> Ordering;
pub fn read_meta(dir: &str) -> Meta;
pub fn bundle_dir(root: &str, id: &str) -> PathBuf;
```

`load()` fills slides (via `imageinfo::dimensions`, `w=0,h=0` on failure), the
caption (via `caption::read_caption`; a missing caption is an empty string plus
an issue), `meta`, then calls `plan::validate` and stores the result in
`issues`. Only an unreadable/missing directory is `Err`.

`device.rs` + `uitree.rs` (W3): trait as stubbed, `Call`, `AdbDevice`,
`DryRunDevice`, `FakeDevice` (+ `calls/pushes/typed/taps` accessors). `FakeDevice`
must not sleep: override `settle` to record `Call::Settle(ms)` and return.
`dump_ui` pops the queue; when empty it repeats the last dump, and returns an
`Err` when the queue only ever held errors.

`uitree` matching rules: case-insensitive; prefer an exact match over a
substring match; skip nodes with empty bounds; `find_id` matches a suffix (ids
arrive as `com.instagram.android:id/foo`); `caption_field` prefers an
`android.widget.EditText` with non-empty bounds, then `CAPTION_FIELD`
desc/text; `is_posted_screen` looks for `POSTED` text/desc.

`post.rs` (W4):

```rust
pub struct Timeouts { composer_ms, posted_ms, step_ms, poll_ms }  // Default given
pub struct Options { user, allow_switch: bool, app, mime, auto_share, approve, first_comment,
                     force, evidence: Option<String>, timeouts }
pub enum Phase { Start, EnsureUser, Push, Share, Composer, Caption, Confirm, Post, Assert, Done }
pub struct Progress { phase, line }
pub struct Outcome { uris: Vec<String>, posted, waiting_for_human, evidence,
                     first_comment_skipped }
pub fn run<D: Device, F: FnMut(Progress)>(dev: &D, plan: &Plan, opt: &Options, log: F)
        -> Result<Outcome, String>;
pub fn watch_posted<D: Device>(dev: &D, plan: &Plan, timeout_ms: u64, poll_ms: u64)
        -> Result<bool, String>;
```

`run()` order (assert it with `FakeDevice::calls()`):

1. marker guard — `plan.is_posted() && !opt.force` is an `Err` naming the marker;
2. `auto_share && !approve` is an `Err`; `auto_share && !.confirm` is an `Err`;
3. resolve the Android user: `opt.user` (or the bundle's `user`) if named,
   else `current_user()`; a named user that is not the current one is a
   **refusal** unless `Options.allow_switch` (CLI `--user`, panel `SWITCH`,
   `NOX_IG_USER`) — no implicit profile switching, ever;
4. `push()` each slide **in plan order**, collect the uris; any failure stops
   before the share intent (a partial push must never open the composer);
5. `share_multi(uris, mime, app, user)`;
6. poll `dump_ui` up to `composer_ms` for a composer: any of `NEXT`, `SHARE` or
   a caption field; then tap `NEXT` once when present (crop/filter screen) and
   poll again;
7. tap the caption field, then `type_text` every `caption::type_lines` payload,
   `press(66)` between lines (no trailing newline). Compose the caption with the
   first comment *separate* — never merge it into the caption;
8. `Confirm`: log "composer ready - tap Share on the phone". With
   `auto_share`, tap `SHARE` then poll `posted_ms` for `is_posted_screen`;
   on success write the marker (`Plan::marker_contents`) and set `posted`.
   Without it, return `waiting_for_human = true` and no marker;
9. `first_comment` (only after `posted`): tap the comment field, type it, press
   Enter, best effort — a failure sets `first_comment_skipped`, never fails the
   run;
10. evidence: create `<evidence>/<id>-<run>/` (default under
    `~/Pictures/pixel-shots/ig/`), write `plan.txt` (slides, sizes, caption
    length, user, app) and `progress.log` (every line). Screenshots are
    best-effort: failures are logged, not returned.

Every `Err` must say which phase failed and what the screen looked like (e.g.
"composer: no caption field or Share button after 20s (foreground:
com.instagram.android/.MainTabActivity)").

`import.rs` (W5): copy `<src>/slides/*` (else `<src>/*.png`) into
`<root>/<slug>/slides/`, caption from `--caption-file` or the project's own
caption, `slugify` = same rules as `bundle_id`, idempotent (same slug replaces
slides, keeps `.nox-posted`), returns `manifest::load` of the result.

`bin/nox-ig.rs` (W5): the CLI as documented in its header comment. Hand-rolled
argument parsing, no clap. `list` prints one line per bundle
(`id  N slides  ok|ERR  caption chars  issues`), `--json` prints a compact JSON
array by hand (escape `"`/`\`/newlines; no serde). `validate` exit 1 on any
`Error`. `stage` = push + open composer, stop before Share. `post` = `stage` +
caption. `--dry-run` uses `DryRunDevice` and prints the commands. `watch` waits
for the success screen after a human tap and writes the marker. Exit codes: 0
ok, 1 failure, 2 usage.

## Chrome side (lead + W6)

- `Action::IgPost` in the right rail (`RIGHT` 10 → 11 entries,
  `GLYPH_ACTIONS` 18 → 19, glyph `▦`, tooltip "Instagram carousel"), gated by
  the `ig-carousel` feature at the `act()` arm.
- `src/igpost.rs` (W6): the pop-out panel, same shape as `src/settings.rs` —
  `fixed_size()`, a private `layout()`, `hit() -> IAct`, `hover_at()`, `draw()`.
  No I/O, no `Command`, no crate dependency: it draws `Row` values the lead
  feeds it (`id`, `slides`, `caption_chars`, `ok`, `issues`, `posted`).
  - list of bundles (id, slide count, ok/posted/error badge), selection,
    caption preview wrapped to the detail pane, issue lines, last 6 log lines,
    buttons: `refresh`, `stage`, `post`, `close`.
  - 640x600 toplevel, colours from `crate::ui` (`CARD_BG`, `FG`, `DIM`, `ACC`,
    `OK`, `WARN`), text through `ui::text_top`/`ascii` helpers.
  - tests: every button inside the window and non-overlapping; list rows inside
    their pane; a 2000-character caption never draws past the pane; `hit()`
    round-trips for each button; empty list draws an empty-state line.
- `src/bin/ui-shot.rs` (W6): `--ig [DIR]` renders the panel through the real
  painter into a PNG (headless, no X), same pattern as `--settings`.

## What "done" means

- `cargo test --release` green for the whole workspace, including new unit tests
  in every module above (the crate's own `cargo test -p nox-ig-carousel` too).
- `cargo build --release` and `cargo build --release --no-default-features` both
  green (the second proves the feature is really separable).
- `cargo run -p nox-ig-carousel --bin nox-ig -- inspect /media/user/vault/projects/carousel-demo-piece`
  prints its 3 slides + caption and exits 0 (read-only).
- `nox-ig stage <bundle> --dry-run` prints the adb commands and touches nothing.
- `ui-shot --ig` writes a PNG that shows the bundle list.

## Status: implemented

Landed in one pass, three parallel workers per round:

- `plan.rs`, `imageinfo.rs`, `manifest.rs`, `caption.rs`, `device.rs`,
  `uitree.rs` — round 1.
- `post.rs`, `import.rs` + `bin/nox-ig.rs`, `src/igpost.rs` + `ui-shot --ig` —
  round 2.
- `Cargo.toml` (workspace + feature), `src/lib.rs`, `src/types.rs`,
  `src/ui.rs` (rail + glyph + tooltip), `src/icons.rs` (`icon_name`),
  `src/main.rs` (window, event routing, worker channel) — the lead.

Deliberate deviations from the text above, all on the safe side:

- `Action::IgPost` stays **out** of `GLYPH_ACTIONS`: it has no atlas icon, and
  that array doubles as the atlas-coverage list. It has its own
  `carousel_button_sits_next_to_settings` test instead, which also proves
  DejaVuSans has `▦`.
- The panel opens in dry-run, and its POST maps to `post --auto-share --yes`;
  the engine's `.confirm` requirement is unchanged, so the panel is still two
  signals away from a real publish.
- The chrome loads and validates the bundle on the worker thread (not the UI
  thread), so a slow disk or a bad bundle cannot stall a frame.
- **No implicit Android user switch.** `Plan.user` defaults to `""` (= "the
  profile the phone is on"), and a named user that differs from the current one
  is a refusal unless the caller allows it (`Options.allow_switch`, set only by
  CLI `--user`, the panel's `SWITCH` toggle, or `NOX_IG_USER`). Added after a
  live run bounced the phone from user 10 to user 0 on its own; `Outcome.user`
  and the evidence `plan.txt` now record the *resolved* user, not the request.

Verified: `cargo test --release --workspace` (76 + 14 + 80 tests green),
`cargo build --release`, `cargo build --release --no-default-features`,
`nox-ig inspect` on the demo bundle, `nox-ig stage --dry-run`,
`ui-shot --ig` → `assets/ig-panel.png`.
