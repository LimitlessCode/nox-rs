//! nox-rs: the chrome, the lifecycle and the event loop.
//!
//! Architecture: one Hyprland-managed X11 toplevel drawn from a single SHM
//! framebuffer. scrcpy keeps doing the video decode (SDL forced onto X11) and
//! its window is reparented into ours as a child, so it renders on top of our
//! pixels. Nothing on this thread may fork/exec or block: the compositor is
//! queried over its IPC socket and every adb call lives on a worker thread.
use nox_rs::{console, dnd, embed, hypr, icons, probe, queue, render, settings, status, transfer, types, ui, x11};
#[cfg(feature = "ig-carousel")]
use nox_rs::igpost;
#[cfg(feature = "ig-carousel")]
use nox_ig_carousel::{device as igdev, manifest as igmanifest, plan as igplan, post as igrun};

/// Worker -> UI for the carousel panel: a log line, or the end of the job.
#[cfg(feature = "ig-carousel")]
enum IgMsg {
    Line(String),
    Done(Result<String, String>),
}

use render::{Fonts, Painter};
use types::{Action, Rect};
use x11::X;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use x11rb::protocol::xproto::Window;
use x11rb::protocol::Event;

const SCRCPY_PIDFILE: &str = "/tmp/nox-scrcpy.pid";
const GUI_PIDFILE: &str = "/tmp/nox.pid";

/// Mirror watchdog: how often the main loop checks the decoder, how long a
/// freshly spawned scrcpy gets to produce its window before we call it dead,
/// and the respawn backoff ladder. NOX_WATCH=0 turns the sweep off entirely.
const WATCH_TICK_MS: u64 = 1000;
const WATCH_GRACE_MS: u64 = 8_000;
const WATCH_BACKOFF_BASE_MS: u64 = 2_000;
const WATCH_BACKOFF_CAP_MS: u64 = 60_000;

/// Respawn state for the embedded scrcpy decoder. The 2026-10-20 incident
/// ("mirror had been dead for 4 days, nothing in the app noticed") is what
/// this exists to prevent. Healthy == `next_try` is None.
struct Watch {
    attempts: u32,
    /// When (and why) the next respawn attempt fires.
    next_try: Option<(std::time::Instant, String)>,
    /// A just-spawned scrcpy needs a few seconds to open its SDL window; no
    /// death verdicts until the grace expires, or every start looks dead.
    grace_until: std::time::Instant,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            attempts: 0,
            next_try: None,
            grace_until: std::time::Instant::now(),
        }
    }
}

impl Watch {
    /// Schedule the next respawn: 2, 4, 8, 16, 32, 64, 60… seconds.
    fn arm(&mut self, reason: &str) {
        self.attempts = self.attempts.saturating_add(1);
        let shift = (self.attempts - 1).min(5);
        let ms = (WATCH_BACKOFF_BASE_MS << shift).min(WATCH_BACKOFF_CAP_MS);
        self.next_try = Some((
            std::time::Instant::now() + std::time::Duration::from_millis(ms),
            reason.to_string(),
        ));
    }

    /// A live mirror with an attached window: clear the ladder.
    fn healthy(&mut self) {
        self.attempts = 0;
        self.next_try = None;
    }

    /// STATUS card row, only while degraded. `None` == say nothing.
    fn row(&self) -> Option<String> {
        let (at, reason) = self.next_try.as_ref()?;
        let secs = at
            .checked_duration_since(std::time::Instant::now())
            .map(|d| d.as_secs() + 1)
            .unwrap_or(1);
        let reason = if reason.len() > 22 { &reason[..22] } else { reason };
        Some(format!("DEAD, retry {secs}s ({reason})"))
    }
}
const LOG: &str = "/tmp/nox-rs.log";

/// Where the chosen icon pack is remembered between runs. `NOX_ICONS` still
/// wins over it, so a gate can always force a pack.
fn pack_conf_path() -> std::path::PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
        format!(
            "{}/.config",
            std::env::var("HOME").unwrap_or_else(|_| "/home/user".into())
        )
    });
    std::path::Path::new(&base).join("pixel-nox").join("icons.conf")
}

/// The remembered pack, or None when there is no readable config yet.
fn read_pack_conf() -> Option<String> {
    let s = std::fs::read_to_string(pack_conf_path()).ok()?;
    let p = s.trim().to_string();
    // a hand-edited file with a bogus id must not become the active pack
    if icons::has_pack(&p) {
        Some(p)
    } else {
        None
    }
}

/// Remember `pack`. The panel reports the outcome; a failure is never fatal.
fn write_pack_conf(pack: &str) -> std::io::Result<()> {
    let path = pack_conf_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, format!("{pack}\n"))
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn env_i(k: &str, d: i32) -> i32 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

/// Walk /proc and reap scrcpy processes we (or a previous crash) left behind.
/// Matches on argv[0] only, so it can never match this process or a shell whose
/// command line happens to mention scrcpy.
fn sweep_orphans() -> usize {
    let mut killed = 0;
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return 0;
    };
    for e in dir.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let parts: Vec<String> = raw
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).to_string())
            .collect();
        let Some(a0) = parts.first() else { continue };
        let base = std::path::Path::new(a0)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if base == "scrcpy" || base.starts_with("scrcpy-linux") {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
            killed += 1;
        }
    }
    if killed > 0 {
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    killed
}

fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    unsafe { libc::kill(pid, 0) == 0 }
}

/// SIGTERM the whole process group, wait, then SIGKILL. Verifies it is gone.
fn reap(pid: i32, grace_ms: u64) -> bool {
    if pid <= 0 || !pid_alive(pid) {
        return true;
    }
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
        libc::kill(pid, libc::SIGTERM);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(grace_ms);
    while std::time::Instant::now() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
    }
    for _ in 0..25 {
        if !pid_alive(pid) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    !pid_alive(pid)
}

struct App {
    x: X,
    win: Window,
    ui: ui::Ui,
    embed: embed::Embed,
    dnd: dnd::Dnd,
    q: queue::Queue,
    fonts: Fonts,
    cfg: Arc<transfer::Cfg>,
    base_w: i32,
    base_h: i32,
    tray_w: i32,
    scrcpy: Option<std::process::Child>,
    x0: i32,
    y0: i32,
    dirty: bool,
    geo: Rect,
    drag: Option<(i32, i32, i32, i32)>,
    mirrors: bool,
    /// decoder watchdog state (see `Watch`)
    watch: Watch,
    /// the tooltip overlay: our own child window, raised above the video
    tip_win: Window,
    tip_mapped: bool,
    /// the pop-out settings panel: a SECOND managed toplevel, created once and
    /// mapped only while `settings.open`. Its own framebuffer pass draws it.
    settings_win: Window,
    /// where the panel goes when it is mapped: re-asserted on every map, for
    /// the same reason the chrome re-asserts its own geometry.
    settings_rect: Rect,
    /// the geometry the chrome wants, and how long it may still insist on it
    /// (see the settle block in the ConfigureNotify arm).
    target: Rect,
    settle_until: std::time::Instant,
    settle_tries: u8,
    settings: settings::Settings,
    settings_mapped: bool,
    settings_dirty: bool,
    /// the pop-out carousel panel: a THIRD managed toplevel, created once and
    /// mapped only while `ig.open`. The engine it drives lives in the separate
    /// `nox-ig-carousel` crate; nothing here touches the phone.
    #[cfg(feature = "ig-carousel")]
    ig_win: Window,
    #[cfg(feature = "ig-carousel")]
    ig_rect: Rect,
    #[cfg(feature = "ig-carousel")]
    ig: igpost::Panel,
    #[cfg(feature = "ig-carousel")]
    ig_mapped: bool,
    #[cfg(feature = "ig-carousel")]
    ig_dirty: bool,
    /// worker -> UI: progress from the running stage/post job, if any
    #[cfg(feature = "ig-carousel")]
    ig_rx: Option<Receiver<IgMsg>>,
    /// dock console: scrollback + the line being typed (never does I/O)
    console: console::Console,
    /// last device snapshot the STATUS card drew
    status: status::Status,
    /// `wm size` of the phone, for the coordinate probe; (0,0) = not known yet
    dev: (i32, i32),
    /// worker -> UI: device snapshot + device size, every few seconds
    status_rx: Receiver<(status::Status, (i32, i32))>,
    /// worker -> UI: output lines of the console command, None = finished
    cmd_rx: Option<Receiver<Option<String>>>,
}

// ------------------------------------------------------- carousel helpers
//
// Everything here is feature-gated: a `--no-default-features` build has no
// panel, no engine and no extra toplevel.

/// The directory the panel scans: `NOX_IG_ROOT`, else the crate's default
/// (`~/Pictures/ig-carousels`).
#[cfg(feature = "ig-carousel")]
fn ig_watch_root() -> String {
    std::env::var("NOX_IG_ROOT")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| nox_ig_carousel::default_root().to_string_lossy().into_owned())
}

/// Scan the watch directory into panel rows. Read-only, and cheap enough for
/// the UI thread: one directory listing plus the image headers of each
/// bundle's slides.
#[cfg(feature = "ig-carousel")]
fn ig_rows(root: &str) -> Vec<igpost::Row> {
    igmanifest::discover(root)
        .into_iter()
        .map(|b| igpost::Row {
            posted: igplan::is_posted_dir(&b.dir),
            ok: b.ok(),
            user: b.meta.user.clone().unwrap_or_default(),
            slides: b.slides.len(),
            caption_chars: b.caption.chars().count(),
            issues: b
                .issues
                .iter()
                .map(|i| {
                    format!(
                        "{} {}",
                        if i.is_error() { "error:" } else { "warn:" },
                        i.msg
                    )
                })
                .collect(),
            caption: b.caption.clone(),
            id: b.id.clone(),
            dir: b.dir.clone(),
        })
        .collect()
}

/// One stage/post job, run on a worker thread. Loads the bundle, makes a
/// `Plan` (which is the only way to get one, so it is always validated), then
/// drives the engine. `dry` swaps the adb device for the one that only logs.
#[cfg(feature = "ig-carousel")]
fn ig_job(
    dir: String,
    user: Option<String>,
    post: bool,
    dry: bool,
    allow_switch: bool,
    current_user: &str,
    sink: &mut dyn FnMut(String),
) -> Result<String, String> {
    let bundle = igmanifest::load(&dir)?;
    let plan = igplan::plan(bundle, user.as_deref()).map_err(|issues| {
        let mut e: Vec<String> = issues
            .iter()
            .filter(|i| i.is_error())
            .map(|i| i.msg.clone())
            .collect();
        if e.is_empty() {
            e.push("bundle is not postable".into());
        }
        e.join("; ")
    })?;
    let approve = post && !dry;
    let opt = igrun::Options {
        user: plan.user.clone(),
        allow_switch,
        app: plan.app.clone(),
        mime: plan.mime.clone(),
        // Both signals the engine demands are given here: the button is the
        // human approval, and the bundle's `.confirm` file is the second one.
        auto_share: approve,
        approve,
        first_comment: approve,
        force: false,
        evidence: None,
        timeouts: igrun::Timeouts::default(),
    };
    let outcome = if dry {
        let dev = igdev::DryRunDevice::new().with_current(current_user);
        let mut log = |pr: igrun::Progress| {
            sink(format!("[{}] {}", format!("{:?}", pr.phase).to_lowercase(), pr.line))
        };
        let out = igrun::run(&dev, &plan, &opt, &mut log)?;
        for l in dev.lines() {
            sink(l);
        }
        out
    } else {
        let dev = igdev::AdbDevice::from_env();
        let mut log = |pr: igrun::Progress| {
            sink(format!("[{}] {}", format!("{:?}", pr.phase).to_lowercase(), pr.line))
        };
        igrun::run(&dev, &plan, &opt, &mut log)?
    };
    let state = if outcome.posted {
        "posted"
    } else if outcome.waiting_for_human {
        "composer ready - tap Share on the phone"
    } else {
        "staged"
    };
    let mut s = format!("{} slides, {state}", outcome.uris.len());
    if outcome.first_comment_skipped {
        s.push_str(" (first comment skipped)");
    }
    if let Some(e) = &outcome.evidence {
        s.push_str(&format!(" - evidence {e}"));
    }
    Ok(s)
}

impl App {
    fn new() -> Result<App, String> {
        let cfg = Arc::new(transfer::Cfg::from_env());
        // The toplevel names itself after the phone it mirrors. Keep it fixed
        // for the whole run: the float/noblur rules are matched on the title,
        // and a later rename makes Hyprland re-evaluate them and drop the
        // float. NOX_TITLE still overrides, for gates that need a known name.
        let title = std::env::var("NOX_TITLE")
            .unwrap_or_else(|_| format!("Device: {} - Running", cfg.serial));
        let settings_title = format!("Device: {} - Settings", cfg.serial);
        let (sw, sh) = settings::fixed_size();
        #[cfg(feature = "ig-carousel")]
        let ig_title = format!("Device: {} - Carousel", cfg.serial);
        #[cfg(feature = "ig-carousel")]
        let (iw, ih) = igpost::fixed_size();
        let base_h = env_i("NOX_HEIGHT", 982);
        let pad = ui::PAD;
        let vh = base_h - 2 * pad;
        let vw = ((vh as f64) * (1440.0 / 2960.0)).round() as i32;
        let base_w = 2 * (pad + ui::STRIP + ui::GAP) + vw;
        let tray_w = env_i("NOX_TRAY_W", 360);
        // The dock is on by default now (`NOX_DOCK=0` gets the old narrow
        // chrome back). The window is created at its final width, so there is
        // no grow-on-first-frame and no Hyprland auto-place in between.
        let dock_open = std::env::var("NOX_DOCK").map(|v| v != "0").unwrap_or(true);
        let win_w = if dock_open {
            base_w + ui::TRAY_GAP + tray_w
        } else {
            base_w
        };

        let mut x = X::connect()?;
        // Hyprland must float us (a tiling compositor would tile a plain
        // toplevel). BOTH toplevels go out in one call: the assignment behind
        // `apply_rules` replaces `windowrulev2` wholesale, so a second call
        // would silently drop the first window's rule.
        let rule = {
            #[cfg(feature = "ig-carousel")]
            {
                hypr::apply_rules(&[&title, &settings_title, &ig_title])
            }
            #[cfg(not(feature = "ig-carousel"))]
            {
                hypr::apply_rules(&[&title, &settings_title])
            }
        };
        if x.verbose {
            println!("hypr rules: {:?}", rule);
        }
        let win = x.new_window(&title, "pixel-nox", win_w as u16, base_h as u16)?;

        // place: centred in the compositor's usable area, never under waybar
        let (mon_w, mon_h, top) = hypr::workarea()
            .map(|(_, t, _, _, w, h)| (w, h, t))
            .unwrap_or((x.sw as i32, x.sh as i32, 0));
        let x0 = ((mon_w - win_w) / 2).max(0);
        let y0 = (top + ((mon_h - top) - base_h).max(0) / 2).max(top);
        x.move_resize(win, Rect::new(x0, y0, win_w, base_h));
        x.map(win);
        // Re-assert the position once the window is mapped. Hyprland is free to
        // auto-place a floating window at map time (it dodges whatever is
        // already on the workspace - an old scrcpy window still in its way is
        // enough), and it then ignores the geometry the window was created
        // with. A configure request on an ALREADY MAPPED window wins, and this
        // is what keeps the chrome in the same place after every launch.
        x.move_resize(win, Rect::new(x0, y0, win_w, base_h));

        // The panel gets its own toplevel: the reparented video is an X child
        // and always stacks above its parent's pixels, so a panel drawn into
        // our framebuffer over the video would never be seen. It is placed to
        // the RIGHT of the mirror (clear of the rail that opened it) and below
        // the waybar strip, then left unmapped until the user asks for it.
        let settings_win =
            x.new_window(&settings_title, "pixel-nox-settings", sw as u16, sh as u16)?;
        let sx = (mon_w - sw - 24).max(0);
        let sy = (top + 24).max(top);
        let settings_rect = Rect::new(sx, sy, sw, sh);
        x.move_resize(settings_win, settings_rect);

        // The carousel panel is the third toplevel, placed to the LEFT of the
        // settings panel so the two can be open at once without covering each
        // other (and clamped onto the monitor when there is no room).
        #[cfg(feature = "ig-carousel")]
        let ig_win = x.new_window(&ig_title, "pixel-nox-carousel", iw as u16, ih as u16)?;
        #[cfg(feature = "ig-carousel")]
        let ig_rect = Rect::new((sx - iw - 12).max(0), (top + 24).max(top), iw, ih);
        #[cfg(feature = "ig-carousel")]
        x.move_resize(ig_win, ig_rect);

        let fonts = Fonts::load(
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        )?;
        let mut dnd = dnd::Dnd::new();
        dnd.register(&mut x, win)?;
        // The tooltip needs a window of its own: the reparented video is an X
        // child and always stacks above its parent's pixels, so a tooltip drawn
        // into our framebuffer over the video would never be seen.
        let tip_win = x.new_child(win, 1, 1, ui::TIPBG)?;
        let mut ui = ui::Ui::new();
        // `NOX_ICONS` (applied by Ui::new) beats the remembered choice
        let mut pack_from = "default";
        if std::env::var("NOX_ICONS").is_err() {
            if let Some(p) = read_pack_conf() {
                ui.set_pack(&p);
                pack_from = "icons.conf";
            }
        } else {
            pack_from = "NOX_ICONS";
        }
        eprintln!(
            "icons: pack={} ({pack_from}; conf={})",
            ui.pack,
            pack_conf_path().display()
        );
        ui.user = format!(
            "U{}",
            transfer::current_user(&cfg).unwrap_or_else(|_| "?".into())
        );
        // the dock is a fixed part of the chrome now; `NOX_DOCK=0` closes it
        ui.tray_open = dock_open;

        // Device status + `wm size` for the probe. Worker thread: six adb
        // spawns every few seconds, never on the UI thread.
        let (status_tx, status_rx) = mpsc::channel();
        {
            let cfg = cfg.clone();
            std::thread::spawn(move || loop {
                let snap = status::poll(&cfg);
                let dev = transfer::shell(&cfg, "wm size")
                    .ok()
                    .and_then(|o| probe::parse_wm_size(&o))
                    .unwrap_or((0, 0));
                if status_tx.send((snap, dev)).is_err() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_secs(4));
            });
        }
        let mut console = console::Console::new();
        console.push("nox console: adb shell commands, Up/Down history, Esc to leave");
        // NOX_SETTINGS_OPEN=1 starts with the panel already up (headless gates)
        let settings_open = std::env::var("NOX_SETTINGS_OPEN")
            .map(|v| v == "1")
            .unwrap_or(false);
        let mut settings = settings::Settings::new();
        settings.open = settings_open;
        if settings_open {
            x.map(settings_win);
            x.move_resize(settings_win, settings_rect);
        }
        // NOX_IG_OPEN=1 starts with the carousel panel up (headless gates)
        #[cfg(feature = "ig-carousel")]
        let ig_open = std::env::var("NOX_IG_OPEN")
            .map(|v| v == "1")
            .unwrap_or(false);
        #[cfg(feature = "ig-carousel")]
        let mut ig = igpost::Panel::new();
        #[cfg(feature = "ig-carousel")]
        if ig_open {
            ig.rows = ig_rows(&ig_watch_root());
            ig.open = true;
            x.map(ig_win);
            x.move_resize(ig_win, ig_rect);
        }
        Ok(App {
            x,
            win,
            ui,
            embed: embed::Embed::new(&title, vw as u16, vh as u16),
            dnd,
            q: queue::Queue::new(),
            fonts,
            cfg,
            base_w,
            base_h,
            tray_w,
            scrcpy: None,
            x0,
            y0,
            dirty: true,
            geo: Rect::new(x0, y0, win_w, base_h),
            drag: None,
            mirrors: false,
            watch: Watch::default(),
            tip_win,
            tip_mapped: false,
            settings_win,
            settings_rect,
            target: Rect::new(x0, y0, win_w, base_h),
            settle_until: std::time::Instant::now() + std::time::Duration::from_millis(2500),
            settle_tries: 0,
            settings,
            settings_mapped: settings_open,
            settings_dirty: true,
            #[cfg(feature = "ig-carousel")]
            ig_win,
            #[cfg(feature = "ig-carousel")]
            ig_rect,
            #[cfg(feature = "ig-carousel")]
            ig,
            #[cfg(feature = "ig-carousel")]
            ig_mapped: ig_open,
            #[cfg(feature = "ig-carousel")]
            ig_dirty: true,
            #[cfg(feature = "ig-carousel")]
            ig_rx: None,
            console,
            status: status::Status::default(),
            dev: (0, 0),
            status_rx,
            cmd_rx: None,
        })
    }

    fn layout(&self) -> ui::Layout {
        ui::build(
            self.base_w,
            self.base_h,
            self.ui.tray_open,
            self.tray_w,
            self.q.items.len(),
        )
    }

    // ------------------------------------------------------------ mirror

    fn scrcpy_argv(&self) -> Vec<String> {
        let scrcpy = std::env::var("NOX_SCRCPY").unwrap_or_else(|_| {
            let h = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
            format!("{h}/.local/opt/scrcpy-linux-x86_64-v5.0.1/scrcpy")
        });
        let vh = self.base_h - 2 * ui::PAD;
        let vw = ui::Layout::video_width(self.base_w);
        vec![
            scrcpy,
            "-s".into(),
            self.cfg.serial.clone(),
            format!("--window-title={}", self.embed.title),
            format!("--window-width={vw}"),
            format!("--window-height={vh}"),
            "--no-window-aspect-ratio-lock".into(),
            format!("--max-size={}", env_i("NOX_MAX_SIZE", 970)),
            format!("--max-fps={}", env_i("NOX_MAX_FPS", 30)),
            format!("--video-bit-rate={}", env_i("NOX_BITRATE", 8_000_000)),
            "--no-audio".into(),
        ]
    }

    fn mirror_start(&mut self) -> Result<(), String> {
        if self.scrcpy.is_some() {
            return Ok(());
        }
        // NOX_MIRROR=0 runs the chrome with no decoder at all: the UI, the
        // layout and the drop target are exercised without spending a CPU core
        // on video (used by the tests, and as a mirror-less "control panel" mode).
        if std::env::var("NOX_MIRROR").map(|v| v == "0").unwrap_or(false) {
            self.ui.status = "mirror disabled (NOX_MIRROR=0)".into();
            self.dirty = true;
            return Ok(());
        }
        let argv = self.scrcpy_argv();
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env("SDL_VIDEODRIVER", "x11")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                // new session (so we can signal the whole group) and die with us
                libc::setsid();
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let child = cmd.spawn().map_err(|e| format!("scrcpy: {e}"))?;
        let _ = std::fs::write(SCRCPY_PIDFILE, child.id().to_string());
        self.scrcpy = Some(child);
        self.mirrors = true;
        // fresh decoder: no death verdicts while it is still opening its window
        self.watch.grace_until =
            std::time::Instant::now() + std::time::Duration::from_millis(WATCH_GRACE_MS);
        let at = self.layout().video;
        // wait for the SDL window, then reparent it into our toplevel
        match self.embed.wait(&self.x, 6000) {
            Some(_) => {
                match self.embed.attach(&mut self.x, self.win, at) {
                    Ok(()) => {
                        self.ui.status = "mirror attached".into();
                        self.watch.healthy();
                        // the reparent puts the video on top of our children
                        self.x.raise_above(self.tip_win);
                        if self.x.verbose {
                            println!("embedded {:?} at {}", self.embed.child, at);
                        }
                    }
                    Err(e) => self.ui.status = format!("attach failed: {e}"),
                }
            }
            None => self.ui.status = "mirror window never appeared".into(),
        }
        self.dirty = true;
        Ok(())
    }

    /// One watchdog tick, called every WATCH_TICK_MS from the main loop. Runs
    /// on the UI thread and never forks: liveness is `try_wait()` (a cheap
    /// syscall) plus a socket read for the window check.
    fn watch_sweep(&mut self) {
        if !self.mirrors {
            return; // control-panel mode or explicitly stopped
        }
        if std::env::var("NOX_WATCH").map(|v| v == "0").unwrap_or(false) {
            return;
        }
        let now = std::time::Instant::now();
        if self.scrcpy.is_none() {
            // a respawn is scheduled: fire it when the backoff expires
            if let Some((at, _)) = self.watch.next_try {
                if now >= at {
                    self.watch.next_try = None;
                    self.ui.status = "mirror respawn".into();
                    if let Err(e) = self.mirror_start() {
                        self.watch.arm(&e); // try again after the next backoff
                        eprintln!("watchdog: respawn failed: {e}");
                        self.ui.status = format!("mirror respawn failed: {e}");
                    }
                    self.dirty = true;
                }
            }
            return;
        }
        if now < self.watch.grace_until {
            return; // the decoder is still opening its window
        }
        // 1. is the child process still alive? (also reaps the zombie)
        let exited = match self.scrcpy.as_mut().unwrap().try_wait() {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(_) => true,
        };
        if exited {
            let pid = self.scrcpy.as_ref().map(|c| c.id()).unwrap_or(0);
            self.on_mirror_lost(&format!("scrcpy pid {pid} exited"));
            return;
        }
        // 2. alive but its window is gone (compositor restart, X recovery):
        // a windowless scrcpy can never come back on its own — restart it.
        let win_gone = match self.embed.child {
            Some(c) => self.x.window_geometry(c).is_none(),
            None => true, // never attached (covers "window never appeared")
        };
        if win_gone {
            self.embed.forget();
            self.on_mirror_lost("mirror window lost");
        }
    }

    /// The decoder is gone for good: reap what is left, forget the embed, and
    /// arm the respawn ladder. `mirrors` stays true — the watchdog keeps going.
    fn on_mirror_lost(&mut self, reason: &str) {
        let pid = self
            .scrcpy
            .as_ref()
            .map(|c| c.id() as i32)
            .or_else(|| {
                std::fs::read_to_string(SCRCPY_PIDFILE)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
            })
            .unwrap_or(0);
        self.embed.detach(&mut self.x);
        self.embed.forget();
        if let Some(mut c) = self.scrcpy.take() {
            let _ = c.try_wait();
        }
        if pid != 0 {
            let _ = reap(pid, 1500);
        }
        let _ = std::fs::remove_file(SCRCPY_PIDFILE);
        self.watch.arm(reason);
        eprintln!("watchdog: {reason}; respawn scheduled");
        self.ui.status = format!("mirror died ({reason}) — restarting");
        self.dirty = true;
    }

    /// `NOX_TIP=0` turns the tooltips off, for A/B runs and for gates that must
    /// see nothing move while the pointer rests on a button.
    fn tips_on(&self) -> bool {
        std::env::var("NOX_TIP").map(|v| v != "0").unwrap_or(true)
    }

    fn mirror_stop(&mut self) {
        if self.scrcpy.is_none() && self.embed.child.is_none() {
            return;
        }
        let pid = self
            .scrcpy
            .as_ref()
            .map(|c| c.id() as i32)
            .or_else(|| {
                std::fs::read_to_string(SCRCPY_PIDFILE)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
            })
            .unwrap_or(0);
        self.embed.detach(&mut self.x);
        self.embed.forget();
        if let Some(mut c) = self.scrcpy.take() {
            let _ = c.try_wait();
        }
        if !reap(pid, 2500) {
            eprintln!("warning: mirror pid {pid} would not die");
        }
        let _ = std::fs::remove_file(SCRCPY_PIDFILE);
        self.mirrors = false;
        self.ui.status = "mirror stopped".into();
        self.dirty = true;
    }

    // ------------------------------------------------------------ drawing

    fn redraw(&mut self) {
        let l = self.layout();
        let (w, h) = (l.window.w, l.window.h);
        let pix = self.x.framebuffer(w as u16, h as u16);
        let mut p = Painter::new(pix, w, h);
        let items = self.q.items.clone();
        let hot = self.dnd.hovering();
        self.ui.draw(&mut p, &mut self.fonts, &l, &items, hot);
        // the two data cards are painted from live state, after the chrome pass
        let mut pairs = self.status.pairs();
        // while the watchdog is waiting to respawn, say so on the card (and
        // drop the least-critical row so the card stays at its six-row budget)
        if let Some(row) = self.watch.row() {
            if pairs.len() >= 6 {
                pairs.pop();
            }
            pairs.insert(0, ("mirror".into(), row));
        }
        ui::draw_status(&mut p, &mut self.fonts, l.cards.status, &pairs);
        let view = ui::ConsoleView {
            lines: self.console.lines(),
            input: self.console.input(),
            cursor: self.console.cursor(),
            prompt: self.console.prompt(),
            scroll: self.console.scroll_offset(),
            focus: self.ui.console_focus,
        };
        ui::draw_console(&mut p, &mut self.fonts, l.cards.console, &view);
        self.x.present(self.win);
        self.embed.refit(&mut self.x, l.video);
        self.dirty = false;
        self.paint_tooltip(&l);
    }

    /// Paint (or take down) the tooltip overlay. The chrome pass above has
    /// already been blitted to the X server, so it is safe to re-point the
    /// shared framebuffer at the tooltip's much smaller size for this pass.
    fn paint_tooltip(&mut self, l: &ui::Layout) {
        let now = std::time::Instant::now();
        // never over a live drag: a tab that follows the pointer is noise, and
        // during a window move the whole layout is sliding around
        let tip = if self.tips_on() && self.drag.is_none() && !self.dnd.hovering() {
            self.ui.take_tooltip(l, now, &mut self.fonts)
        } else {
            self.ui.forget_tip(now);
            None
        };
        let Some(t) = tip else {
            if self.tip_mapped {
                self.x.unmap(self.tip_win);
                self.tip_mapped = false;
            }
            return;
        };
        let (tw, th) = (t.at.w, t.at.h);
        let pix = self.x.framebuffer(tw as u16, th as u16);
        let mut p = Painter::new(pix, tw, th);
        ui::tip_paint(&mut p, &mut self.fonts, Rect::new(0, 0, tw, th), t.title, &t.hint);
        self.x.move_resize(self.tip_win, t.at);
        if !self.tip_mapped {
            self.x.raise_above(self.tip_win);
            self.x.map(self.tip_win);
            self.tip_mapped = true;
        }
        self.x.present(self.tip_win);
    }

    /// Paint the settings panel, if it is open. Same SHM framebuffer as the
    /// chrome and the tooltip, re-pointed at the panel's size for this pass.
    fn paint_settings(&mut self) {
        self.settings_dirty = false;
        if !self.settings.open || !self.settings_mapped {
            return;
        }
        let (w, h) = settings::fixed_size();
        let pack = self.ui.pack.clone();
        let pix = self.x.framebuffer(w as u16, h as u16);
        let mut p = Painter::new(pix, w, h);
        self.settings.draw(&mut p, &mut self.fonts, &pack);
        self.x.present(self.settings_win);
    }

    /// Map or unmap the panel. Mapping is what "pop out" means: the window is
    /// a real managed toplevel, so it can hang outside the chrome's bounds.
    fn panel_set_open(&mut self, open: bool) {
        if self.settings.open == open {
            return;
        }
        self.settings.open = open;
        self.settings.hover = None;
        if open {
            self.x.map(self.settings_win);
            self.x.move_resize(self.settings_win, self.settings_rect);
            self.settings_mapped = true;
            self.settings_dirty = true;
        } else {
            self.x.unmap(self.settings_win);
            self.settings_mapped = false;
        }
        eprintln!(
            "settings: {} window=0x{:x} pack={}",
            if open { "open" } else { "closed" },
            self.settings_win,
            self.ui.pack
        );
        self.dirty = true;
    }

    /// A click inside the panel.
    fn panel_click(&mut self, x: i32, y: i32) {
        match self.settings.hit(x, y) {
            settings::SAct::Pick(p) => {
                if !self.ui.set_pack(p) {
                    return;
                }
                match write_pack_conf(p) {
                    Ok(()) => eprintln!("icons: pack={p} (saved)"),
                    Err(e) => eprintln!("icons: pack={p} (not saved: {e})"),
                }
                // the rails re-cut immediately, and the panel's tick + preview
                // follow the selection
                self.dirty = true;
                self.settings_dirty = true;
            }
            settings::SAct::Done => self.panel_set_open(false),
            settings::SAct::None => {}
        }
    }

    // ------------------------------------------------------ carousel panel

    #[cfg(feature = "ig-carousel")]
    fn ig_refresh(&mut self) {
        let rows = ig_rows(&ig_watch_root());
        let n = rows.len();
        let bad = rows.iter().filter(|r| !r.ok).count();
        let posted = rows.iter().filter(|r| r.posted).count();
        self.ig.set_rows(rows);
        let plural = |k: usize, word: &str| {
            if k == 1 {
                format!("{k} {word}")
            } else {
                format!("{k} {word}s")
            }
        };
        self.ig.push_log(format!(
            "scanned {}: {}, {} with errors, {} posted",
            ig_watch_root(),
            plural(n, "bundle"),
            bad,
            posted
        ));
        self.ig_dirty = true;
    }

    /// Map or unmap the carousel panel, and rescan on open.
    #[cfg(feature = "ig-carousel")]
    fn ig_set_open(&mut self, open: bool) {
        if self.ig.open == open {
            return;
        }
        self.ig.open = open;
        self.ig.hover = None;
        if open {
            self.ig_refresh();
            self.x.map(self.ig_win);
            self.x.move_resize(self.ig_win, self.ig_rect);
            self.ig_mapped = true;
            self.ig_dirty = true;
        } else {
            self.x.unmap(self.ig_win);
            self.ig_mapped = false;
        }
        eprintln!(
            "carousel: {} window=0x{:x} bundles={} dry_run={}",
            if open { "open" } else { "closed" },
            self.ig_win,
            self.ig.rows.len(),
            self.ig.dry_run
        );
    }

    /// A click inside the carousel panel.
    #[cfg(feature = "ig-carousel")]
    fn ig_click(&mut self, x: i32, y: i32) {
        match self.ig.hit(x, y) {
            igpost::IAct::Close => self.ig_set_open(false),
            igpost::IAct::Refresh => self.ig_refresh(),
            igpost::IAct::Select(i) => {
                if i != self.ig.sel && i < self.ig.rows.len() {
                    self.ig.sel = i;
                    self.ig_dirty = true;
                }
            }
            igpost::IAct::DryRun => {
                self.ig.dry_run = !self.ig.dry_run;
                self.ig.push_log(if self.ig.dry_run {
                    "dry-run on: nothing is sent to the phone".to_string()
                } else {
                    "dry-run off: a post really posts".to_string()
                });
                self.ig_dirty = true;
            }
            igpost::IAct::AllowSwitch => {
                self.ig.allow_switch = !self.ig.allow_switch;
                self.ig.push_log(if self.ig.allow_switch {
                    "switch-user allowed: a run may move the phone to the bundle's user"
                        .to_string()
                } else {
                    "switch-user blocked: runs stay in the profile the phone is on".to_string()
                });
                self.ig_dirty = true;
            }
            igpost::IAct::Stage => self.ig_start(false),
            igpost::IAct::Post => self.ig_start(true),
            igpost::IAct::None => {}
        }
    }

    /// Start a job on a worker thread. The UI thread only copies the row's
    /// directory: loading, validating and every adb call happen over there.
    #[cfg(feature = "ig-carousel")]
    fn ig_start(&mut self, post: bool) {
        if self.ig.busy {
            self.ig.push_log("busy: one job at a time");
            self.ig_dirty = true;
            return;
        }
        let Some(row) = self.ig.selected().cloned() else {
            self.ig.push_log("select a bundle first");
            self.ig_dirty = true;
            return;
        };
        if !row.ok && post {
            self.ig.push_log(format!("{}: fix the errors first", row.id));
            self.ig_dirty = true;
            return;
        }
        let dry = self.ig.dry_run;
        // Only an explicit NOX_IG_USER may switch the phone's profile. Without
        // one the run stays on the user the mirror is showing.
        let user = std::env::var("NOX_IG_USER").ok().filter(|s| !s.is_empty());
        let current = self.ui.user.trim_start_matches('U').to_string();
        self.ig.push_log(format!(
            "{} {} ({})",
            if post { "post" } else { "stage" },
            row.id,
            if dry { "dry-run" } else { "live" }
        ));
        self.ig.busy = true;
        self.ig_dirty = true;
        let (tx, rx) = mpsc::channel();
        self.ig_rx = Some(rx);
        let dir = row.dir.clone();
        let allow_switch = user.is_some() || self.ig.allow_switch;
        std::thread::spawn(move || {
            let tx_line = tx.clone();
            let mut sink = move |s: String| {
                let _ = tx_line.send(IgMsg::Line(s));
            };
            let r = ig_job(dir, user, post, dry, allow_switch, &current, &mut sink);
            let _ = tx.send(IgMsg::Done(r));
        });
    }

    /// Drain the job channel. Non-blocking; false when nothing arrived.
    #[cfg(feature = "ig-carousel")]
    fn pump_ig(&mut self) -> bool {
        let Some(rx) = self.ig_rx.take() else {
            return false;
        };
        let mut changed = false;
        let mut done = false;
        loop {
            match rx.try_recv() {
                Ok(IgMsg::Line(l)) => {
                    self.ig.push_log(l);
                    changed = true;
                }
                Ok(IgMsg::Done(r)) => {
                    match r {
                        Ok(s) => self.ig.push_log(s),
                        Err(e) => self.ig.push_log(format!("error: {e}")),
                    }
                    self.ig.busy = false;
                    done = true;
                    changed = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // the worker died without a report: never leave it "busy"
                    self.ig.busy = false;
                    done = true;
                    changed = true;
                    break;
                }
            }
        }
        if !done {
            self.ig_rx = Some(rx);
        } else {
            // a post writes `.nox-posted`: rescan so the badges tell the truth
            let rows = ig_rows(&ig_watch_root());
            self.ig.set_rows(rows);
        }
        if changed {
            self.ig_dirty = true;
        }
        changed
    }

    /// Paint the carousel panel, if it is open. Same SHM framebuffer pass as
    /// the settings panel, pointed at this window's size.
    #[cfg(feature = "ig-carousel")]
    fn paint_ig(&mut self) {
        self.ig_dirty = false;
        if !self.ig.open || !self.ig_mapped {
            return;
        }
        let (w, h) = igpost::fixed_size();
        let pix = self.x.framebuffer(w as u16, h as u16);
        let mut p = Painter::new(pix, w, h);
        self.ig.draw(&mut p, &mut self.fonts);
        self.x.present(self.ig_win);
    }

    // ------------------------------------------------------------ console

    /// Drain the two worker channels: device snapshots and console output.
    /// Called once per loop iteration; never blocks.
    fn pump_channels(&mut self) {
        let mut changed = false;
        loop {
            match self.status_rx.try_recv() {
                Ok((snap, dev)) => {
                    self.status = snap;
                    if dev.0 > 0 && dev.1 > 0 {
                        self.dev = dev;
                    }
                    changed = true;
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        let mut finished = false;
        if let Some(rx) = &self.cmd_rx {
            loop {
                match rx.try_recv() {
                    Ok(Some(line)) => {
                        self.console.push(line);
                        changed = true;
                    }
                    Ok(None) | Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        if finished {
            self.cmd_rx = None;
            self.console.set_running(false);
            changed = true;
        }
        #[cfg(feature = "ig-carousel")]
        if self.pump_ig() {
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
    }

    /// Hand the typed line to a worker: `adb shell <cmd>`, output streamed back
    /// into the console. The UI thread never spawns a process.
    fn run_console_command(&mut self, cmd: String) {
        if self.console.is_running() {
            self.console.push("busy: a command is still running");
            self.dirty = true;
            return;
        }
        self.console.push(format!("$ {cmd}"));
        self.console.set_running(true);
        let (tx, rx) = mpsc::channel();
        self.cmd_rx = Some(rx);
        let cfg = self.cfg.clone();
        std::thread::spawn(move || {
            match transfer::shell(&cfg, &cmd) {
                Ok(out) => {
                    let mut n = 0usize;
                    for line in out.lines() {
                        if n >= 400 {
                            let _ = tx.send(Some("… output truncated".to_string()));
                            break;
                        }
                        let _ = tx.send(Some(line.trim_end().to_string()));
                        n += 1;
                    }
                    if n == 0 {
                        let _ = tx.send(Some("(no output)".to_string()));
                    }
                }
                Err(e) => {
                    let _ = tx.send(Some(format!("error: {e}")));
                }
            }
            let _ = tx.send(None);
        });
        self.dirty = true;
    }

    /// Focus (or release) the console's input line. Taking the keyboard grab is
    /// what makes typing land here instead of in the mirror; it is released on
    /// any click outside the card and on Esc.
    fn set_console_focus(&mut self, on: bool) {
        if self.ui.console_focus == on {
            return;
        }
        self.ui.console_focus = on;
        if on {
            self.x.focus(self.win);
            if !self.x.grab_keyboard(self.win) {
                eprintln!("console: keyboard grab refused");
            }
        } else {
            self.x.ungrab_keyboard();
        }
        self.dirty = true;
    }

    /// A click on the mirror while the probe is armed: log the recipe line.
    fn probe_click(&mut self, px: i32, py: i32) {
        let v = self.layout().video;
        let (dw, dh) = self.dev;
        match probe::device_of(v, dw, dh, px, py) {
            Some(t) => {
                self.console.push(probe::recipe_line(&t));
                self.ui.status = format!("probe: tap {} {}", t.x, t.y);
            }
            None => {
                self.console
                    .push(format!("probe: device size unknown ({dw}x{dh}) - is adb up?"));
                self.ui.status = "probe: no device size".into();
            }
        }
        self.dirty = true;
    }

    fn set_tray(&mut self, open: bool) {
        self.ui.tray_open = open;
        // the layout just changed under the pointer: take the tip down and make
        // the next one wait for a fresh dwell
        self.ui.forget_tip(std::time::Instant::now());
        let (w, h) = self.ui.window_size(self.base_w, self.base_h, self.tray_w);
        self.geo = Rect::new(self.x0, self.y0, w, h);
        self.x.move_resize(self.win, self.geo);
        if open {
            eprintln!(
                "tray: open window={}x{}+{}+{} queue={}",
                w,
                h,
                self.x0,
                self.y0,
                self.q.items.len()
            );
        } else {
            eprintln!("tray: closed window={w}x{h}+{}+{}", self.x0, self.y0);
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------ actions

    fn act(&mut self, a: Action) {
        match a {
            Action::None => {}
            Action::Quit => STOP.store(true, Ordering::SeqCst),
            Action::Mirror => {
                if self.mirrors {
                    self.mirror_stop();
                } else if let Err(e) = self.mirror_start() {
                    eprintln!("mirror: {e}");
                }
            }
            Action::Transfers => {
                let open = !self.ui.tray_open;
                self.set_tray(open);
            }
            Action::Probe => {
                if self.ui.probe {
                    self.ui.probe = false;
                    self.x.ungrab_pointer();
                    self.ui.status = "probe off".into();
                } else if self.x.grab_pointer(self.win) {
                    self.ui.probe = true;
                    self.ui.status = "probe armed: click the mirror to log tap(x,y)".into();
                } else {
                    self.ui.probe = false;
                    self.ui.status = "probe: pointer grab refused".into();
                    eprintln!("probe: pointer grab refused");
                }
                self.dirty = true;
            }
            Action::ArmIg => {
                self.ui.arm_ig = !self.ui.arm_ig;
                self.q.share_after = self.ui.arm_ig;
                self.dirty = true;
            }
            Action::ClearDone => {
                self.q.clear_done();
                self.dirty = true;
            }
            Action::RemoveRow(i) => {
                self.q.remove(i);
                self.dirty = true;
            }
            Action::ShareRow(i) => {
                let tx = self.q.sender();
                let cfg = self.cfg.clone();
                self.q.share(cfg, i, tx);
                self.ui.status = format!("sharing row {i}");
                self.dirty = true;
            }
            Action::Settings => {
                let open = !self.settings.open;
                self.panel_set_open(open);
            }
            Action::IgPost => {
                #[cfg(feature = "ig-carousel")]
                {
                    let open = !self.ig.open;
                    self.ig_set_open(open);
                }
            }
            Action::DragStart => {}
            other => {
                // device verbs: never on this thread
                let cfg = self.cfg.clone();
                std::thread::spawn(move || {
                    let r = match other {
                        Action::Power => transfer::key(&cfg, 26),
                        Action::VolUp => transfer::key(&cfg, 24),
                        Action::VolDown => transfer::key(&cfg, 25),
                        Action::Mute => transfer::key(&cfg, 164),
                        Action::Home => transfer::key(&cfg, 3),
                        Action::Back => transfer::key(&cfg, 4),
                        Action::Recents => transfer::key(&cfg, 187),
                        Action::TypeInput => Ok(String::new()),
                        Action::Rotate => transfer::key(&cfg, 81),
                        Action::ScreenOff => transfer::screen_off(&cfg),
                        _ => Ok(String::new()),
                    };
                    if let Err(e) = r {
                        eprintln!("device verb {other:?}: {e}");
                    }
                });
            }
        }
    }

    // -------------------------------------------------------------- loop

    fn run(&mut self) -> Result<(), String> {
        let mut last_geo = std::time::Instant::now();
        let mut last_watch = std::time::Instant::now();
        loop {
            if STOP.load(Ordering::SeqCst) {
                return Ok(());
            }
            let mut got = false;
            while let Some(ev) = self.x.poll() {
                got = true;
                self.on_event(ev);
            }
            if self.q.poll() {
                self.dirty = true;
            }
            self.pump_channels();
            // decoder watchdog: notice a dead mirror and respawn it. Cheap
            // enough for every tick; the expensive parts only run on death.
            if last_watch.elapsed().as_millis() >= WATCH_TICK_MS as u128 {
                last_watch = std::time::Instant::now();
                self.watch_sweep();
            }
            // a still hover produces no X events, so the dwell has to wake the
            // loop itself. Never while dragging: the tooltip is suppressed then
            // and this would spin a repaint every 8 ms.
            let tips_ok = self.tips_on() && self.drag.is_none() && !self.dnd.hovering();
            if tips_ok && self.ui.tip_pending(std::time::Instant::now()) {
                self.dirty = true;
            }
            if self.dirty {
                self.redraw();
            }
            if self.settings_dirty {
                self.paint_settings();
            }
            #[cfg(feature = "ig-carousel")]
            if self.ig_dirty {
                self.paint_ig();
            }
            // cheap geometry watch: catches the compositor moving us, and is a
            // socket read, not a fork
            if last_geo.elapsed().as_millis() > 3000 {
                last_geo = std::time::Instant::now();
                if let Some(g) = self.x.window_geometry(self.win) {
                    if g.w != self.geo.w || g.h != self.geo.h {
                        self.dirty = true;
                    }
                }
                if !self.embed.attached() && self.mirrors {
                    let at = self.layout().video;
                    let _ = self.embed.attach(&mut self.x, self.win, at);
                    // the reparent puts the video on top of our children: the
                    // tooltip has to go back above it or a tip over the video
                    // would be covered
                    self.x.raise_above(self.tip_win);
                    self.dirty = true;
                }
                // a child that died (scrcpy restarted, compositor unmapped it)
                // must be forgotten here, otherwise attached() stays true and the
                // re-attach above never fires
                if let Some(c) = self.embed.child {
                    if self.x.window_geometry(c).is_none() {
                        self.embed.forget();
                        self.ui.status = "mirror window lost".into();
                        eprintln!("embed: mirror window 0x{c:x} is gone, will re-attach");
                        self.dirty = true;
                    }
                }
            }
            if !got {
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        }
    }

    fn on_event(&mut self, ev: Event) {
        if let Some(paths) = self.dnd.handle(&mut self.x, &ev) {
            if !paths.is_empty() {
                eprintln!("dnd: drop {} item(s): {:?}", paths.len(), paths);
                let cfg = self.cfg.clone();
                self.q.add(cfg, &paths, self.ui.arm_ig);
                eprintln!("queue: +{} ({} total)", paths.len(), self.q.items.len());
                self.set_tray(true);
                self.ui.status = format!("queued {}", paths.len());
                self.dirty = true;
            }
        }
        match ev {
            Event::Expose(e) => {
                // every one of our toplevels raises Expose; route it by window
                #[cfg(feature = "ig-carousel")]
                if e.window == self.ig_win {
                    self.ig_dirty = true;
                    return;
                }
                if e.window == self.settings_win {
                    self.settings_dirty = true;
                } else {
                    self.dirty = true;
                }
            }
            Event::ConfigureNotify(c) => {
                // our own window only: the video child and the tooltip window
                // are children of ours, and their reconfiguration mirrors back
                // to us as events carrying *their* position. The panel places
                // itself and never resizes, so it is not tracked.
                if c.window == self.settings_win {
                    return;
                }
                if c.window != self.win {
                    return;
                }
                self.geo = Rect::new(c.x as i32, c.y as i32, c.width as i32, c.height as i32);
                self.x0 = c.x as i32;
                self.y0 = c.y as i32;
                // Settle: Hyprland may auto-place a floating window when it is
                // mapped and then ignore the geometry it was created with - it
                // dodges whatever is on the workspace at that moment, and a
                // scrcpy window that is still dying is enough to push us
                // aside. For the first couple of seconds we push the target
                // back; after that the window is the user's to move.
                if std::time::Instant::now() < self.settle_until && self.settle_tries < 8 {
                    let want = self.target;
                    if (c.x as i32, c.y as i32, c.width as i32, c.height as i32)
                        != (want.x, want.y, want.w, want.h)
                    {
                        self.settle_tries += 1;
                        self.x0 = want.x;
                        self.y0 = want.y;
                        self.geo = want;
                        self.x.move_resize(self.win, want);
                    }
                }
                self.dirty = true;
            }
            Event::MotionNotify(m) => {
                // each panel is its own window: its coordinates are its own
                #[cfg(feature = "ig-carousel")]
                if m.event == self.ig_win {
                    if self.ig.hover_at(m.event_x as i32, m.event_y as i32) {
                        self.ig_dirty = true;
                    }
                    return;
                }
                if m.event == self.settings_win {
                    if self.settings.hover_at(m.event_x as i32, m.event_y as i32) {
                        self.settings_dirty = true;
                    }
                    return;
                }
                let a = self.ui.hit(
                    &self.layout(),
                    m.event_x as i32,
                    m.event_y as i32,
                    self.q.items.len(),
                );
                if self.ui.note_hover(Some(a), std::time::Instant::now()) {
                    self.dirty = true;
                }
                if let Some((px, py, wx, wy)) = self.drag {
                    self.x0 = wx + (m.root_x as i32 - px);
                    self.y0 = wy + (m.root_y as i32 - py);
                    let g = Rect::new(self.x0, self.y0, self.geo.w, self.geo.h);
                    self.x.move_resize(self.win, g);
                    self.geo = g;
                }
            }
            Event::ButtonPress(b) => {
                #[cfg(feature = "ig-carousel")]
                if b.event == self.ig_win {
                    self.ig_click(b.event_x as i32, b.event_y as i32);
                    return;
                }
                if b.event == self.settings_win {
                    self.panel_click(b.event_x as i32, b.event_y as i32);
                    return;
                }
                let l = self.layout();
                let (px, py) = (b.event_x as i32, b.event_y as i32);
                // wheel over the console scrolls its scrollback (4 = up)
                if b.detail == 4 || b.detail == 5 {
                    if l.cards.console.contains(px, py) {
                        self.console.scroll(if b.detail == 4 { 3 } else { -3 });
                        self.dirty = true;
                        return;
                    }
                }
                // armed probe: a click on the mirror is a coordinate pick, never
                // a touch - the phone stays untouched while the grab is held
                if self.ui.probe && l.video.contains(px, py) {
                    self.ui.forget_tip(std::time::Instant::now());
                    self.probe_click(px, py);
                    return;
                }
                // keyboard focus follows the console card
                let wants_keys = l.cards.console.contains(px, py);
                if wants_keys != self.ui.console_focus {
                    self.set_console_focus(wants_keys);
                }
                let a = self.ui.hit(&l, px, py, self.q.items.len());
                // the click is the answer: drop the tooltip until the pointer
                // rests on something again
                self.ui.forget_tip(std::time::Instant::now());
                if a == Action::DragStart {
                    self.drag = Some((
                        b.root_x as i32,
                        b.root_y as i32,
                        self.x0,
                        self.y0,
                    ));
                } else {
                    self.act(a);
                }
            }
            Event::ButtonRelease(_) => self.drag = None,
            Event::LeaveNotify(lv) => {
                #[cfg(feature = "ig-carousel")]
                if lv.event == self.ig_win {
                    if self.ig.hover_at(-1, -1) {
                        self.ig_dirty = true;
                    }
                    return;
                }
                if lv.event == self.settings_win {
                    // leaving the panel un-highlights the row under the pointer
                    if self.settings.hover_at(-1, -1) {
                        self.settings_dirty = true;
                    }
                    return;
                }
                // Leaving for one of our own children (the video, or the tooltip
                // overlay itself) must not drop the hover, or a tip whose corner
                // reaches the pointer would hide and reappear forever.
                let inside_tip = self.ui.tip_at().map_or(false, |t| {
                    let (px, py) = (lv.root_x as i32, lv.root_y as i32);
                    px >= t.x && px < t.right() && py >= t.y && py < t.bottom()
                });
                if !inside_tip && self.ui.note_hover(None, std::time::Instant::now()) {
                    self.dirty = true;
                }
            }
            Event::KeyPress(k) => {
                if k.event != self.win || !self.ui.console_focus {
                    return;
                }
                // arrows / Home / End / Delete first: they are named, not chars
                if let Some(name) = self.x.key_name(k.detail, u16::from(k.state)) {
                    match name {
                        "Left" => self.console.left(),
                        "Right" => self.console.right(),
                        "Home" => self.console.home(),
                        "End" => self.console.end(),
                        "Up" => self.console.history_prev(),
                        "Down" => self.console.history_next(),
                        "Delete" => self.console.delete(),
                        _ => {}
                    }
                    self.dirty = true;
                    return;
                }
                let Some(c) = self.x.key_char(k.detail, u16::from(k.state)) else {
                    return;
                };
                match c {
                    '\n' => {
                        if let Some(cmd) = self.console.submit() {
                            self.run_console_command(cmd);
                        }
                    }
                    '\u{8}' => self.console.backspace(),
                    '\u{1b}' => self.set_console_focus(false),
                    '\t' => {}
                    c => self.console.insert(c),
                }
                self.dirty = true;
            }
            Event::KeyRelease(_) => {}
            Event::ClientMessage(_) => {}
            _ => {}
        }
    }
}

fn write_gui_pidfile() {
    // A PID file naming a live process other than us is a warning; naming a
    // dead one is stale (crash, compositor restart, power cut) — remove it so
    // the next launch does not have to `pgrep` to find out what it is looking at.
    if let Ok(s) = std::fs::read_to_string(GUI_PIDFILE) {
        if let Ok(pid) = s.trim().parse::<i32>() {
            if pid != std::process::id() as i32 && pid_alive(pid) {
                eprintln!(
                    "warning: {GUI_PIDFILE} names live pid {pid}; another nox-rs may already be running"
                );
            } else {
                let _ = std::fs::remove_file(GUI_PIDFILE);
            }
        }
    }
    let _ = std::fs::write(GUI_PIDFILE, std::process::id().to_string());
}

fn remove_gui_pidfile() {
    if let Ok(s) = std::fs::read_to_string(GUI_PIDFILE) {
        if s.trim() == std::process::id().to_string() {
            let _ = std::fs::remove_file(GUI_PIDFILE);
        }
    }
}

fn main() {
    let h = on_signal as extern "C" fn(libc::c_int);
    unsafe {
        libc::signal(libc::SIGTERM, h as libc::sighandler_t);
        libc::signal(libc::SIGINT, h as libc::sighandler_t);
        libc::signal(libc::SIGHUP, h as libc::sighandler_t);
    }
    if std::env::var("NOX_SWEEP").map(|v| v != "0").unwrap_or(true) {
        let n = sweep_orphans();
        if n > 0 {
            eprintln!("swept {n} orphaned scrcpy process(es)");
        }
    }
    write_gui_pidfile();

    let mut app = match App::new() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("nox-rs: {e}");
            remove_gui_pidfile();
            std::process::exit(1);
        }
    };
    if let Err(e) = app.mirror_start() {
        eprintln!("nox-rs: mirror: {e}");
    }
    let r = app.run();

    // teardown: reap the decoder, release the child, drop the shared memory
    if app.mirrors {
        app.mirror_stop();
    }
    app.x.shm_cleanup();
    remove_gui_pidfile();
    if let Err(e) = r {
        eprintln!("nox-rs: {e}");
        std::process::exit(1);
    }
    let _ = LOG;
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[test]
    fn backoff_ladder_doubles_then_caps() {
        let mut w = Watch::default();
        let mut expected = [2_000u64, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000, 60_000];
        for ms in expected.iter_mut() {
            w.arm("scrcpy exited");
            let (at, _) = w.next_try.as_ref().expect("armed");
            let got = at.duration_since(std::time::Instant::now()).as_millis() as u64;
            // allow a millisecond of scheduling slop
            assert!(
                got + 5 >= *ms && got <= *ms + 5,
                "attempt {}: expected ~{ms}ms, got {got}ms",
                w.attempts
            );
            *ms = got;
        }
    }

    #[test]
    fn healthy_clears_the_ladder() {
        let mut w = Watch::default();
        w.arm("scrcpy exited");
        w.arm("scrcpy exited");
        assert!(w.row().is_some());
        w.healthy();
        assert!(w.row().is_none());
        assert_eq!(w.attempts, 0);
    }

    #[test]
    fn row_names_the_reason_and_counts_down() {
        let mut w = Watch::default();
        w.arm("scrcpy pid 1234 exited");
        let row = w.row().expect("degraded");
        assert!(row.contains("DEAD"), "{row}");
        assert!(row.contains("scrcpy pid 1234"), "{row}");
    }

    #[test]
    fn healthy_row_is_silent() {
        assert!(Watch::default().row().is_none());
    }
}
