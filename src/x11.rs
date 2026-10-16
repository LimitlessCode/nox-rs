//! Thin, frozen X11 layer: connection, one SHM-backed framebuffer, blit.
//!
//! FROZEN: other modules may use `x.conn` directly for extra protocol
//! requests, but should not change the signatures here.
use crate::types::Rect;
use std::collections::HashMap;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shm::{self, ConnectionExt as ShmExt};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as WrapperExt;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::COPY_DEPTH_FROM_PARENT;

struct Shm {
    seg: shm::Seg,
    shmid: i32,
    ptr: *mut u8,
}

pub struct X {
    pub conn: RustConnection,
    pub screen_num: usize,
    pub root: Window,
    pub visual: Visualid,
    pub depth: u8,
    pub gc: Gcontext,
    pub sw: u16,
    pub sh: u16,
    shm: Option<Shm>,
    fb_w: u16,
    fb_h: u16,
    atoms: HashMap<String, Atom>,
    pub verbose: bool,
}

impl X {
    pub fn connect() -> Result<X, String> {
        let (conn, screen_num) = x11rb::connect(None).map_err(|e| format!("connect: {e}"))?;
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;
        let visual = screen.root_visual;
        let depth = screen.root_depth;
        let sw = screen.width_in_pixels;
        let sh = screen.height_in_pixels;
        let gc = conn.generate_id().map_err(|e| format!("gc id: {e}"))?;
        conn.create_gc(gc, root, &CreateGCAux::new().graphics_exposures(0))
            .map_err(|e| format!("create_gc: {e}"))?
            .check()
            .map_err(|e| format!("create_gc check: {e}"))?;
        let x = X {
            conn,
            screen_num,
            root,
            visual,
            depth,
            gc,
            sw,
            sh,
            shm: None,
            fb_w: 0,
            fb_h: 0,
            atoms: HashMap::new(),
            verbose: std::env::var("NOX_VERBOSE").map(|v| v != "0").unwrap_or(false),
        };
        if !x.has_shm() {
            return Err("MIT-SHM not available on this display".into());
        }
        Ok(x)
    }

    pub fn has_shm(&self) -> bool {
        self.conn
            .extension_information(shm::X11_EXTENSION_NAME)
            .ok()
            .flatten()
            .is_some()
    }

    pub fn atom(&mut self, name: &str) -> Atom {
        if let Some(a) = self.atoms.get(name) {
            return *a;
        }
        let a = self
            .conn
            .intern_atom(false, name.as_bytes())
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
            .unwrap_or(0);
        self.atoms.insert(name.to_string(), a);
        a
    }

    /// A normal, compositor-managed toplevel. Hyprland floats it via a rule.
    pub fn new_window(
        &mut self,
        title: &str,
        class: &str,
        w: u16,
        h: u16,
    ) -> Result<Window, String> {
        let win = self.conn.generate_id().map_err(|e| format!("{e}"))?;
        let aux = CreateWindowAux::new()
            .background_pixel(0x00121212)
            .event_mask(
                EventMask::EXPOSURE
                    | EventMask::STRUCTURE_NOTIFY
                    | EventMask::PROPERTY_CHANGE
                    | EventMask::SUBSTRUCTURE_NOTIFY
                    | EventMask::BUTTON_PRESS
                    | EventMask::BUTTON_RELEASE
                    | EventMask::POINTER_MOTION
                    | EventMask::ENTER_WINDOW
                    | EventMask::LEAVE_WINDOW
                    | EventMask::FOCUS_CHANGE,
            );
        self.conn
            .create_window(
                self.depth,
                win,
                self.root,
                0,
                0,
                w,
                h,
                0,
                WindowClass::INPUT_OUTPUT,
                self.visual,
                &aux,
            )
            .map_err(|e| format!("create_window: {e}"))?
            .check()
            .map_err(|e| format!("create_window check: {e}"))?;
        self.conn
            .change_property8(
                PropMode::REPLACE,
                win,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                title.as_bytes(),
            )
            .map_err(|e| format!("{e}"))?;
        // WM_CLASS carries "instance\0class\0"
        let mut cls = class.as_bytes().to_vec();
        cls.push(0);
        cls.extend_from_slice(class.as_bytes());
        cls.push(0);
        self.conn
            .change_property8(
                PropMode::REPLACE,
                win,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                &cls,
            )
            .map_err(|e| format!("{e}"))?;
        let _ = self.conn.flush();
        Ok(win)
    }

    pub fn map(&mut self, win: Window) {
        let _ = self.conn.map_window(win);
        let _ = self.conn.flush();
    }

    pub fn unmap(&mut self, win: Window) {
        let _ = self.conn.unmap_window(win);
        let _ = self.conn.flush();
    }

    /// A plain child of `parent` with NO event mask: pointer and button events
    /// over it propagate up to the ancestor that selected them (us), so it can
    /// never swallow a click. Used for the tooltip overlay, which has to be a
    /// window of its own: the reparented video is an X child and always stacks
    /// above its parent's pixels, so anything drawn into our own framebuffer
    /// over the video would be hidden.
    pub fn new_child(
        &mut self,
        parent: Window,
        w: u16,
        h: u16,
        bg: u32,
    ) -> Result<Window, String> {
        let win = self.conn.generate_id().map_err(|e| format!("{e}"))?;
        let aux = CreateWindowAux::new().background_pixel(bg);
        self.conn
            .create_window(
                self.depth,
                win,
                parent,
                0,
                0,
                w.max(1),
                h.max(1),
                0,
                WindowClass::INPUT_OUTPUT,
                self.visual,
                &aux,
            )
            .map_err(|e| format!("create_child: {e}"))?
            .check()
            .map_err(|e| format!("create_child check: {e}"))?;
        let _ = self.conn.flush();
        Ok(win)
    }

    /// Put `win` on top of its siblings, i.e. above the reparented video child.
    pub fn raise_above(&mut self, win: Window) {
        let _ = self.conn.configure_window(
            win,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        );
        let _ = self.conn.flush();
    }

    pub fn move_resize(&mut self, win: Window, r: Rect) {
        let _ = self.conn.configure_window(
            win,
            &ConfigureWindowAux::new()
                .x(r.x)
                .y(r.y)
                .width(r.w.max(1) as u32)
                .height(r.h.max(1) as u32),
        );
        let _ = self.conn.flush();
    }

    pub fn resize_only(&mut self, win: Window, w: u16, h: u16) {
        let _ = self.conn.configure_window(
            win,
            &ConfigureWindowAux::new()
                .width(w as u32)
                .height(h as u32),
        );
        let _ = self.conn.flush();
    }

    pub fn reparent(
        &mut self,
        child: Window,
        parent: Window,
        x: i16,
        y: i16,
    ) -> Result<(), String> {
        self.conn
            .reparent_window(child, parent, x, y)
            .map_err(|e| format!("{e}"))?
            .check()
            .map_err(|e| format!("reparent: {e}"))?;
        let _ = self.conn.flush();
        Ok(())
    }

    /// Remove the XDND drop target a foreign child (SDL/scrcpy) registered on
    /// itself: otherwise a drag that lands on the video is accepted by SDL and
    /// silently discarded instead of walking up to our window.
    pub fn clear_dnd_target(&mut self, win: Window) {
        let a = self.atom("XdndAware");
        let _ = self.conn.delete_property(win, a);
        let _ = self.conn.flush();
    }

    pub fn dnd_aware_of(&mut self, win: Window) -> Option<Vec<u32>> {
        let a = self.atom("XdndAware");
        self.conn
            .get_property(false, win, a, AtomEnum::ANY, 0, 4)
            .ok()
            .and_then(|c| c.reply().ok())
            .filter(|r| r.value_len > 0)
            .map(|r| r.value32().map(|i| i.collect()).unwrap_or_default())
    }

    pub fn window_geometry(&self, win: Window) -> Option<Rect> {
        let g = self.conn.get_geometry(win).ok()?.reply().ok()?;
        Some(Rect::new(
            g.x as i32,
            g.y as i32,
            g.width as i32,
            g.height as i32,
        ))
    }

    pub fn query_tree(&self) -> Vec<Window> {
        self.conn
            .query_tree(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.children)
            .unwrap_or_default()
    }

    pub fn children_of(&self, win: Window) -> Vec<Window> {
        self.conn
            .query_tree(win)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.children)
            .unwrap_or_default()
    }

    pub fn title_of(&self, win: Window) -> String {
        self.conn
            .get_property(false, win, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 512)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                String::from_utf8_lossy(&r.value)
                    .trim_end_matches('\0')
                    .to_string()
            })
            .unwrap_or_default()
    }

    pub fn class_of(&self, win: Window) -> String {
        self.conn
            .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 512)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                let v: Vec<&[u8]> = r.value.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
                v.last()
                    .map(|s| String::from_utf8_lossy(s).to_string())
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }

    pub fn poll(&self) -> Option<Event> {
        self.conn.poll_for_event().ok().flatten()
    }

    pub fn flush(&self) {
        let _ = self.conn.flush();
    }

    // ------------------------------------------------------------------ SHM

    fn ensure_shm(&mut self, w: u16, h: u16) -> Result<(), String> {
        if self.fb_w == w && self.fb_h == h && self.shm.is_some() {
            return Ok(());
        }
        let size = (w as u32) * (h as u32) * 4;
        if let Some(old) = self.shm.take() {
            unsafe {
                libc::shmdt(old.ptr as *const libc::c_void);
                libc::shmctl(old.shmid, libc::IPC_RMID, std::ptr::null_mut());
            }
            let _ = self.conn.shm_detach(old.seg);
        }
        let shmid = unsafe {
            libc::shmget(
                libc::IPC_PRIVATE,
                size as libc::size_t,
                libc::IPC_CREAT | 0o600,
            )
        };
        if shmid < 0 {
            return Err("shmget failed".into());
        }
        let ptr = unsafe { libc::shmat(shmid, std::ptr::null(), 0) };
        if ptr as isize == -1 {
            return Err("shmat failed".into());
        }
        let seg = self.conn.generate_id().map_err(|e| format!("{e}"))?;
        self.conn
            .shm_attach(seg, shmid as u32, false)
            .map_err(|e| format!("{e}"))?
            .check()
            .map_err(|e| format!("shm_attach: {e}"))?;
        unsafe { std::ptr::write_bytes(ptr as *mut u8, 0, size as usize) };
        self.shm = Some(Shm {
            seg,
            shmid,
            ptr: ptr as *mut u8,
        });
        self.fb_w = w;
        self.fb_h = h;
        Ok(())
    }

    /// Resize the shared framebuffer and hand back a mutable pixel slice. The
    /// slice IS the shared memory, so presenting never copies pixels.
    pub fn framebuffer(&mut self, w: u16, h: u16) -> &mut [u32] {
        if let Err(e) = self.ensure_shm(w, h) {
            eprintln!("shm: {e}");
        }
        match self.shm.as_ref() {
            Some(s) => unsafe {
                std::slice::from_raw_parts_mut(s.ptr as *mut u32, (w as usize) * (h as usize))
            },
            None => &mut [],
        }
    }

    pub fn fb_size(&self) -> (u16, u16) {
        (self.fb_w, self.fb_h)
    }

    /// Push the whole framebuffer to the window: a 60-byte request, no pixels.
    pub fn present(&mut self, win: Window) {
        let (w, h) = (self.fb_w, self.fb_h);
        if let Some(s) = self.shm.as_ref() {
            let _ = self.conn.shm_put_image(
                win, self.gc, w, h, 0, 0, w, h, 0, 0, self.depth, 2, false, s.seg, 0,
            );
        }
        let _ = self.conn.flush();
    }

    /// Present one sub-rectangle of the framebuffer.
    pub fn present_rect(&mut self, win: Window, r: Rect) {
        let (w, h) = (self.fb_w, self.fb_h);
        let x = r.x.max(0) as u16;
        let y = r.y.max(0) as u16;
        let ww = (r.w.max(1) as u16).min(w.saturating_sub(x));
        let hh = (r.h.max(1) as u16).min(h.saturating_sub(y));
        if let Some(s) = self.shm.as_ref() {
            let offset = (y as u32) * (w as u32) * 4 + (x as u32) * 4;
            let _ = self.conn.shm_put_image(
                win,
                self.gc,
                w,
                h,
                x,
                y,
                ww,
                hh,
                x as i16,
                y as i16,
                self.depth,
                2,
                false,
                s.seg,
                offset,
            );
        }
        let _ = self.conn.flush();
    }

    pub fn shm_cleanup(&mut self) {
        if let Some(s) = self.shm.take() {
            unsafe {
                libc::shmdt(s.ptr as *const libc::c_void);
                libc::shmctl(s.shmid, libc::IPC_RMID, std::ptr::null_mut());
            }
            let _ = self.conn.shm_detach(s.seg);
            let _ = self.conn.flush();
        }
        self.fb_w = 0;
        self.fb_h = 0;
    }
}

/// Keep COPY_DEPTH_FROM_PARENT referenced for callers that want it.
pub const DEPTH_FROM_PARENT: u8 = COPY_DEPTH_FROM_PARENT;
