# Instagram carousels

Stage a multi-slide carousel plus its caption on the phone and post it with a
thumb, without hand-copying anything. Two ways in: the `nox-ig` CLI, and the
**Carousel** pop-out panel in the chrome.

The feature ships separately from the mirror:

```toml
# Cargo.toml (the workspace root)
[features]
default = ["ig-carousel"]
ig-carousel = ["dep:nox-ig-carousel"]
```

```sh
cargo build --release                            # chrome + panel + nox-ig
cargo build --release -p nox-ig-carousel --bins  # just the CLI
# the mirror-only build compiles the SAME target/release/nox-rs, so run it
# last (or use --target-dir) and rebuild the normal one afterwards:
cargo build --release --no-default-features      # the mirror only, no panel
```

The engine is `crates/nox-ig-carousel`, a workspace member with **zero
dependencies** (std only). The chrome is a consumer: it never talks to adb
itself, it hands a bundle directory to the engine on a worker thread.

## A bundle

One directory per carousel, anywhere on disk:

```
~/Pictures/ig-carousels/demo-piece/
  slides/
    slide-1.png        1080x1350
    slide-2.png        1080x1350
    slide-3.png        1080x1350
  COPY.md              the caption lives in a "## Caption" section
  post.conf            optional: user / app / first_comment
  .confirm             the second yes a live post needs (see below)
  .nox-posted          written by the tool, never by you
```

- Slides are read in natural order (`slide-2` before `slide-10`) from
  `slides/`, or from the bundle root when there is no `slides/` dir.
  `png`, `jpg`, `jpeg` and `webp` are accepted; 2 to 10 slides.
- The caption comes from the first of `caption.txt`, `caption.md`,
  `post.conf` (key `caption`), `COPY.md` (its `## Caption` section). 2200
  characters, 30 hashtags, Windows line endings and smart quotes are cleaned.
- `post.conf` is optional and strictly parsed:

  ```ini
  user = 0
  app = instagram
  first_comment = tags
  ```

Rule of thumb: **if `nox-ig validate` says `ok`, the bundle can be posted.**

## CLI

```sh
nox-ig list [--root DIR] [--json]      # every bundle, one line each
nox-ig inspect DIR                     # slides, sizes, caption, issues, marker
nox-ig validate DIR                    # exit 1 when anything blocks a post
nox-ig import SRC [--slug S] [--caption-file F]   # adopt a rendered carousel
nox-ig stage DIR [--dry-run]           # push + open the composer, STOP before Share
nox-ig post DIR [--dry-run] [--auto-share --yes] [--first-comment]
nox-ig watch DIR [--timeout MS]        # wait for "Post shared", then mark it
```

`stage` is the safe default: it pushes the slides in order, opens Instagram's
carousel composer, types the caption (newlines as `KEYCODE_ENTER`, spaces as
`%s`), and stops. You look at the phone and tap Share yourself.

`post --auto-share` taps Share for you, and only when **both** switches are on:
`--yes` on the command line *and* a `.confirm` file in the bundle directory.
Two independent signals, because a wrong tap publishes to a real audience.

Evidence for every run goes to `~/Pictures/pixel-shots/ig/<id>-<timestamp>/`:
`plan.txt` (slides, order, caption hash), `progress.log`, `confirm.png` at the
composer, `failure.png` on any error.

`--dry-run` swaps the device for one that only prints the adb lines it would
have run. Nothing reaches the phone.

## The panel

`Action::IgPost` (glyph `▦`, under Settings in the right rail) opens a 640x600
toplevel placed to the left of the settings panel:

```
INSTAGRAM CAROUSEL                              refresh  x
watch ~/Pictures/ig-carousels
composer is filled, tap Share on the phone
┌ demo-piece   3 slides - 1045 chars    ok ┐  /…/ig-carousels/demo-piece
│ demo-lookbook 5 slides - 812 chars  posted│  5 slides - 812 caption chars
└ draft-wip      2 slides - 40 chars     ERR ┘  <wrapped caption preview>
                                              - error: slide-2.png is 1242x2208 …
LOG
 [push] push: 1/3 slide-1.png
 [confirm] composer ready - tap Share on the phone
idle - dry-run      DRY-RUN on   STAGE   POST   CLOSE
```

- **DRY-RUN is on when the panel opens.** STAGE and POST both run through the
  dry-run device until you turn the switch off, so a first look can never
  post. With it off, POST is drawn in warning red.
- STAGE = the CLI's `stage`. POST = the CLI's `post --auto-share --yes`, so it
  still needs the bundle's `.confirm` file; the panel says so when it is
  missing.
- The panel rescans on open and when a job finishes (a post writes
  `.nox-posted`, so the badge turns `posted`).
- The UI thread does no I/O for a job: it copies the row's directory into a
  worker thread and drains progress lines from a channel. Nothing in the
  panel can block a frame.

`NOX_IG_ROOT` points the panel at another watch directory; `NOX_IG_OPEN=1`
starts with it open (used by the headless screenshots); `NOX_IG_USER`
overrides the Android user for one run *and* permits the switch.

The panel has two switches, both off when it opens:

| button | off (default) | on |
| --- | --- | --- |
| `DRY-RUN` | real adb calls | nothing reaches the phone |
| `SWITCH` | stay in the profile the phone is on | may `am switch-user` to the bundle's user |

## Android users

Instagram usually lives on **user 0**, while the mirror often runs on a second
profile (`user 10`). The tool does **not** switch profiles on its own: a bundle
that names `user = 0` while the phone is on `10` stops with

```
user: this bundle targets Android user 0, but the phone is on user 10;
pass --user 0 (CLI) or NOX_IG_USER=0 (panel) to switch on purpose
```

An empty `user` (the default) means "whatever profile the phone is already on",
and the run logs `user: staying on user 10`. Pushes, the share intent and the
evidence `plan.txt` all use that resolved user.

## Safety rails

- `.nox-posted` is written **only** after the "Post shared" screen is seen, and
  a bundle that has one is refused (`--force` re-arms it, for a post that never
  actually published).
- `stage` never taps Share. `--auto-share` needs `--yes` *and* `.confirm`.
- Every step is idempotent except the Share tap, which happens at most once per
  run; on a timeout the tool reports and leaves the phone alone rather than
  tapping again.
- The mirror keeps running: the panel is a separate toplevel, the engine uses
  its own adb calls, and no step touches `scrcpy`.
- Switching the foreground Android user is opt-in twice over: `--user` on the
  CLI, `SWITCH on` in the panel (or `NOX_IG_USER`). Without one of those the
  run refuses rather than bouncing somebody's live profile.

## Screenshot

`ui-shot --ig [DIR]` renders the panel headlessly through the same painter:

```sh
./target/release/ui-shot --ig ~/Pictures/ig-carousels
# ig=… size=640x600 rows=3 out=assets/ig-panel.png
```

Without a directory (or with an empty one) it paints three demo rows, so the
screenshot is never blank.

## Where it lives

| path | what |
| --- | --- |
| `crates/nox-ig-carousel/src/plan.rs` | bundle rules, the `Plan` type, posted marker |
| `crates/nox-ig-carousel/src/manifest.rs` | discovering bundles, caption precedence |
| `crates/nox-ig-carousel/src/imageinfo.rs` | PNG/JPEG/WebP header sniffing (no decoder) |
| `crates/nox-ig-carousel/src/caption.rs` | caption cleaning + `input text` escaping |
| `crates/nox-ig-carousel/src/device.rs` | `Device` trait, `AdbDevice`, `DryRunDevice`, `FakeDevice` |
| `crates/nox-ig-carousel/src/uitree.rs` | `uiautomator dump` → nodes → bounds |
| `crates/nox-ig-carousel/src/post.rs` | the publish state machine |
| `crates/nox-ig-carousel/src/import.rs` | adopting a rendered carousel |
| `crates/nox-ig-carousel/src/bin/nox-ig.rs` | the CLI |
| `src/igpost.rs` | the panel: layout, hit-testing, drawing |
| `docs/IG-CAROUSEL-INTERFACE.md` | the frozen contract these were built against |
