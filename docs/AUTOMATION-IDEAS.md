# nox-rs — GUI space + automation backlog

Session notes, 2026-10-20. Raw material, not a spec. Rewrite/tidy in Obsidian later.

## 0. Where we are right now

- `nox-rs` is running: PID file `/tmp/nox.pid`, log `/tmp/nox-rs.log`, mirror child pid `/tmp/nox-scrcpy.pid`.
- Device: `DEFAULTSERIAL` (Pixel 3 XL, Android 12, 1440x2960 @ 560dpi), currently foreground user **10 = "Pi"**; user **0 = "Owner"** is the Instagram profile (`com.instagram.android`, `com.instagram.barcelona`).
- scrcpy 5.0.1 at `~/.local/opt/scrcpy-linux-x86_64-v5.0.1/scrcpy`, launched from `App::scrcpy_argv()`, `--no-audio`, embedded as an X child of our toplevel.
- Window renamed this session: `Device: DEFAULTSERIAL - Running` (settings panel `Device: DEFAULTSERIAL - Settings`). Title must stay **static** — Hyprland float/noblur rules match on `title:^(…)$` and a rename drops the float.
- Mirror had been dead for 4 days (defunct scrcpy child after a compositor restart). Relaunch fixed it; nothing in the app noticed the decoder was gone.

**Layout facts** (`ui.rs`): window 604x982, video 472x970 at `(66,6)`, left rail 9 buttons, right rail 10 buttons (one `Action::None` gap at index 7), optional tray `+4 +300` = 908 wide. Constants: `PAD 6`, `STRIP 46`, `GAP 14`, `BTN 46`, `PITCH 50`, `TRAY_GAP 4`.
**Frozen asserts**: `ui.rs::tests::layout_matches_contract` pins 604 / 908 / video rect — changing either means touching the test on purpose.

**Primitives that already exist** (`transfer.rs`, all worker-safe):
`shell()`, `input()`, `tap()`, `swipe()`, `key()`, `text()`, `start()`, `screen_off()`, `current_user()`, `ensure_user()`, `push()`, `share_uri()`, plus helper bins `pixel-push|pull|share|mirror|panel|nox`.
`pixel-share` takes `--app instagram|chooser`, `--user ID`, `--uri content://…`, `--dry-run`. `Action::ArmIg` is the "IG on drop" chip.

---

## 1. GUI — using the right side

The tray exists but is empty most of the time. Make it a **permanent dock**, `tray_w` 300 → 360, three stacked cards:

| Card | Height | What |
|---|---|---|
| STATUS | ~110 | serial, battery %, °C, current user (0/10), screen on/off, foreground activity, uptime |
| QUEUE | rows x 34 | existing transfer rows, untouched |
| CONSOLE | rest | scrolling log: adb stdout/stderr, macro trace, last command + one-line input box |

- Drag the tray's left edge to resize; persist in `~/.config/pixel-nox/tray.conf` (same pattern as `icons.conf`).
- Fill the `Action::None` hole in `RIGHT` with a group separator + `Apps`, `Console`.
- `NOX_HEIGHT` 982 → workarea height (1120-1140 here): the 1440-wide mirror is currently downscaled ~30%, and this monitor has the space.
- Later: split-out `Console` into its own toplevel (same trick as the settings panel — the reparented video always stacks above our pixels, so nothing drawn into the chrome can cover the mirror).

---

## 2. Automation substrate (shared by every domain)

These are the features everything else builds on. Order matters.

1. **Coordinate probe** — click the video, get device-space x/y (video rect → `wm size`), Ctrl-click appends `tap(x,y)` to the console as a copyable line.
2. **Shell console + history** — input box on the CONSOLE card, ↑ history, streamed output. `transfer::shell()` already there. Prototype ground for every feature below.
3. **Selector layer** (`uiautomator dump` → node tree) — find by `resource-id` → `text` → `content-desc` → coordinate fallback, then tap the centre. Turns brittle macros into `click("Post")`. ~300 ms per dump, fine on a worker. **Single biggest reliability win.**
4. **Recipe DSL** — steps as versioned JSON (`~/.config/pixel-nox/recipes/*.json`):

   ```json
   {"v":1,"name":"ig-carousel","params":{"files":"glob","caption":"path"},
    "steps":[{"launch":{"pkg":"com.instagram.android","user":0}},
             {"wait":{"activity":"com.instagram.android/.activity.MainTabActivity","ms":15000}},
             {"tap":{"byId":"com.instagram.android:id/…"}},
             {"type":{"text":"{caption}"}, "jitterMs":[120,400]},
             {"assert":{"text":"Post shared"}}]}
   ```

   Verbs: `launch | kill | tap | longpress | swipe | type | key | wait | assert | screenshot | shell | sleep | foreach`. Version field because we *will* break the schema. This lets pi write automation without a Rust rebuild — that is the whole point.
5. **Macro record/replay** — record taps/swipes/keys from the mirror with timings → recipe above; replay with per-step jitter. Reuse `queue::Queue`'s worker pattern for the runner.
6. **Evidence dir per run** — `~/Pictures/pixel-shots/<recipe>/<run-id>/` with a screenshot per step/failure + `stdout.log`. Success must be *provable*, not "it looked fine".
7. **Health guards** — stop the run on thermal (>45 °C), battery <20 %, screen locked, or app crash; every guard reads from the STATUS poller, no extra adb round-trips.
8. **Foreground-activity watcher** — 1 s poll of `dumpsys window | grep mCurrentFocus`; drives `wait`, assert, and STATUS.
9. **Scheduler** — queue a recipe for a wall-clock time or an interval; survives UI restarts (state file).
10. **Multi-device** — `adb devices` → serial dropdown, `Cfg.serial` is already parameterised everywhere.

### scrcpy flags automation wants (`scrcpy_argv`)
`-w/--stay-awake`, `-S/--turn-screen-off` (battery, keeps the session), `--no-clipboard-autosync` (autosync is on by default), `--no-key-repeat`, `-r/--record=/tmp/run.mkv`, `--time-limit=N`, and **`--new-display[=1440x2960[/560]]`** — a virtual display so a recipe never hijacks the real screen (the single most useful flag for unattended IG runs).

*Confirmed present in this 5.0.1 build:* `--new-display`, `-w`, `-S`, `-r`, `--time-limit`, `--no-key-repeat`, `-n/--no-control`, `--no-clipboard-autosync`, `--power-off-on-close`.

---

## 3. Instagram automation

Existing assets: `pixel-share --app instagram --user 0`, `share_uri()` with the MediaStore index (`content://media/…`), the `ArmIg` drop chip, and the ig-carousel skill (1080x1350 PNG + caption).

Pipeline to build:

- **Staging** — drop N files → reorder (drag), preview grid, per-slide caption/alt-text from a sidecar `.md` (frontmatter: `caption`, `hashtags`, `alt[]`). IG carousel limit is 10; validate count and 4:5 / 1:1 / 9:16 aspect before touching the phone.
- **Post** — `SEND_MULTIPLE` share intent already works → wait for the composer → caption → `Share` → assert the "Post shared" screen; capture a screenshot as evidence.
- **First comment** — post hashtag banks as a comment instead of a cluttered caption.
- **Account/user switching** — user 0 (Owner) is the IG profile, user 10 (Pi) is the testing profile. Never write to user 0's MediaStore from a Pi-only session (see `verify_nox_rs_pi.sh`); `NOX_XFER_USER` exists for exactly that.
- **Schedule + rate limit** — queue posts at times, randomised dwell between actions (120-400 ms), daily caps, no two runs at the same second.
- **Success/failure taxonomy** — no network, composer stuck, reels-vs-feed mismatch, file rejected for aspect ratio — each with its own assertion and a screenshot.
- **Stories / DM share** — same intent with a chooser target; `pixel-share --app chooser` already covers the plumbing.
- **Watch-folder mode** — `ig-carousel` output dir → auto-stage new carousels. Careful: unattended posting needs a confirmation gate and a dry-run default.
- Later: pull the profile grid (screencap + crop) for a post-history record; do **not** scrape analytics from the app, the web API is better for that.

## 4. Other automation domains (same substrate)

- **Messaging** — WhatsApp/Messenger/SMS via share intent; reply-by-notification (`dumpsys notification` → tap → type).
- **Files** — device→host pull + drag-out, `/sdcard/Download` browser, extract APKs, backup app data where allowed.
- **Media** — screencap to `~/Pictures/pixel-shots`, screen record via scrcpy `--record`, gallery import triggers.
- **Apps** — drawer (`pm list packages -3`), launch / force-stop / clear-data / uninstall, install from host APK.
- **UI testing our own apps** — the recipe runner pointed at `AndroidStudioProjects/*` builds; `Android/Gradle` smoke tests with the migration/scroll recipes.
- **Device hygiene** — rotate, wake/lock, unlock with PIN (`input text`), wifi/adb-over-tcp toggle, user switching, storage cleanup.
- **Clipboard bridge** — host clipboard → `input text` (scrcpy autosync covers the other direction).
- **Notifications** — tail for the phone's notifications as a feed card; act on them (tap to open).

---

## 5. Architecture rules to keep it future-proof

- **No fork/exec on the UI thread.** Everything above runs on workers (`queue.rs` pattern). This is the load-bearing rule in `main.rs`.
- **Verbs are data, not code.** New capability = new verb in the recipe interpreter + one icon, not a new `Action` variant per feature. (Today `Action` is a closed enum; expect it to shrink to "open recipe X".)
- **Selector fallback chain** baked into one function, so recipes rarely spell out coordinates.
- **Everything is evidence-backed**: run id, screenshots, stdout, machine-readable result (`{ok, failedStep, reason}`) so pi can read the outcome and retry.
- **Idempotent recipes** — `assert` before acting, `wait` before tapping, never assume the previous run's screen.
- **Dry-run everywhere** — `--dry-run` (already in `pixel-share`) and a "stage only" mode for anything that posts.
- **Don't break the frozen layout contract casually**; the tests pin it for a reason.

## 6. Ranked backlog

| # | Item | Effort | Why |
|---|---|---|---|
| 1 | ~~Tray dock + STATUS/CONSOLE cards~~ **done** | S | uses the dead 300 px, cheap |
| 2 | ~~Shell console + history~~ **done** | S | prototype surface for everything |
| 3 | ~~Coordinate probe → recipe line~~ **done** | S | unblocks hand-written recipes |
| 4 | `uiautomator` selector layer | M | reliability ceiling of every macro |
| 5 | Recipe DSL + runner + evidence dir | M | makes pi a first-class automation author |
| 6 | IG staging → post → assert pipeline | M | the actual business goal |
| 7 | scrcpy flags (`--new-display`, `--stay-awake`) | S | unattended runs on a virtual display |
| 8 | Decoder watchdog (notice a dead mirror) | S | today's 4-day silent failure |
| 9 | Scheduler + rate limits | M | unattended IG without looking bottish |
| 10 | App drawer, pull, notifications feed | M | general-purpose device ops |
| 11 | Multi-device serial picker | M | fleet work later |

## 6.2 Removed 2026-11-28: the Instagram carousel panel and the file-transfer pipeline

Both are gone from the app, on purpose:

- **Instagram:** the `ig-carousel` cargo feature, the `nox-ig-carousel` crate
  (still in git history at `00eb257`), `src/igpost.rs`, the pop-out carousel
  toplevel, `Action::IgPost`/`Action::ArmIg`, and the `NOX_IG_*` env vars. The
  carousel skill's posting engine lives on in git history if it is ever needed
  again; nothing in the chrome references it now.
- **File transfer:** `src/queue.rs` (the QUEUE card, its chips and rows),
  `src/dnd.rs` (X11 drag-and-drop), `transfer::push`/`share_uri`/
  `ensure_user`/`self_test`, the `xfer-selftest` bin, the `Cfg` helper-bin
  fields (`push_bin`/`pull_bin`/`share_bin`/`shots`), and the
  `Transfers`/`PickFiles`/`ClearDone`/`ShareRow`/`RemoveRow` actions. The dock
  is STATUS + CONSOLE; the console gained the height the QUEUE card freed
  (>= 560 px at base_h 982).

What deliberately stays: the adb **input verbs** (`transfer::shell/input/tap/
swipe/key/text/start/screen_off/current_user`) — they are the console, the
status poller, the probe and the rail buttons. The `~/.local/bin/pixel-push|
pull|share` helper scripts also stay: the Python `pixel-nox` original still
uses them; they are no longer part of this repo's dependency graph.

Backlog consequences: items #6 (IG staging → post → assert) and the IG section
(§3) are moot for the app; the substrate items (#4 selector layer, #5 recipe
DSL, #7 scrcpy flags, #8 watchdog) remain valid and are now the whole game.

## 6.1 Shipped 2026-10-21 (deepseek-flash swarm + lead wiring)

- **Dock is permanent.** Three cards — STATUS (battery/temp, adb user, screen,
  focus, uptime), QUEUE (chips + the old file list), CONSOLE. `NOX_DOCK=0`
  restores the old narrow chrome, `NOX_TRAY_W` defaults to 360.
- **Console** takes keystrokes when you click its card: type an `adb shell`
  command, Enter runs it on a worker thread and streams the output back; Up/Down
  history, wheel scrolls the scrollback, Esc releases the keyboard.
- **Probe** (◎ in the right rail) grabs the pointer; each click on the mirror
  logs `{"tap":{"x":..,"y":..}},` to the console — recipe-ready, and the phone
  is not touched while armed.

Contract for all three: `docs/DOCK-INTERFACE.md`. Next in the queue: the
`uiautomator` selector layer (#4), then the recipe DSL (#5).

## 7. Open questions

- ~~Does scrcpy 5.0.1 support `--new-display`?~~ **Yes** (verified in `--help`), so virtual-display recipes are on the table.
- Which IG account is the target long-term — Owner (user 0) only, or is Pi (10) a staging account?
- Does the IG pipeline need to run while the physical screen is off (`--turn-screen-off`), or does IG misbehave?
- Do we want unattended auto-posting at all, or always a human confirm tap? (Default: confirm.)
