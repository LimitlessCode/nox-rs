//! Embedding the foreign scrcpy (SDL/X11) window into our toplevel.
//!
//! Owner: w1. This is a working base - harden it (bar-aware placement, follow,
//! re-attach after a lost child, verification) rather than starting over.
use crate::types::Rect;
use crate::x11::X;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
};
use std::time::{Duration, Instant};

pub struct Embed {
    pub title: String,
    pub child: Option<Window>,
    pub vw: u16,
    pub vh: u16,
    /// last known good child rect, window-relative
    pub at: Rect,
}

impl Embed {
    pub fn new(title: &str, vw: u16, vh: u16) -> Self {
        Embed {
            title: title.to_string(),
            child: None,
            vw,
            vh,
            at: Rect::default(),
        }
    }

    /// Find the mirror's X11 window: SDL sets WM_CLASS, which is the reliable
    /// signal (the title can be rewritten by the compositor).
    pub fn find(&self, x: &X) -> Option<Window> {
        for w in x.query_tree() {
            if Some(w) == self.child {
                continue;
            }
            let cls = x.class_of(w).to_lowercase();
            // never grab our own chrome
            if cls == "pixel-nox" || cls == "pixel-nox-rs" {
                continue;
            }
            if cls == "scrcpy" || cls == self.title.to_lowercase() {
                return Some(w);
            }
            if x.title_of(w) == self.title {
                return Some(w);
            }
        }
        None
    }

    /// Poll for the window for up to `ms` milliseconds.
    pub fn wait(&mut self, x: &X, ms: u64) -> Option<Window> {
        let deadline = Instant::now() + Duration::from_millis(ms);
        loop {
            if let Some(w) = self.find(x) {
                return Some(w);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Reparent the mirror into `parent` and size it to the layout's video rect.
    pub fn attach(&mut self, x: &mut X, parent: Window, at: Rect) -> Result<(), String> {
        let Some(child) = self.find(x) else {
            return Err("mirror window not found".into());
        };
        self.attach_window(x, parent, child, at)
    }

    pub fn attach_window(
        &mut self,
        x: &mut X,
        parent: Window,
        child: Window,
        at: Rect,
    ) -> Result<(), String> {
        // The toplevel selects SubstructureNotify, which also mirrors every
        // child reconfiguration back to it as a ConfigureNotify whose x/y are
        // the *child's* parent-relative position. The UI treats any
        // ConfigureNotify as "we moved", so reparenting the video would
        // overwrite its stored position with the video inset and a later tray
        // or drag would teleport the whole window there. Embed tracks both
        // geometries with explicit queries, so the child mirror is not needed.
        self.quiet_substructure(x, parent);
        // Reparent only. X coalesces a reparent plus a resize in one breath and
        // then applies the position in root coordinates, which parks the child
        // one container-origin off; the reparent's own x/y are honoured.
        // reparent() waits for the server (check()), so the clear below really
        // lands before the resize.
        x.reparent(child, parent, at.x as i16, at.y as i16)?;
        // SDL registers itself as an XDND drop target; if we leave that in place
        // a drop on the video is accepted by SDL and silently dropped instead of
        // reaching our window. Clear it before the resize request is queued.
        x.clear_dnd_target(child);
        self.child = Some(child);
        self.at = at;
        self.refit(x, at);
        Ok(())
    }

    /// Drop our own SubstructureNotify subscription on `parent` (best effort).
    /// Keeps every other selected event bit untouched.
    fn quiet_substructure(&self, x: &mut X, parent: Window) {
        let attrs = x
            .conn
            .get_window_attributes(parent)
            .ok()
            .and_then(|c| c.reply().ok());
        let Some(attrs) = attrs else { return };
        let bits = u32::from(attrs.your_event_mask) & !u32::from(EventMask::SUBSTRUCTURE_NOTIFY);
        let _ = x.conn.change_window_attributes(
            parent,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::from(bits)),
        );
        let _ = x.conn.flush();
    }

    /// Force the child to the layout's video rect (separate request, see above).
    /// Runs on every redraw, so it is a no-op once the child already matches.
    pub fn refit(&mut self, x: &mut X, at: Rect) {
        let Some(c) = self.child else { return };
        // The compositor (or scrcpy restarting) can take the child away; forget
        // it so the 3 s tick in main sees attached() == false and re-attaches.
        let Some(g) = x.window_geometry(c) else {
            self.child = None;
            return;
        };
        if g.x == at.x && g.y == at.y && g.w == self.vw as i32 && g.h == self.vh as i32 {
            self.at = at;
            return;
        }
        let _ = x.conn.configure_window(
            c,
            &x11rb::protocol::xproto::ConfigureWindowAux::new()
                .x(at.x)
                .y(at.y)
                .width(self.vw as u32)
                .height(self.vh as u32),
        );
        let _ = x.conn.flush();
        // re-assert that SDL is not the drop target for a drag over the video
        x.clear_dnd_target(c);
        self.at = at;
    }

    /// True when the child really is where the layout wants it (window-relative
    /// geometry from the server; absolute coordinates are unreliable here).
    pub fn verify(&self, x: &X) -> bool {
        let Some(c) = self.child else { return false };
        let Some(g) = x.window_geometry(c) else {
            return false;
        };
        g.w == self.vw as i32 && g.h == self.vh as i32 && g.x == self.at.x && g.y == self.at.y
    }

    pub fn attached(&self) -> bool {
        self.child.is_some()
    }

    /// Give the mirror back to the compositor before we exit, so a restart does
    /// not leave an orphaned toplevel floating over the desktop. We also ask the
    /// foreign window to close: main's `reap()` cannot tell a zombie from a live
    /// process, so letting the decoder exit here (and waiting for the process to
    /// go) means main reaps it at once instead of burning the whole grace period
    /// and leaving the GUI pidfile behind during a shutdown.
    pub fn detach(&mut self, x: &mut X) {
        if let Some(c) = self.child.take() {
            // Remember the foreign client so we can wait for the *process*, not
            // just its window: SDL tears the window down before the decoder has
            // actually exited.
            let pid = window_pid(x, c);
            let _ = x.reparent(c, x.root, 0, 0);
            let _ = x.flush();
            // WM_DELETE_WINDOW: SDL turns a client close request into a quit.
            let ev = ClientMessageEvent::new(
                32,
                c,
                x.atom("WM_PROTOCOLS"),
                [x.atom("WM_DELETE_WINDOW"), 0, 0, 0, 0],
            );
            let _ = x.conn.send_event(false, c, EventMask::NO_EVENT, ev);
            x.flush();
            // Bounded wait: never hang a shutdown on a decoder that refuses to
            // go. Once the client has exited, main's try_wait() can collect it
            // instead of spending the whole grace period on a zombie.
            for _ in 0..75 {
                match pid {
                    Some(p) if !process_alive(p) => break,
                    None if x.window_geometry(c).is_none() => {
                        std::thread::sleep(Duration::from_millis(250));
                        break;
                    }
                    _ => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        }
    }

    /// Drop our reference without touching the window (the process is dying).
    pub fn forget(&mut self) {
        self.child = None;
    }
}

/// Best-effort PID of the foreign client that owns `win` (`_NET_WM_PID`).
fn window_pid(x: &mut X, win: Window) -> Option<i32> {
    let a = x.atom("_NET_WM_PID");
    let reply = x
        .conn
        .get_property(false, win, a, AtomEnum::CARDINAL, 0, 4)
        .ok()?
        .reply()
        .ok()?;
    reply
        .value32()
        .and_then(|mut it| it.next())
        .map(|p| p as i32)
        .filter(|&p| p > 0)
}

/// Whether `pid` is still running. A zombie has exited and is only waiting to
/// be reaped, so it counts as gone here.
fn process_alive(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s
            .rsplit_once(')')
            .map(|(_, rest)| !rest.trim_start().starts_with('Z'))
            .unwrap_or(false),
        Err(_) => false,
    }
}
