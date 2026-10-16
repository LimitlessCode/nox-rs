//! XDND drop target on our own toplevel.
//!
//! Owner: w1. Implements the full XdndEnter/XdndPosition/XdndDrop state
//! machine, answers XdndStatus, fetches text/uri-list over the XdndSelection
//! when the source answers the XConvertSelection, and replies XdndFinished.
//!
//! The trap this exists to solve: SDL registers XdndAware on the scrcpy window,
//! so a drag over the video is accepted by SDL and discarded. x11::clear_dnd_target
//! removes that property (and embed::refit re-asserts it), which lets the drag
//! source walk up the parent chain to us.
use crate::types::Rect;
use crate::x11::X;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, SelectionNotifyEvent,
    Window,
};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

pub const XDND_VERSION: u32 = 5;

/// Property our `XConvertSelection` asks the source to write the URI list into.
const DROP_PROPERTY: &str = "NOX_DND";

pub struct Dnd {
    pub win: Option<Window>,
    pub hovering: bool,
    pub version: u32,
    pub last: Option<(i32, i32)>,
    /// Source we accepted the XdndEnter from (None while no drag is relevant).
    source: Option<Window>,
    /// XDND version the current source advertised.
    src_version: u32,
    /// Drop waiting for its SelectionNotify: source, property, source version.
    pending: Option<Pending>,
    /// one stderr line per drag, not one per 30 Hz position event
    logged_enter: bool,
    logged_position: bool,
    logged_leave: bool,
}

struct Pending {
    source: Window,
    property: Atom,
    version: u32,
}

impl Default for Dnd {
    fn default() -> Self {
        Dnd {
            win: None,
            hovering: false,
            version: XDND_VERSION,
            last: None,
            source: None,
            src_version: XDND_VERSION,
            pending: None,
            logged_enter: false,
            logged_position: false,
            logged_leave: false,
        }
    }
}

impl Dnd {
    pub fn new() -> Self {
        Dnd::default()
    }

    /// Advertise ourselves as an XDND drop target (XdndAware = version).
    pub fn register(&mut self, x: &mut X, win: Window) -> Result<(), String> {
        let a = x.atom("XdndAware");
        x.conn
            .change_property32(
                x11rb::protocol::xproto::PropMode::REPLACE,
                win,
                a,
                x11rb::protocol::xproto::AtomEnum::ATOM,
                &[XDND_VERSION],
            )
            .map_err(|e| format!("XdndAware: {e}"))?
            .check()
            .map_err(|e| format!("XdndAware check: {e}"))?;
        x.flush();
        self.win = Some(win);
        Ok(())
    }

    /// Feed every event here. Returns the dropped paths when a drop lands.
    pub fn handle(&mut self, x: &mut X, ev: &Event) -> Option<Vec<String>> {
        match ev {
            Event::ClientMessage(cm) => {
                // data is a fixed [u8; 20]; as_data32() cannot panic.
                let d = cm.data.as_data32();
                let t = cm.type_;
                if t == x.atom("XdndEnter") {
                    self.on_enter(x, d);
                } else if t == x.atom("XdndPosition") {
                    self.on_position(x, d);
                } else if t == x.atom("XdndLeave") {
                    self.on_leave(d);
                } else if t == x.atom("XdndDrop") {
                    self.on_drop(x, d);
                }
                None
            }
            Event::SelectionNotify(sn) => self.on_selection_notify(x, sn),
            _ => None,
        }
    }

    /// True while a drag hovers us, for the drop highlight.
    pub fn hovering(&self) -> bool {
        self.hovering
    }

    /// Where the drag currently is, in ROOT/screen coordinates (window-relative
    /// is only needed for a caret, and this keeps handle() free of round trips).
    pub fn position(&self) -> Option<(i32, i32)> {
        self.last
    }

    // ------------------------------------------------------------- protocol

    fn on_enter(&mut self, x: &mut X, d: [u32; 5]) {
        let source = d[0];
        // Real XDND packs the protocol version in the high byte; bit 0 is the
        // "more than three types follow, read XdndTypeList" flag.
        let version = (d[1] >> 24) & 0xff;
        let more = d[1] & 1 != 0;

        // fresh drag: clear the per-drag logging/latch state
        self.pending = None;
        self.hovering = false;
        self.logged_enter = false;
        self.logged_position = false;
        self.logged_leave = false;

        let uri = x.atom("text/uri-list");
        let has_uri = if more {
            self.type_list(x, source)
                .map(|list| list.iter().any(|a| *a == uri))
                .unwrap_or(false)
        } else {
            d[2] == uri || d[3] == uri || d[4] == uri
        };

        if has_uri {
            self.source = Some(source);
            self.src_version = version;
        } else {
            self.source = None;
        }
        if !self.logged_enter {
            let extra = if has_uri { "" } else { " (no text/uri-list)" };
            eprintln!("dnd: enter source=0x{source:x} version={version}{extra}");
            self.logged_enter = true;
        }
        // XdndEnter is never answered.
    }

    fn type_list(&mut self, x: &mut X, source: Window) -> Option<Vec<Atom>> {
        let tl = x.atom("XdndTypeList");
        let r = x
            .conn
            .get_property(false, source, tl, AtomEnum::ATOM, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        Some(r.value32().map(|it| it.collect()).unwrap_or_default())
    }

    fn on_position(&mut self, x: &mut X, d: [u32; 5]) {
        let source = d[0];
        if Some(source) != self.source {
            return;
        }
        // data[2] packs the ROOT coordinates as (x << 16) | (y & 0xffff).
        let root_x = (d[2] >> 16) as i32;
        let root_y = (d[2] & 0xffff) as i32;
        let win = self.win.unwrap_or(0);
        // Answer with an XdndStatus addressed to the source. data[1] bit 0
        // accepts; an empty accept rectangle means "anywhere in my window".
        let status = ClientMessageEvent::new(
            32,
            source,
            x.atom("XdndStatus"),
            [win, 1, 0, 0, x.atom("XdndActionCopy")],
        );
        let _ = x
            .conn
            .send_event(false, source, EventMask::NO_EVENT, status);
        x.flush();

        self.hovering = true;
        self.last = Some((root_x, root_y));
        if !self.logged_position {
            eprintln!("dnd: position ({root_x},{root_y})");
            self.logged_position = true;
        }
    }

    fn on_leave(&mut self, d: [u32; 5]) {
        let source = d[0];
        if Some(source) != self.source {
            return;
        }
        self.hovering = false;
        self.source = None;
        self.pending = None;
        if !self.logged_leave {
            eprintln!("dnd: leave");
            self.logged_leave = true;
        }
        // XdndLeave is never answered.
    }

    fn on_drop(&mut self, x: &mut X, d: [u32; 5]) {
        let source = d[0];
        if Some(source) != self.source {
            return;
        }
        let time = d[2];
        let win = self.win.unwrap_or(0);
        // The selection is not ready yet: ask for it and remember the request
        // so the SelectionNotify can be matched. Never read/poll here.
        let property = x.atom(DROP_PROPERTY);
        let selection = x.atom("XdndSelection");
        let target = x.atom("text/uri-list");
        let _ = x
            .conn
            .convert_selection(win, selection, target, property, time);
        x.flush();
        self.pending = Some(Pending {
            source,
            property,
            version: self.src_version,
        });
        self.hovering = false;
    }

    fn on_selection_notify(&mut self, x: &mut X, sn: &SelectionNotifyEvent) -> Option<Vec<String>> {
        let p = self.pending.as_ref()?;
        let win = self.win.unwrap_or(0);
        if sn.requestor != win || sn.property != p.property {
            return None;
        }
        let (source, version, property) = (p.source, p.version, p.property);
        self.pending = None;

        let mut paths: Vec<String> = Vec::new();
        if property != 0 {
            // type ANY: the source may advertise STRING or UTF8_STRING.
            if let Ok(cookie) = x.conn.get_property(false, win, property, AtomEnum::ANY, 0, 1 << 20)
            {
                if let Ok(reply) = cookie.reply() {
                    if reply.value_len > 0 {
                        paths = parse_uri_list(&reply.value);
                    }
                }
            }
            let _ = x.conn.delete_property(win, property);
            x.flush();
        }

        let accepted = !paths.is_empty();
        // Only protocol-5 sources understand XdndFinished; older ones timed out.
        if version >= 5 {
            let data = if accepted {
                [win, 1, x.atom("XdndActionCopy"), 0, 0]
            } else {
                [win, 0, 0, 0, 0]
            };
            let finished = ClientMessageEvent::new(32, source, x.atom("XdndFinished"), data);
            let _ = x
                .conn
                .send_event(false, source, EventMask::NO_EVENT, finished);
            x.flush();
        }

        if accepted {
            eprintln!("dnd: drop {} uri(s): {:?}", paths.len(), paths);
            Some(paths)
        } else {
            None
        }
    }

    pub fn _rect_unused(_r: Rect) {}
}

/// Parse an X `text/uri-list`: CRLF (or LF) separated `file://` URIs, `#`
/// comments and empty lines ignored, percent-escapes decoded. A `file://host/p`
/// URI is accepted and mapped to `/p`.
fn parse_uri_list(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(path) = uri_to_path(line) {
            out.push(path);
        }
    }
    out
}

fn uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    // file:///abs/path -> rest is "/abs/path"; file://host/abs -> skip the host.
    let path = if rest.starts_with('/') {
        rest
    } else {
        let slash = rest.find('/')?;
        &rest[slash..]
    };
    Some(percent_decode(path))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_crlf_lf_percent_and_host() {
        let raw = b"file:///tmp/a.txt\r\nfile:///tmp/b%20c.txt\n# comment\r\n\r\nfile://host/tmp/d\r\n";
        assert_eq!(
            parse_uri_list(raw),
            vec![
                "/tmp/a.txt".to_string(),
                "/tmp/b c.txt".to_string(),
                "/tmp/d".to_string(),
            ]
        );
    }

    #[test]
    fn ignores_non_file_and_empty() {
        assert!(parse_uri_list(b"http://example.com/x\r\n\r\n").is_empty());
        assert!(parse_uri_list(b"").is_empty());
    }
}
