//! Device side of the transfers: adb push/index/share and the input verbs.
//!
//! Everything here blocks on adb or on the helper scripts, so it must run on a
//! worker thread - never on the UI thread.
use std::process::Command;

#[derive(Clone, Debug)]
pub struct Cfg {
    pub serial: String,
    pub push_bin: String,
    pub pull_bin: String,
    pub share_bin: String,
    /// the user whose gallery receives drops: only user 0's volume is writable
    pub user: String,
    pub shots: String,
}

impl Cfg {
    pub fn from_env() -> Cfg {
        let h = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
        Cfg {
            serial: std::env::var("NOX_SERIAL").unwrap_or_else(|_| "DEFAULTSERIAL".into()),
            push_bin: std::env::var("NOX_PUSH").unwrap_or_else(|_| format!("{h}/.local/bin/pixel-push")),
            pull_bin: std::env::var("NOX_PULL").unwrap_or_else(|_| format!("{h}/.local/bin/pixel-pull")),
            share_bin: std::env::var("NOX_SHARE").unwrap_or_else(|_| format!("{h}/.local/bin/pixel-share")),
            user: std::env::var("NOX_XFER_USER").unwrap_or_else(|_| "0".into()),
            shots: std::env::var("NOX_SHOTS").unwrap_or_else(|_| format!("{h}/Pictures/pixel-shots")),
        }
    }
}

fn adb(cfg: &Cfg, args: &[&str]) -> Result<String, String> {
    let out = Command::new("adb")
        .args(["-s", &cfg.serial])
        .args(args)
        .output()
        .map_err(|e| format!("adb: {e}"))?;
    let so = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() {
        return Err(format!(
            "adb {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(so)
}

/// `adb shell <cmd>` with the args kept as one shell string.
pub fn shell(cfg: &Cfg, cmd: &str) -> Result<String, String> {
    adb(cfg, &["shell", cmd])
}

pub fn input(cfg: &Cfg, args: &[&str]) -> Result<String, String> {
    let mut full = vec!["shell", "input"];
    full.extend_from_slice(args);
    adb(cfg, &full)
}

pub fn tap(cfg: &Cfg, x: i32, y: i32) -> Result<String, String> {
    input(cfg, &["tap", &x.to_string(), &y.to_string()])
}

pub fn swipe(cfg: &Cfg, x1: i32, y1: i32, x2: i32, y2: i32, ms: i32) -> Result<String, String> {
    input(
        cfg,
        &[
            "swipe",
            &x1.to_string(),
            &y1.to_string(),
            &x2.to_string(),
            &y2.to_string(),
            &ms.to_string(),
        ],
    )
}

pub fn key(cfg: &Cfg, code: i32) -> Result<String, String> {
    input(cfg, &["keyevent", &code.to_string()])
}

pub fn text(cfg: &Cfg, s: &str) -> Result<String, String> {
    let escaped = s.replace(' ', "%s");
    input(cfg, &["text", &escaped])
}

pub fn start(cfg: &Cfg, action: &str) -> Result<String, String> {
    adb(
        cfg,
        &["shell", "am", "start", "-a", action, "--user", &cfg.user],
    )
}

/// Turn the screen off / wake it.
pub fn screen_off(cfg: &Cfg) -> Result<String, String> {
    key(cfg, 26)
}

/// Which user owns the foreground right now.
pub fn current_user(cfg: &Cfg) -> Result<String, String> {
    shell(cfg, "am get-current-user").map(|s| s.trim().to_string())
}

/// Put the phone on `user` and wait for the switch to actually land. No-op when
/// the phone is already there: `am switch-user` is heavy and must be avoided.
fn switch_to(cfg: &Cfg, user: &str) -> Result<(), String> {
    if current_user(cfg)? == user {
        return Ok(());
    }
    // A user that was switched away from may be stopped, in which case
    // `am switch-user` silently does nothing. Starting it first makes the
    // switch stick. `am start-user` succeeds (exit 0) even when already running.
    for attempt in 0..2 {
        let _ = shell(cfg, &format!("am start-user {user}"));
        shell(cfg, &format!("am switch-user {user}"))?;
        // a user switch takes seconds; poll until the foreground matches
        let rounds = if attempt == 0 { 80 } else { 40 };
        for _ in 0..rounds {
            if current_user(cfg).map(|u| u == user).unwrap_or(false) {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    Err(format!(
        "phone did not switch to user {user} (still {})",
        current_user(cfg).unwrap_or_else(|_| "?".into())
    ))
}

/// The share sheet can only be shown by the foreground user, and only user 0's
/// gallery is writable, so make sure the phone is on `cfg.user` first.
pub fn ensure_user(cfg: &Cfg) -> Result<(), String> {
    switch_to(cfg, &cfg.user)
}

/// Push a local file into the phone's gallery. Returns the content:// uri.
/// Must be called from a worker thread.
pub fn push(cfg: &Cfg, path: &str) -> Result<String, String> {
    ensure_user(cfg)?;
    let out = Command::new(&cfg.push_bin)
        .arg(path)
        .args(["--user", &cfg.user, "--emit-uri"])
        .env("NOX_XFER_USER", &cfg.user)
        .output()
        .map_err(|e| format!("{}: {e}", cfg.push_bin))?;
    if !out.status.success() {
        return Err(format!(
            "{} failed: {}",
            cfg.push_bin,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let so = String::from_utf8_lossy(&out.stdout);
    so.split_whitespace()
        .find(|t| t.starts_with("content://media/"))
        .map(|s| s.to_string())
        .ok_or_else(|| format!("no content://media/ uri in output: {}", so.trim()))
}

/// Open the share sheet for an already indexed uri. With NOX_SHARE_DRYRUN=1 the
/// helper only prints the commands and touches nothing (used by the selftest).
pub fn share_uri(cfg: &Cfg, uri: &str) -> Result<(), String> {
    let mut cmd = Command::new(&cfg.share_bin);
    cmd.args(["--user", &cfg.user, "--uri", uri]);
    if std::env::var("NOX_SHARE_DRYRUN")
        .map(|v| v == "1")
        .unwrap_or(false)
    {
        cmd.arg("--dry-run");
    }
    let out = cmd.output().map_err(|e| format!("{}: {e}", cfg.share_bin))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

// --------------------------------------------------------------- selftest

/// A 64x64 PNG is enough for MediaStore to accept and index the row, and it
/// keeps the selftest free of any external tool (ffmpeg, python, ...).
const SELFTEST_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x40, 0x08, 0x02, 0x00, 0x00, 0x00, 0x25, 0x0b, 0xe6,
    0x89, 0x00, 0x00, 0x00, 0x4f, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xed, 0xcf, 0x41, 0x09, 0x00,
    0x00, 0x08, 0x04, 0xb0, 0x8b, 0x73, 0xfd, 0xf3, 0x18, 0xc6, 0x08, 0xbe, 0x85, 0xc1, 0x0a, 0x2c,
    0xd3, 0xbe, 0x16, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x81, 0xcb, 0x02, 0xf3, 0x93, 0xc1, 0x0f, 0x96, 0xf1, 0xaa, 0x8d, 0x00, 0x00, 0x00, 0x00,
    0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[derive(Debug)]
struct MediaRow {
    id: String,
    data: String,
}

/// One field of a `content query` row line: `_id=19, _display_name=x, ...`.
fn row_field(line: &str, key: &str) -> Option<String> {
    let i = line.find(key)?;
    let rest = &line[i + key.len()..];
    let end = rest.find(',').unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

fn parse_media_rows(out: &str) -> Vec<MediaRow> {
    out.lines()
        .filter_map(|line| {
            let id = row_field(line, "_id=")?;
            let data = row_field(line, "_data=").unwrap_or_default();
            Some(MediaRow { id, data })
        })
        .collect()
}

/// All MediaStore image rows whose `_display_name` is exactly `name`.
fn media_rows(cfg: &Cfg, name: &str) -> Result<Vec<MediaRow>, String> {
    let cmd = format!(
        "content query --user {} --uri content://media/external/images/media \
         --projection _id:_display_name:_data --where \"_display_name='{name}'\"",
        cfg.user
    );
    let out = shell(cfg, &cmd)?;
    Ok(parse_media_rows(&out))
}

fn uri_id(uri: &str) -> Option<String> {
    let seg = uri.trim_end_matches('/').rsplit('/').next()?;
    if !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()) {
        Some(seg.to_string())
    } else {
        None
    }
}

fn file_exists(cfg: &Cfg, path: &str) -> Result<bool, String> {
    let out = shell(cfg, &format!("test -e '{path}' && echo yes || echo no"))?;
    Ok(out.trim() == "yes")
}

fn unique_tag() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{}", std::process::id(), nanos)
}

/// Best-effort cleanup that also runs on early return / panic. It only ever
/// touches the uniquely named row and file this selftest created.
struct Cleanup<'a> {
    cfg: &'a Cfg,
    name: String,
    local: String,
    /// device paths that may hold our uniquely named file
    candidates: Vec<String>,
    /// MediaStore `_id`s we are allowed to delete
    ids: Vec<String>,
    /// true once we have observed a row that we created
    created: bool,
    original_user: String,
    done: bool,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.run();
        }
    }
}

impl Cleanup<'_> {
    fn run(&mut self) -> Result<(), String> {
        if self.done {
            return Ok(());
        }
        let mut errs: Vec<String> = Vec::new();

        // 1. delete the MediaStore row(s) we created (matched by unique name)
        if self.created {
            if let Ok(rows) = media_rows(self.cfg, &self.name) {
                for r in rows {
                    if !self.ids.contains(&r.id) {
                        self.ids.push(r.id);
                    }
                    if !r.data.is_empty() && !self.candidates.contains(&r.data) {
                        self.candidates.push(r.data);
                    }
                }
            }
            for id in self.ids.clone() {
                let cmd = format!(
                    "content delete --user {} --uri content://media/external/images/media/{id}",
                    self.cfg.user
                );
                if let Err(e) = shell(self.cfg, &cmd) {
                    errs.push(format!("content delete {id}: {e}"));
                }
            }
        }

        // 2. remove the staged device file - never anything but our unique name
        for p in self.candidates.clone() {
            let ours = std::path::Path::new(&p)
                .file_name()
                .map(|f| f.to_string_lossy().as_ref() == self.name)
                .unwrap_or(false);
            if ours {
                if let Err(e) = shell(self.cfg, &format!("rm -f '{p}'")) {
                    errs.push(format!("rm {p}: {e}"));
                }
            }
        }

        // 3. remove the local staged file
        match std::fs::remove_file(&self.local) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => errs.push(format!("remove {}: {e}", self.local)),
        }

        // 4. put the foreground user back where we found it
        if !self.original_user.is_empty() && self.original_user != self.cfg.user {
            if let Err(e) = switch_to(self.cfg, &self.original_user) {
                errs.push(format!("restore user {}: {e}", self.original_user));
            }
        }

        self.done = true;
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs.join("; "))
        }
    }
}

fn self_test_steps(cfg: &Cfg, name: &str, local: &str, g: &mut Cleanup) -> Result<(), String> {
    // (b) a small, uniquely named file in /tmp
    std::fs::write(local, SELFTEST_PNG).map_err(|e| format!("write {local}: {e}"))?;

    // (c) BEFORE: no row may carry this unique name yet
    let before = media_rows(cfg, name)?;
    if !before.is_empty() {
        return Err(format!(
            "a MediaStore row for {name} already existed before the push: {:?}",
            before.iter().map(|r| &r.id).collect::<Vec<_>>()
        ));
    }

    // push() runs ensure_user() itself, so the gallery is mounted and indexed
    // into cfg.user. The returned uri must be a content://media/ uri.
    let uri = push(cfg, local)?;
    // We now own the unique name, so cleanup must run even if the confirmation
    // query below fails. Before-push was proven empty, so any row with this
    // name from here on is ours.
    g.created = true;
    let id = uri_id(&uri).ok_or_else(|| format!("uri has no numeric _id: {uri}"))?;
    g.ids.push(id.clone());

    // now a row must exist for that exact _display_name, and its _id must be
    // the uri's last path segment
    let rows = media_rows(cfg, name)?;
    if rows.is_empty() {
        return Err(format!("no MediaStore row for {name} after push ({uri})"));
    }
    for r in &rows {
        if !g.ids.contains(&r.id) {
            g.ids.push(r.id.clone());
        }
        if !r.data.is_empty() && !g.candidates.contains(&r.data) {
            g.candidates.push(r.data.clone());
        }
    }
    if !rows.iter().any(|r| r.id == id) {
        return Err(format!(
            "row for {name} exists but _id={id} (from {uri}) is not among {:?}",
            rows.iter().map(|r| &r.id).collect::<Vec<_>>()
        ));
    }

    // (d) dry-run share: force the flag so Instagram is never launched
    std::env::set_var("NOX_SHARE_DRYRUN", "1");
    share_uri(cfg, &uri)?;
    Ok(())
}

/// End-to-end device proof used by src/bin/xfer-selftest.rs - push a file,
/// assert the MediaStore row exists, share-dry-run, then delete both the row and
/// the file so the phone is left exactly as found.
pub fn self_test(cfg: &Cfg) -> Result<(), String> {
    // (a) the device must answer
    let original_user = current_user(cfg).map_err(|e| format!("current_user: {e}"))?;

    let name = format!("nox-selftest-{}.png", unique_tag());
    let local = format!("/tmp/{name}");
    let mut g = Cleanup {
        cfg,
        name: name.clone(),
        local: local.clone(),
        candidates: vec![format!("/storage/emulated/0/Pictures/pixel-push/{name}")],
        ids: Vec::new(),
        created: false,
        original_user,
        done: false,
    };

    let mut errs: Vec<String> = Vec::new();
    if let Err(e) = self_test_steps(cfg, &name, &local, &mut g) {
        errs.push(e);
    }
    // (e) cleanup always runs, even if the steps above failed
    if let Err(e) = g.run() {
        errs.push(format!("cleanup: {e}"));
    }

    // prove the phone is back to its old self
    match media_rows(cfg, &name) {
        Ok(rows) if rows.is_empty() => {}
        Ok(rows) => errs.push(format!("MediaStore still has {} row(s) for {name}", rows.len())),
        Err(e) => errs.push(format!("post-cleanup query: {e}")),
    }
    for p in g.candidates.clone() {
        match file_exists(cfg, &p) {
            Ok(true) => errs.push(format!("device file still present: {p}")),
            Ok(false) => {}
            Err(e) => errs.push(format!("file check {p}: {e}")),
        }
    }
    if std::path::Path::new(&local).exists() {
        errs.push(format!("local file still present: {local}"));
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}
