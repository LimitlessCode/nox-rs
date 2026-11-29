# nox-rs

**pixel-nox in Rust** — a Hyprland-managed X11 chrome around an embedded
scrcpy mirror. One toplevel, one SHM framebuffer, one phone.

The app draws the chrome (rails, dock cards, tooltips) into a shared-memory
framebuffer, while scrcpy keeps doing the video decode with its SDL window
forced onto X11 and reparented into ours as a child. The mirror renders on
top of our pixels; everything else around it is ours.

```
┌────┬─────────────────────┬────┬──────────────────────┐
│ P  │                     │ ☾  │ STATUS  battery 78%  │
│ ▲  │                     │ ▶  │ ─────────────────────│
│ ▼  │                     │ ⚙  │ user 10 Pi           │
│ M  │      the phone      │ ◎  │ screen on            │
│ ⌂  │      (scrcpy)       │ ≡  │ focus com.chrome     │
│ ◀  │                     │ Q  │ uptime 4h 12m        │
│ ▤  │                     │    │ mirror OK            │
│ ⌨  │                     │    ├──────────────────────┤
│ ⟳  │                     │    │ CONSOLE              │
│    │                     │    │ $ adb shell …        │
│U10 │                     │    │ > output             │
└────┴─────────────────────┴────┴──────────────────────┘
```

## What it does

- **Live mirror** of an adb-connected Android device, embedded in a floating
  Hyprland window that always lands in the same place.
- **Device rail** (left): power, volume, mute, home, back, recents, rotate,
  screen-off — each on a worker thread, never the UI thread.
- **Window rail** (right): mirror toggle, settings (icon pack picker), a
  **coordinate probe** that turns mirror clicks into `tap(x,y)` recipe lines,
  drag, quit.
- **Dock** (right, `NOX_DOCK`): a STATUS card fed by a 4-second adb poller
  (battery, temperature, user, screen, focus, storage, uptime, mirror health)
  and a CONSOLE card that runs `adb shell` commands with history and streamed
  output.
- **Decoder watchdog**: a 1-second sweep notices a dead or windowless scrcpy,
  reaps it and respawns with a 2s-doubling backoff (capped at 60s), and says
  so on the STATUS card. The "mirror was dead for 4 days and nothing noticed"
  failure mode is designed out.
- **Live resize**: drag the window edge any time — the chrome reflows, the
  video keeps the phone's aspect (1440:2960) centred between the rails, and
  the embedded scrcpy child follows. Floors: 430×380 base chrome.
- **Tooltips** on every button, drawn in a raised child window; hover 400 ms.

## Build

```sh
cargo build --release        # → target/release/nox-rs
cargo test  --release        # 63 tests, including the frozen layout contract
```

Dependencies: `x11rb`, `serde_json`, `libc`, `fontdue` — nothing else. Also
needs on the machine: `adb`, scrcpy 5.x (default path
`~/.local/opt/scrcpy-linux-x86_64-v5.0.1/scrcpy`), DejaVuSans fonts,
Hyprland (for float rules and the workarea query; falls back gracefully).

## Run

```sh
./target/release/nox-rs                     # device: $NOX_SERIAL or DEFAULTSERIAL
NOX_SERIAL=DEFAULTSERIAL ./target/release/nox-rs
```

The toplevel titles itself `Device: <serial> - Running` and **never renames**
mid-run — the Hyprland float/noblur rules match on `title:^(…)$` and a rename
would drop the float.

### Environment variables

| var | default | what |
|---|---|---|
| `NOX_SERIAL` | `DEFAULTSERIAL` | adb serial to mirror |
| `NOX_HEIGHT` | `982` | initial window height; the window is freely resizable after that |
| `NOX_DOCK` | `1` | `0` = the old narrow chrome without the dock |
| `NOX_TRAY_W` | `360` | dock width |
| `NOX_MIRROR` | `1` | `0` = control-panel mode, no decoder (tests) |
| `NOX_WATCH` | `1` | `0` = disable the decoder watchdog sweep |
| `NOX_SWEEP` | `1` | `0` = skip the orphaned-scrcpy sweep at startup |
| `NOX_MAX_SIZE` | `970` | scrcpy `--max-size` |
| `NOX_MAX_FPS` | `30` | scrcpy `--max-fps` |
| `NOX_BITRATE` | `8000000` | scrcpy `--video-bit-rate` |
| `NOX_SCRCPY` | the vendored path | scrcpy binary |
| `NOX_TITLE` | `Device: <serial> - Running` | window title (tests/gates) |
| `NOX_SETTINGS_OPEN` | `0` | `1` = start with the settings panel up |
| `NOX_ICONS` | remembered choice | icon pack id (`lucide`, `feather`, `phosphor`, …) |
| `NOX_TIP` | `1` | `0` = disable tooltips |
| `NOX_VERBOSE` | `0` | `1` = chatty X/embed logging |
| `NOX_XFER_USER` | `0` | Android user the app drives (`am start --user`) |

Runtime state: `/tmp/nox.pid` (the chrome), `/tmp/nox-scrcpy.pid` (the
decoder), `/tmp/nox-rs.log` (stderr). A stale PID file is deleted at startup;
a live foreign pid draws a warning.

## Verify

```sh
bash verify_nox_rs_pi.sh
```

Three gates, strictly read-only against the phone and user-10-only:

1. headless chrome render — frozen geometry (908×982, video `472x970+66+6`)
2. tooltips for every rail action through the real hover path
3. decoder watchdog — kills the live scrcpy child and requires the app to
   notice and respawn it (needs a running instance + device)

## History

Started 2026-10 as a three-worker Rust port of the Python `pixel-nox`. The
Instagram carousel panel and the file-transfer pipeline (drag-drop, QUEUE
card, MediaStore push/share) were removed in 2026-11; see
`docs/AUTOMATION-IDEAS.md` §6.2 for what and why. The icon packs are vendored
SVGs (feather, lucide, …) rendered through an alpha atlas — licenses under
`assets/icons/*/LICENSE`.

## License

Apache-2.0. Vendored icon packs keep their own licenses.
