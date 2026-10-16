//! Hyprland access. Everything here talks to the compositor's IPC socket -
//! never a fork/exec - so it is safe to call from the UI thread.
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Directory of the running Hyprland instance, e.g. /run/user/1000/hypr/0x7f…
pub fn socket_dir() -> Option<String> {
    let base = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    let hypr = format!("{base}/hypr");
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for e in std::fs::read_dir(&hypr).ok()? {
        let Ok(e) = e else { continue };
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let Some(m) = e.metadata().ok().and_then(|m| m.modified().ok()) else {
            continue;
        };
        if best.as_ref().map(|(t, _)| m > *t).unwrap_or(true) {
            best = Some((m, p.to_string_lossy().to_string()));
        }
    }
    best.map(|(_, p)| p)
}

/// Read a "j/<cmd>" JSON request over .socket.sock. The reply is a whole JSON
/// document but the socket stays open, so stop as soon as it parses.
pub fn json(cmd: &str) -> Option<serde_json::Value> {
    let dir = socket_dir()?;
    let mut s = UnixStream::connect(format!("{dir}/.socket.sock")).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    s.write_all(format!("j/{cmd}").as_bytes()).ok()?;
    s.flush().ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if serde_json::from_slice::<serde_json::Value>(&buf).is_ok() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    serde_json::from_slice(&buf).ok()
}

/// (left, top, right, bottom, monitor_w, monitor_h) of the first monitor.
/// The reserved inset (the waybar strip) comes from the compositor, never
/// hardcoded. Returns None when Hyprland cannot be reached.
pub fn workarea() -> Option<(i32, i32, i32, i32, i32, i32)> {
    let v = json("monitors")?;
    let m = v.as_array()?.first()?.clone();
    let r = m.get("reserved")?.as_array()?.clone();
    let g = |i: usize| r.get(i).and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    let n = |k: &str| m.get(k).and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    Some((g(0), g(1), g(2), g(3), n("width"), n("height")))
}

/// Subscribe to the event stream (.socket2.sock): lines like "resizewindow>>…".
///
/// The reader is non-blocking-ish: the underlying socket carries a 250 ms read
/// timeout, so a future event loop can do a `read_line()` (an `Err`/timeout or
/// `Ok(0)` means "no event right now") without ever parking the whole thread.
/// Callers must treat a timeout as "try again later", not as disconnection.
pub fn subscribe() -> Option<std::io::BufReader<UnixStream>> {
    let dir = socket_dir()?;
    let s = UnixStream::connect(format!("{dir}/.socket2.sock")).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(250))).ok()?;
    Some(std::io::BufReader::new(s))
}

/// Send one raw command to the Hyprland command socket and return its reply.
/// A socket round trip bounded by a short timeout, never a fork/exec, so a
/// wedged compositor can slow a call but can never hang the process.
fn command(cmd: &str) -> Option<String> {
    let dir = socket_dir()?;
    let mut s = UnixStream::connect(format!("{dir}/.socket.sock")).ok()?;
    s.set_write_timeout(Some(Duration::from_millis(500))).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    s.write_all(cmd.as_bytes()).ok()?;
    s.flush().ok()?;
    // The command socket sends a small reply but keeps the connection open, so
    // one read is enough and we never wait for the read timeout to fire.
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    if let Ok(n) = s.read(&mut chunk) {
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(String::from_utf8_lossy(&buf).to_string())
}

/// One-shot: ask Hyprland to float the given windows (by title) and skip
/// blurring them. This Hyprland runs a Lua config where `keyword` is refused
/// ("keyword can't work with non-legacy parsers. Use eval."), so every rule
/// goes out as a single `eval hl.config({...})` over the IPC socket.
///
/// `windowrulev2` is REPLACED wholesale by that assignment, so all titles must
/// be sent together: calling this twice with one title each would silently drop
/// the first window's rule. Never fatal.
pub fn apply_rules(titles: &[&str]) -> Option<&'static str> {
    let mut rules: Vec<String> = Vec::new();
    for t in titles {
        rules.push(format!("float,title:^({t})$"));
        rules.push(format!("noblur,title:^({t})$"));
    }
    let list = rules
        .iter()
        .map(|r| format!("\"{r}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let code = format!("hl.config({{ windowrulev2 = {{ {list} }} }})");
    let reply = command(&format!("eval {code}"))?;
    // `ok` on success; anything else (including an empty reply from a build
    // that answers with nothing) is reported, but never fatal.
    if reply.trim().eq_ignore_ascii_case("ok") || reply.trim().is_empty() {
        Some("eval")
    } else {
        None
    }
}

/// Single-window convenience wrapper around [`apply_rules`].
pub fn apply_float_rules(title: &str) -> Option<&'static str> {
    apply_rules(&[title])
}
