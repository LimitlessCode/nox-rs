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

// ------------------------------------------------------- input (W-C, additive)
//
// Probe mode needs a pointer grab (the mirror is a reparented X child, so its
// clicks never reach us otherwise) plus a keyboard decode for the console. The
// keycode -> keysym table is fetched once and cached in a static: a round trip
// per keypress would be silly.

use std::sync::{Mutex, OnceLock};

/// Key event state bits (X11 `KeyButMask`): shift and lock.
const STATE_SHIFT: u16 = 0x01;
const STATE_LOCK: u16 = 0x02;

// Keysyms we decode by name. (Deliberately literals: no keysym crate here.)
const KS_BACKSPACE: u32 = 0xff08;
const KS_TAB: u32 = 0xff09;
const KS_RETURN: u32 = 0xff0d;
const KS_ESCAPE: u32 = 0xff1b;
const KS_HOME: u32 = 0xff50;
const KS_LEFT: u32 = 0xff51;
const KS_UP: u32 = 0xff52;
const KS_RIGHT: u32 = 0xff53;
const KS_DOWN: u32 = 0xff54;
const KS_END: u32 = 0xff57;
const KS_KP_ENTER: u32 = 0xff8d;
const KS_DELETE: u32 = 0xffff;
const KS_UNICODE_BASE: u32 = 0x0100_0000;

/// keysym -> char, pure: no connection, no state. `shift` picks the shifted
/// meaning of an ASCII keysym ('1' -> '!', 'a' -> 'A'). Handles Return,
/// BackSpace, Tab, Escape, printable ASCII, Latin-1 and the Unicode keysym
/// range (0x01000000 + codepoint). Named keys (arrows, Home/End/Delete) are
/// *not* characters and yield None — see `keysym_name`.
pub fn keysym_char(ks: u32, shift: bool) -> Option<char> {
    match ks {
        KS_RETURN | KS_KP_ENTER => Some('\n'),
        KS_BACKSPACE => Some('\u{8}'),
        KS_TAB => Some('\t'),
        KS_ESCAPE => Some('\u{1b}'),
        0x20..=0x7e => {
            let c = char::from_u32(ks)?;
            Some(if shift { shift_ascii(c) } else { c })
        }
        // Latin-1 is keysym == codepoint, which covers è, é, à, ü, ñ ...
        0xa0..=0xff => char::from_u32(ks),
        // Unicode keysyms: 0x01000000 | codepoint.
        k if (k & 0xff00_0000) == KS_UNICODE_BASE && (k & 0x00ff_ffff) > 0 => {
            char::from_u32(k & 0x00ff_ffff)
        }
        _ => None,
    }
}

/// keysym -> the name `key_name` reports for non-character keys.
pub fn keysym_name(ks: u32) -> Option<&'static str> {
    Some(match ks {
        KS_LEFT => "Left",
        KS_RIGHT => "Right",
        KS_UP => "Up",
        KS_DOWN => "Down",
        KS_HOME => "Home",
        KS_END => "End",
        KS_DELETE => "Delete",
        _ => return None,
    })
}

/// Shift the meaning of one unshifted ASCII character (US layout, the layout
/// everything here assumes). Already-upper letters stay as they are.
fn shift_ascii(c: char) -> char {
    match c {
        'a'..='z' => c.to_ascii_uppercase(),
        '0' => ')',
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        '`' => '~',
        _ => c,
    }
}

/// Is the shifted keysym column the one to use? Caps lock flips the shift
/// meaning for letters only, which is what a console user expects.
fn effective_shift(base: u32, state: u16) -> bool {
    let mut shift = state & STATE_SHIFT != 0;
    if state & STATE_LOCK != 0 {
        let is_lower_letter = (0x61..=0x7a).contains(&base);
        let is_upper_letter = (0x41..=0x5a).contains(&base);
        if is_lower_letter || is_upper_letter {
            shift = !shift;
        }
    }
    shift
}

type KeyColumns = (u32, u32); // (unshifted, shifted)

static KEYMAP: OnceLock<Mutex<Option<HashMap<u8, KeyColumns>>>> = OnceLock::new();

impl X {
    /// XGrabPointer on `win` for as long as probe mode is armed. While the grab
    /// is active EVERY pointer event of the session goes to `win`, including
    /// over the reparented mirror child — that is the whole point. No
    /// confinement: XGrabPointer confines to a *window*, not a rect, and the
    /// caller decides what a click means from its coordinates.
    pub fn grab_pointer(&self, win: Window) -> bool {
        let mask =
            EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        let ok = self
            .conn
            .grab_pointer(
                false,
                win,
                mask,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                x11rb::NONE,
                x11rb::NONE,
                x11rb::CURRENT_TIME,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.status == GrabStatus::SUCCESS)
            .unwrap_or(false);
        let _ = self.conn.flush();
        if !ok {
            eprintln!("probe: grab refused");
        }
        ok
    }

    pub fn ungrab_pointer(&self) {
        if let Ok(c) = self.conn.ungrab_pointer(x11rb::CURRENT_TIME) {
            let _ = c.check();
        }
        let _ = self.conn.flush();
    }

    /// Keys go to our window while probe/console input is active.
    pub fn focus(&self, win: Window) -> bool {
        let ok = self
            .conn
            .set_input_focus(InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME)
            .map(|c| c.check().is_ok())
            .unwrap_or(false);
        let _ = self.conn.flush();
        ok
    }

    pub fn grab_keyboard(&self, win: Window) -> bool {
        let ok = self
            .conn
            .grab_keyboard(
                false,
                win,
                x11rb::CURRENT_TIME,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.status == GrabStatus::SUCCESS)
            .unwrap_or(false);
        let _ = self.conn.flush();
        ok
    }

    pub fn ungrab_keyboard(&self) {
        if let Ok(c) = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME) {
            let _ = c.check();
        }
        let _ = self.conn.flush();
    }

    /// (unshifted, shifted) keysyms for one keycode, from the cached table.
    pub fn key_columns(&self, keycode: u8) -> Option<KeyColumns> {
        let cell = KEYMAP.get_or_init(|| Mutex::new(None));
        let mut slot = cell.lock().ok()?;
        if slot.is_none() {
            *slot = Some(self.fetch_keymap());
        }
        slot.as_ref()?.get(&keycode).copied()
    }

    /// One round trip for the whole keycode range; stored in KEYMAP.
    fn fetch_keymap(&self) -> HashMap<u8, KeyColumns> {
        let mut map = HashMap::new();
        let setup = self.conn.setup();
        let min = setup.min_keycode;
        let max = setup.max_keycode;
        let count = max.saturating_sub(min).saturating_add(1);
        if count == 0 {
            return map;
        }
        let reply = self
            .conn
            .get_keyboard_mapping(min, count)
            .ok()
            .and_then(|c| c.reply().ok());
        let Some(reply) = reply else {
            return map;
        };
        let per = reply.keysyms_per_keycode.max(1) as usize;
        for (i, chunk) in reply.keysyms.chunks(per).enumerate() {
            let Some(kc) = min.checked_add(i as u8) else {
                break;
            };
            let k0 = chunk.first().copied().unwrap_or(0);
            // An empty shifted column means "same as unshifted".
            let k1 = chunk.get(1).copied().filter(|k| *k != 0).unwrap_or(k0);
            map.insert(kc, (k0, k1));
        }
        map
    }

    /// Decode one key event into a console character. Shift (and caps lock for
    /// letters) picks the right keysym column; Return -> '\n', BackSpace ->
    /// '\u{8}', Tab -> '\t', Escape -> '\u{1b}', printable ASCII, Latin-1.
    /// None for named keys and anything unknown.
    pub fn key_char(&self, keycode: u8, state: u16) -> Option<char> {
        let (k0, k1) = self.key_columns(keycode)?;
        let shift = effective_shift(k0, state);
        let ks = if shift { k1 } else { k0 };
        let ks = if ks == 0 { k0 } else { ks };
        keysym_char(ks, shift)
    }

    /// Non-character keys, for the console's cursor movement / delete.
    pub fn key_name(&self, keycode: u8, state: u16) -> Option<&'static str> {
        let (k0, k1) = self.key_columns(keycode)?;
        let shift = effective_shift(k0, state);
        let ks = if shift { k1 } else { k0 };
        keysym_name(ks).or_else(|| keysym_name(k0))
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    // X11 keycodes for a US layout, as delivered by Xvfb/xorg.
    const KC_A: u8 = 38;
    const KC_D: u8 = 40;
    const KC_Z: u8 = 52;
    const KC_0: u8 = 19;
    const KC_9: u8 = 18;
    const KC_RETURN: u8 = 36;
    const KC_BACKSPACE: u8 = 22;
    const KC_LEFTSHIFT: u8 = 50;

    /// The keysym column X would give us for these keycodes.
    fn column(keycode: u8) -> (u32, u32) {
        match keycode {
            KC_A => (0x61, 0x41),        // a / A
            KC_D => (0x64, 0x44),        // d / D
            KC_Z => (0x7a, 0x5a),        // z / Z
            KC_0 => (0x30, 0x29),        // 0 / )
            KC_9 => (0x39, 0x28),        // 9 / (
            KC_RETURN => (KS_RETURN, KS_RETURN),
            KC_BACKSPACE => (KS_BACKSPACE, KS_BACKSPACE),
            KC_LEFTSHIFT => (0xffe1, 0xffe1), // Shift_L
            _ => (0, 0),
        }
    }

    /// Stand-in for `X::key_char` that never touches a connection.
    fn decode(keycode: u8, state: u16) -> Option<char> {
        let (k0, k1) = column(keycode);
        let shift = effective_shift(k0, state);
        let ks = if shift { k1 } else { k0 };
        keysym_char(if ks == 0 { k0 } else { ks }, shift)
    }

    #[test]
    fn letters_and_digits() {
        assert_eq!(decode(KC_A, 0), Some('a'));
        assert_eq!(decode(KC_D, 0), Some('d'));
        assert_eq!(decode(KC_Z, 0), Some('z'));
        assert_eq!(decode(KC_0, 0), Some('0'));
        assert_eq!(decode(KC_9, 0), Some('9'));
    }

    #[test]
    fn shift_and_caps() {
        assert_eq!(decode(KC_A, STATE_SHIFT), Some('A'));
        assert_eq!(decode(KC_Z, STATE_SHIFT), Some('Z'));
        assert_eq!(decode(KC_0, STATE_SHIFT), Some(')'));
        assert_eq!(decode(KC_9, STATE_SHIFT), Some('('));
        // Caps lock uppercases letters but leaves digits alone.
        assert_eq!(decode(KC_A, STATE_LOCK), Some('A'));
        assert_eq!(decode(KC_9, STATE_LOCK), Some('9'));
        // Caps + shift is lowercase again.
        assert_eq!(decode(KC_A, STATE_LOCK | STATE_SHIFT), Some('a'));
    }

    #[test]
    fn control_keys() {
        assert_eq!(decode(KC_RETURN, 0), Some('\n'));
        assert_eq!(decode(KC_BACKSPACE, 0), Some('\u{8}'));
        // The shift key itself is not a character.
        assert_eq!(decode(KC_LEFTSHIFT, STATE_SHIFT), None);
    }

    #[test]
    fn keysym_char_edges() {
        assert_eq!(keysym_char(KS_TAB, false), Some('\t'));
        assert_eq!(keysym_char(KS_ESCAPE, false), Some('\u{1b}'));
        assert_eq!(keysym_char(KS_KP_ENTER, false), Some('\n'));
        // Latin-1 accents are keysym == codepoint.
        assert_eq!(keysym_char(0xe9, false), Some('é'));
        assert_eq!(keysym_char(0xe8, false), Some('è'));
        assert_eq!(keysym_char(0xf1, false), Some('ñ'));
        assert_eq!(keysym_char(0xfc, false), Some('ü'));
        // Unicode keysym range.
        assert_eq!(keysym_char(0x0100_0000 | 0x1f5a5, false), Some('🖥'));
        // Named keys are not characters; unknown keysyms are None.
        assert_eq!(keysym_char(KS_LEFT, false), None);
        assert_eq!(keysym_char(0, false), None);
        assert_eq!(keysym_char(0xffe1, false), None);
    }

    #[test]
    fn named_keys() {
        assert_eq!(keysym_name(KS_LEFT), Some("Left"));
        assert_eq!(keysym_name(KS_RIGHT), Some("Right"));
        assert_eq!(keysym_name(KS_UP), Some("Up"));
        assert_eq!(keysym_name(KS_DOWN), Some("Down"));
        assert_eq!(keysym_name(KS_HOME), Some("Home"));
        assert_eq!(keysym_name(KS_END), Some("End"));
        assert_eq!(keysym_name(KS_DELETE), Some("Delete"));
        assert_eq!(keysym_name(0x61), None);
    }
}
