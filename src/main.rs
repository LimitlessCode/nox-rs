//! nox-rs: the chrome, the lifecycle and the event loop.
//!
//! Architecture: one Hyprland-managed X11 toplevel drawn from a single SHM
//! framebuffer. scrcpy keeps doing the video decode (SDL forced onto X11) and
//! its window is reparented into ours as a child, so it renders on top of our
//! pixels. Nothing on this thread may fork/exec or block: the compositor is
//! queried over its IPC socket and every adb call lives on a worker thread.
use nox_rs::{dnd, embed, hypr, queue, render, transfer, types, ui, x11};

use render::{Fonts, Painter};
use types::{Action, Rect};
use x11::X;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use x11rb::protocol::xproto::Window;
use x11rb::protocol::Event;

const SCRCPY_PIDFILE: &str = "/tmp/nox-scrcpy.pid";
const GUI_PIDFILE: &str = "/tmp/nox.pid";
const LOG: &str = "/tmp/nox-rs.log";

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
    /// the tooltip overlay: our own child window, raised above the video
    tip_win: Window,
    tip_mapped: bool,
}

impl App {
    fn new() -> Result<App, String> {
        let cfg = Arc::new(transfer::Cfg::from_env());
        let title = std::env::var("NOX_TITLE").unwrap_or_else(|_| "PIXELNOX".into());
        let base_h = env_i("NOX_HEIGHT", 982);
        let pad = ui::PAD;
        let vh = base_h - 2 * pad;
        let vw = ((vh as f64) * (1440.0 / 2960.0)).round() as i32;
        let base_w = 2 * (pad + ui::STRIP + ui::GAP) + vw;
        let tray_w = env_i("NOX_TRAY_W", 300);

        let mut x = X::connect()?;
        // Hyprland must float us (a tiling compositor would tile a plain toplevel)
        let rule = hypr::apply_float_rules(&title);
        if x.verbose {
            println!("hypr rules: {:?}", rule);
        }
        let win = x.new_window(&title, "pixel-nox", base_w as u16, base_h as u16)?;

        // place: centred in the compositor's usable area, never under waybar
        let (mon_w, mon_h, top) = hypr::workarea()
            .map(|(_, t, _, _, w, h)| (w, h, t))
            .unwrap_or((x.sw as i32, x.sh as i32, 0));
        let x0 = ((mon_w - base_w) / 2).max(0);
        let y0 = (top + ((mon_h - top) - base_h).max(0) / 2).max(top);
        x.move_resize(win, Rect::new(x0, y0, base_w, base_h));
        x.map(win);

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
        ui.user = format!(
            "U{}",
            transfer::current_user(&cfg).unwrap_or_else(|_| "?".into())
        );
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
            geo: Rect::new(x0, y0, base_w, base_h),
            drag: None,
            mirrors: false,
            tip_win,
            tip_mapped: false,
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
        let at = self.layout().video;
        // wait for the SDL window, then reparent it into our toplevel
        match self.embed.wait(&self.x, 6000) {
            Some(_) => {
                match self.embed.attach(&mut self.x, self.win, at) {
                    Ok(()) => {
                        self.ui.status = "mirror attached".into();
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
            Event::Expose(_) => self.dirty = true,
            Event::ConfigureNotify(c) => {
                // our own window only: the video child and the tooltip window
                // are children of ours, and their reconfiguration mirrors back
                // to us as events carrying *their* position
                if c.window != self.win {
                    return;
                }
                self.geo = Rect::new(c.x as i32, c.y as i32, c.width as i32, c.height as i32);
                self.x0 = c.x as i32;
                self.y0 = c.y as i32;
                self.dirty = true;
            }
            Event::MotionNotify(m) => {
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
                let l = self.layout();
                let a = self.ui.hit(&l, b.event_x as i32, b.event_y as i32, self.q.items.len());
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
            Event::ClientMessage(_) => {}
            _ => {}
        }
    }
}

fn write_gui_pidfile() {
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
