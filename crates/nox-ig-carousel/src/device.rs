//! The device seam: everything that touches the phone is behind `Device`, so the
//! poster can be tested against a `FakeDevice` and previewed against a
//! `DryRunDevice` without an adb server in sight.
//!
//! `AdbDevice` is the real one. It is deliberately self-contained (plain `adb`,
//! no host helper scripts) so this crate can ship on its own; when the chrome's
//! `pixel-push` helper is present it is used instead, because it knows the
//! MediaStore quirks of this phone.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::process::Command;

/// Everything a poster may do to a phone.
pub trait Device {
    /// Make sure the foreground Android user is `user` (Instagram lives on
    /// user 0). Blocking; poll until the switch landed.
    fn ensure_user(&self, user: &str) -> Result<(), String>;
    fn current_user(&self) -> Result<String, String>;
    /// Push one local file, index it, and return its `content://media/...` uri.
    fn push(&self, path: &str, user: &str) -> Result<String, String>;
    /// SEND / SEND_MULTIPLE share intent for already indexed uris.
    fn share_multi(
        &self,
        uris: &[String],
        mime: &str,
        app: &str,
        user: &str,
    ) -> Result<(), String>;
    fn tap(&self, x: i32, y: i32) -> Result<(), String>;
    /// Raw shell payload for `input text` (already escaped by `caption::*`).
    fn type_text(&self, payload: &str) -> Result<(), String>;
    fn press(&self, keycode: i32) -> Result<(), String>;
    /// `uiautomator dump` -> the raw XML document.
    fn dump_ui(&self) -> Result<String, String>;
    /// `screencap` on the device, written to `local` on the host.
    fn screenshot(&self, local: &str) -> Result<(), String>;
    /// Foreground activity string, e.g. `com.instagram.android/.MainTabActivity`.
    fn foreground(&self) -> Result<String, String>;
    /// Wall-clock pause between steps. The fake device records it and returns
    /// immediately, so tests never sleep.
    fn settle(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// One recorded fake call. `FakeDevice` pushes these; tests assert the order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    EnsureUser(String),
    CurrentUser,
    Push(String),
    ShareMulti(Vec<String>),
    Tap(i32, i32),
    TypeText(String),
    Press(i32),
    DumpUi,
    Screenshot(String),
    Foreground,
    Settle(u64),
}

/// The real device: `adb -s <serial> shell ...`, nothing else.
#[derive(Clone, Debug)]
pub struct AdbDevice {
    pub serial: String,
    /// where pushed slides land on the phone, e.g. /sdcard/Pictures/nox-ig
    pub remote_dir: String,
    /// use the chrome's `pixel-push` helper when it exists
    pub push_bin: Option<String>,
}

impl AdbDevice {
    pub fn from_env() -> AdbDevice {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
        let helper = format!("{home}/.local/bin/pixel-push");
        AdbDevice {
            serial: std::env::var("NOX_SERIAL").unwrap_or_else(|_| "DEFAULTSERIAL".into()),
            remote_dir: std::env::var("NOX_IG_REMOTE")
                .unwrap_or_else(|_| "/sdcard/Pictures/nox-ig".into()),
            push_bin: std::path::Path::new(&helper)
                .is_file()
                .then_some(helper),
        }
    }
    pub fn adb(&self, args: &[&str]) -> Result<String, String> {
        let out = Command::new("adb")
            .args(["-s", &self.serial])
            .args(args)
            .output()
            .map_err(|e| format!("adb -s {} {}: {e}", self.serial, args.join(" ")))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let so = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let detail = if err.is_empty() { so } else { err };
            return Err(format!(
                "adb -s {} {} failed: {detail}",
                self.serial,
                args.join(" ")
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }
    pub fn shell(&self, cmd: &str) -> Result<String, String> {
        self.adb(&["shell", cmd])
            .map_err(|e| format!("shell `{cmd}`: {e}"))
    }

    /// `adb push` + MediaStore index, for hosts without `pixel-push`.
    fn push_fallback(&self, path: &str, user: &str) -> Result<String, String> {
        let src = Path::new(path);
        let name = src
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("push {path}: not a file path"))?;
        let bundle = src
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("bundle");
        let bundle = sanitize(bundle);
        let remote_dir = format!("{}/{}", self.remote_dir.trim_end_matches('/'), bundle);
        let remote_path = format!("{remote_dir}/{name}");

        self.shell(&format!("mkdir -p {}", shq(&remote_dir)))
            .map_err(|e| format!("push {path}: mkdir {remote_dir}: {e}"))?;
        self.adb(&["push", path, &remote_path])
            .map_err(|e| format!("push {path}: adb push -> {remote_path}: {e}"))?;

        let scan = format!(
            "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d {}",
            shq(&format!("file://{remote_path}"))
        );
        self.shell(&scan)
            .map_err(|e| format!("push {path}: media scan {remote_path}: {e}"))?;

        let where_clause = format!("_data={}", shq(&remote_path));
        let query = format!(
            "content query --user {user} --uri content://media/external/images/media \
             --projection _id:_data --where {}",
            shq(&where_clause)
        );
        let mut last = String::new();
        for attempt in 0..10 {
            match self.shell(&query) {
                Ok(out) => {
                    if let Some(id) = parse_media_id(&out) {
                        return Ok(format!("content://media/external/images/media/{id}"));
                    }
                    last = format!("no MediaStore row for {remote_path}");
                }
                Err(e) => last = e,
            }
            if attempt < 9 {
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
        Err(format!(
            "push {path}: {last} (query: `{query}`)"
        ))
    }
}

fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if out.trim_matches('-').is_empty() {
        "bundle".into()
    } else {
        out
    }
}

/// Single-quote a token for the phone's shell (`adb shell` takes one string).
fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn parse_media_id(out: &str) -> Option<String> {
    for line in out.lines() {
        if let Some(i) = line.find("_id=") {
            let digits: String = line[i + 4..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() {
                return Some(digits);
            }
        }
    }
    None
}

fn am_start_failed(out: &str) -> bool {
    let l = out.to_lowercase();
    l.contains("error") || l.contains("exception") || l.contains("does not exist")
}

fn foreground_component(dumpsys: &str) -> Option<String> {
    for line in dumpsys.lines() {
        let Some(pos) = line.find("mCurrentFocus=").or_else(|| line.find("mFocusedApp=")) else {
            continue;
        };
        let rest = &line[pos..];
        let rest = rest.split_once('=').map(|(_, v)| v).unwrap_or(rest);
        let inner = rest
            .split_once('{')
            .and_then(|(_, v)| v.rsplit_once('}').map(|(a, _)| a))
            .unwrap_or(rest);
        if let Some(tok) = inner
            .split_whitespace()
            .filter(|t| t.contains('/'))
            .last()
        {
            let comp = tok.trim().trim_end_matches('}');
            if !comp.is_empty() {
                return Some(comp.to_string());
            }
        }
    }
    None
}

impl Device for AdbDevice {
    fn ensure_user(&self, user: &str) -> Result<(), String> {
        let current = self.current_user()?;
        if current == user {
            return Ok(());
        }
        let _ = self.shell(&format!("am start-user {user}"));
        self.shell(&format!("am switch-user {user}"))
            .map_err(|e| format!("ensure_user {user}: am switch-user: {e}"))?;
        let mut last = current;
        for _ in 0..80 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            match self.current_user() {
                Ok(u) if u == user => return Ok(()),
                Ok(u) => last = u,
                Err(e) => last = format!("<{e}>"),
            }
        }
        Err(format!(
            "ensure_user {user}: phone never switched to user {user} after 20s (current user: {last})"
        ))
    }

    fn current_user(&self) -> Result<String, String> {
        self.shell("am get-current-user")
            .map(|s| s.trim().to_string())
            .map_err(|e| format!("current_user: {e}"))
    }

    fn push(&self, path: &str, user: &str) -> Result<String, String> {
        if let Some(bin) = &self.push_bin {
            let out = Command::new(bin)
                .arg(path)
                .args(["--user", user, "--emit-uri"])
                .env("NOX_XFER_USER", user)
                .output()
                .map_err(|e| format!("push {path}: {bin} {path} --user {user} --emit-uri: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(format!(
                    "push {path}: {bin} --user {user} --emit-uri failed: {err}"
                ));
            }
            let so = String::from_utf8_lossy(&out.stdout);
            so.split_whitespace()
                .find(|t| t.starts_with("content://media/"))
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    format!(
                        "push {path}: no content://media/ uri from {bin} --user {user} --emit-uri: {}",
                        so.trim()
                    )
                })
        } else {
            self.push_fallback(path, user)
        }
    }

    fn share_multi(
        &self,
        uris: &[String],
        mime: &str,
        app: &str,
        user: &str,
    ) -> Result<(), String> {
        if uris.is_empty() {
            return Err("share_multi: no uris to share".into());
        }
        let action = if uris.len() == 1 {
            "android.intent.action.SEND"
        } else {
            "android.intent.action.SEND_MULTIPLE"
        };
        let mut cmd = format!("am start -a {action}");
        if uris.len() == 1 {
            cmd.push_str(&format!(
                " --eu android.intent.extra.STREAM {}",
                shq(&uris[0])
            ));
        } else {
            cmd.push_str(&format!(
                " --esa android.intent.extra.STREAM {}",
                shq(&uris.join(","))
            ));
        }
        cmd.push_str(" --grant-read-uri-permission");
        cmd.push_str(&format!(" --user {}", shq(user)));
        cmd.push_str(&format!(" -t {}", shq(mime)));
        let plain = cmd.clone();
        if app == "instagram" {
            cmd.push_str(
                " -n com.instagram.android/com.instagram.share.handleractivity.ShareHandlerActivity",
            );
        }
        let out = self.shell(&cmd);
        match out {
            Ok(s) if !am_start_failed(&s) => Ok(()),
            first => {
                if app == "instagram" {
                    match self.shell(&plain) {
                        Ok(s) if !am_start_failed(&s) => return Ok(()),
                        Ok(s) => {
                            return Err(format!(
                                "share_multi: am start `{plain}` reported an error: {}",
                                s.trim()
                            ))
                        }
                        Err(e) => {
                            return Err(format!("share_multi: chooser fallback failed: {e}"))
                        }
                    }
                }
                match first {
                    Ok(s) => Err(format!(
                        "share_multi: am start `{cmd}` reported an error: {}",
                        s.trim()
                    )),
                    Err(e) => Err(format!("share_multi: {e}")),
                }
            }
        }
    }

    fn tap(&self, x: i32, y: i32) -> Result<(), String> {
        self.shell(&format!("input tap {x} {y}"))
            .map(|_| ())
            .map_err(|e| format!("tap {x} {y}: {e}"))
    }

    fn type_text(&self, payload: &str) -> Result<(), String> {
        self.shell(&format!("input text {payload}"))
            .map(|_| ())
            .map_err(|e| format!("type_text `{payload}`: {e}"))
    }

    fn press(&self, keycode: i32) -> Result<(), String> {
        self.shell(&format!("input keyevent {keycode}"))
            .map(|_| ())
            .map_err(|e| format!("press {keycode}: {e}"))
    }

    fn dump_ui(&self) -> Result<String, String> {
        self.shell("uiautomator dump /sdcard/nox-ui.xml")
            .map_err(|e| format!("dump_ui: uiautomator dump: {e}"))?;
        match self.adb(&["exec-out", "cat", "/sdcard/nox-ui.xml"]) {
            Ok(s) if !s.trim().is_empty() => Ok(s),
            Ok(_) => self
                .shell("cat /sdcard/nox-ui.xml")
                .map_err(|e| format!("dump_ui: shell cat /sdcard/nox-ui.xml: {e}")),
            Err(first) => self.shell("cat /sdcard/nox-ui.xml").map_err(|e| {
                format!(
                    "dump_ui: exec-out cat failed: {first}; shell cat /sdcard/nox-ui.xml failed: {e}"
                )
            }),
        }
    }

    fn screenshot(&self, local: &str) -> Result<(), String> {
        let p = Path::new(local);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    format!("screenshot {local}: create {}: {e}", parent.display())
                })?;
            }
        }
        let out = Command::new("adb")
            .args(["-s", &self.serial, "exec-out", "screencap", "-p"])
            .output()
            .map_err(|e| format!("screenshot {local}: adb exec-out screencap -p: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "screenshot {local}: adb exec-out screencap -p failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        std::fs::write(p, &out.stdout)
            .map_err(|e| format!("screenshot {local}: write: {e}"))
    }

    fn foreground(&self) -> Result<String, String> {
        let out = self
            .shell("dumpsys window")
            .map_err(|e| format!("foreground: dumpsys window: {e}"))?;
        foreground_component(&out)
            .ok_or_else(|| "foreground: dumpsys window has no mCurrentFocus/mFocusedApp".into())
    }
}

/// Records every call, prints the adb command it would have run, and guesses
/// plausible answers (uris, a composer UI tree). Used by `nox-ig --dry-run`.
#[derive(Debug, Default)]
pub struct DryRunDevice {
    pub log: RefCell<Vec<String>>,
    pub next_uri: RefCell<u32>,
    /// What `am get-current-user` would answer. A dry run never asks the
    /// phone, so this is `NOX_IG_CURRENT_USER` or "0".
    pub current: String,
}

impl DryRunDevice {
    pub fn new() -> DryRunDevice {
        DryRunDevice {
            current: std::env::var("NOX_IG_CURRENT_USER").unwrap_or_else(|_| "0".into()),
            ..DryRunDevice::default()
        }
    }
    /// Pretend the phone is on `user` (the chrome passes the profile it is
    /// mirroring, so a dry run resolves the same way a live one would).
    pub fn with_current(mut self, user: &str) -> DryRunDevice {
        self.current = user.to_string();
        self
    }
    pub fn lines(&self) -> Vec<String> {
        self.log.borrow().clone()
    }
}

const DRY_UI: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node text="Write a caption" resource-id="com.instagram.android:id/caption_text_view" class="android.widget.EditText" clickable="true" bounds="[0,300][1080,900]" /><node text="Next" resource-id="com.instagram.android:id/next_button" class="android.widget.Button" clickable="true" bounds="[840,2100][1056,2220]" /><node text="Share" resource-id="com.instagram.android:id/share_button" class="android.widget.Button" clickable="true" bounds="[840,2100][1056,2220]" /></hierarchy>"#;

fn dry_serial() -> String {
    std::env::var("NOX_SERIAL").unwrap_or_else(|_| "DEFAULTSERIAL".into())
}

impl DryRunDevice {
    fn note(&self, line: impl Into<String>) {
        self.log.borrow_mut().push(line.into());
    }
    fn adb_line(&self, args: &str) -> String {
        format!("+ adb -s {} {args}", dry_serial())
    }
}

impl Device for DryRunDevice {
    fn ensure_user(&self, user: &str) -> Result<(), String> {
        self.note(format!(
            "+ ensure user {user}: adb -s {} shell am start-user {user}; adb -s {} shell am switch-user {user}",
            dry_serial(),
            dry_serial()
        ));
        Ok(())
    }
    fn current_user(&self) -> Result<String, String> {
        self.note(self.adb_line("shell am get-current-user"));
        Ok(self.current.clone())
    }
    fn push(&self, path: &str, user: &str) -> Result<String, String> {
        let mut n = self.next_uri.borrow_mut();
        *n += 1;
        let uri = format!("content://media/external/images/media/{n}");
        self.note(format!("+ push {path} (user {user}) -> {uri}"));
        Ok(uri)
    }
    fn share_multi(
        &self,
        uris: &[String],
        mime: &str,
        app: &str,
        user: &str,
    ) -> Result<(), String> {
        let action = if uris.len() == 1 {
            "android.intent.action.SEND"
        } else {
            "android.intent.action.SEND_MULTIPLE"
        };
        let extra = if uris.len() == 1 {
            format!("--eu android.intent.extra.STREAM {}", uris.join(","))
        } else {
            format!("--esa android.intent.extra.STREAM {}", uris.join(","))
        };
        self.note(self.adb_line(&format!(
            "shell am start -a {action} {extra} --grant-read-uri-permission --user {user} -t {mime} (app {app})"
        )));
        Ok(())
    }
    fn tap(&self, x: i32, y: i32) -> Result<(), String> {
        self.note(self.adb_line(&format!("shell input tap {x} {y}")));
        Ok(())
    }
    fn type_text(&self, payload: &str) -> Result<(), String> {
        self.note(self.adb_line(&format!("shell input text {payload}")));
        Ok(())
    }
    fn press(&self, keycode: i32) -> Result<(), String> {
        self.note(self.adb_line(&format!("shell input keyevent {keycode}")));
        Ok(())
    }
    fn dump_ui(&self) -> Result<String, String> {
        self.note(self.adb_line(
            "shell uiautomator dump /sdcard/nox-ui.xml && adb exec-out cat /sdcard/nox-ui.xml",
        ));
        Ok(DRY_UI.into())
    }
    fn screenshot(&self, local: &str) -> Result<(), String> {
        self.note(self.adb_line(&format!("exec-out screencap -p > {local}")));
        Ok(())
    }
    fn foreground(&self) -> Result<String, String> {
        self.note(self.adb_line("shell dumpsys window"));
        Ok("com.instagram.android/.MainTabActivity".into())
    }
    fn settle(&self, ms: u64) {
        self.note(format!("+ sleep {ms}ms (dry-run: not sleeping)"));
    }
}

/// Scripted device for unit tests: records calls, replays queued UI dumps, and
/// fails only where a test tells it to.
#[derive(Debug, Default)]
pub struct FakeDevice {
    pub calls: RefCell<Vec<Call>>,
    /// dumped documents, popped in order; the last one is reused when the queue
    /// runs dry (a composer that stops changing is the normal case)
    pub dumps: RefCell<VecDeque<Result<String, String>>>,
    /// pushes that must fail: 0-based index among pushes
    pub fail_push_at: RefCell<Option<usize>>,
    /// true once a "Post shared" dump was served in this fake run
    pub shared_seen: RefCell<bool>,
    /// the most recent successful dump, replayed once `dumps` runs dry
    pub last_dump: RefCell<Option<String>>,
    /// what `am get-current-user` answers (default "0", the Pixel's owner)
    pub current: RefCell<String>,
}

impl FakeDevice {
    pub fn new() -> FakeDevice {
        FakeDevice::default()
    }
    /// A phone that is currently on `user`; tests use this to prove that a
    /// bundle naming another profile does NOT switch it by itself.
    pub fn with_current(user: &str) -> FakeDevice {
        let d = FakeDevice::new();
        *d.current.borrow_mut() = user.to_string();
        d
    }
    pub fn with_dumps(dumps: &[&str]) -> FakeDevice {
        let d = FakeDevice::new();
        for s in dumps {
            d.dumps.borrow_mut().push_back(Ok((*s).to_string()));
        }
        d
    }
    pub fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }
    pub fn pushes(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .filter_map(|c| match c {
                Call::Push(p) => Some(p.clone()),
                _ => None,
            })
            .collect()
    }
    pub fn typed(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .filter_map(|c| match c {
                Call::TypeText(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }
    pub fn taps(&self) -> Vec<(i32, i32)> {
        self.calls
            .borrow()
            .iter()
            .filter_map(|c| match c {
                Call::Tap(x, y) => Some((*x, *y)),
                _ => None,
            })
            .collect()
    }
}
impl Device for FakeDevice {
    fn ensure_user(&self, user: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(Call::EnsureUser(user.into()));
        Ok(())
    }
    fn current_user(&self) -> Result<String, String> {
        self.calls.borrow_mut().push(Call::CurrentUser);
        let u = self.current.borrow().clone();
        Ok(if u.is_empty() { "0".into() } else { u })
    }
    fn push(&self, path: &str, _user: &str) -> Result<String, String> {
        let index = self
            .calls
            .borrow()
            .iter()
            .filter(|c| matches!(c, Call::Push(_)))
            .count();
        self.calls.borrow_mut().push(Call::Push(path.into()));
        if *self.fail_push_at.borrow() == Some(index) {
            return Err(format!("fake: push failed for {path}"));
        }
        Ok(format!("content://media/external/images/media/{}", index + 1))
    }
    fn share_multi(
        &self,
        uris: &[String],
        _mime: &str,
        _app: &str,
        _user: &str,
    ) -> Result<(), String> {
        self.calls
            .borrow_mut()
            .push(Call::ShareMulti(uris.to_vec()));
        Ok(())
    }
    fn tap(&self, x: i32, y: i32) -> Result<(), String> {
        self.calls.borrow_mut().push(Call::Tap(x, y));
        Ok(())
    }
    fn type_text(&self, payload: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(Call::TypeText(payload.into()));
        Ok(())
    }
    fn press(&self, keycode: i32) -> Result<(), String> {
        self.calls.borrow_mut().push(Call::Press(keycode));
        Ok(())
    }
    fn dump_ui(&self) -> Result<String, String> {
        self.calls.borrow_mut().push(Call::DumpUi);
        match self.dumps.borrow_mut().pop_front() {
            Some(Ok(xml)) => {
                if xml.to_lowercase().contains("post shared") {
                    *self.shared_seen.borrow_mut() = true;
                }
                *self.last_dump.borrow_mut() = Some(xml.clone());
                Ok(xml)
            }
            Some(Err(e)) => Err(e),
            None => match self.last_dump.borrow().clone() {
                Some(xml) => Ok(xml),
                None => Err("fake: no ui dumps scripted".into()),
            },
        }
    }
    fn screenshot(&self, local: &str) -> Result<(), String> {
        self.calls
            .borrow_mut()
            .push(Call::Screenshot(local.into()));
        Ok(())
    }
    fn foreground(&self) -> Result<String, String> {
        self.calls.borrow_mut().push(Call::Foreground);
        Ok("com.instagram.android/.MainTabActivity".into())
    }
    fn settle(&self, ms: u64) {
        self.calls.borrow_mut().push(Call::Settle(ms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSER: &str = r#"<node text="Write a caption" class="android.widget.EditText" bounds="[0,300][1080,900]"/>"#;
    const COMPOSER_2: &str = r#"<node text="Share" class="android.widget.Button" bounds="[840,2100][1056,2220]"/>"#;

    #[test]
    fn fake_records_full_call_order() {
        let dev = FakeDevice::with_dumps(&[COMPOSER, COMPOSER_2]);
        dev.ensure_user("0").unwrap();
        assert_eq!(dev.push("slides/slide-1.png", "0").unwrap(), "content://media/external/images/media/1");
        assert_eq!(dev.push("slides/slide-2.png", "0").unwrap(), "content://media/external/images/media/2");
        let uris = vec![
            "content://media/external/images/media/1".to_string(),
            "content://media/external/images/media/2".to_string(),
        ];
        dev.share_multi(&uris, "image/*", "instagram", "0").unwrap();
        dev.tap(540, 1800).unwrap();
        dev.type_text("'hello%sworld'").unwrap();
        dev.press(66).unwrap();
        assert_eq!(dev.dump_ui().unwrap(), COMPOSER);
        assert_eq!(dev.dump_ui().unwrap(), COMPOSER_2);
        dev.settle(700);

        assert_eq!(
            dev.calls(),
            vec![
                Call::EnsureUser("0".into()),
                Call::Push("slides/slide-1.png".into()),
                Call::Push("slides/slide-2.png".into()),
                Call::ShareMulti(uris.clone()),
                Call::Tap(540, 1800),
                Call::TypeText("'hello%sworld'".into()),
                Call::Press(66),
                Call::DumpUi,
                Call::DumpUi,
                Call::Settle(700),
            ]
        );
        assert_eq!(dev.pushes(), vec!["slides/slide-1.png", "slides/slide-2.png"]);
        assert_eq!(dev.typed(), vec!["'hello%sworld'"]);
        assert_eq!(dev.taps(), vec![(540, 1800)]);
    }

    #[test]
    fn fake_repeats_last_dump_and_errors_without_one() {
        let dev = FakeDevice::with_dumps(&[COMPOSER]);
        assert_eq!(dev.dump_ui().unwrap(), COMPOSER);
        // queue is dry: the last successful document is served again
        assert_eq!(dev.dump_ui().unwrap(), COMPOSER);
        assert_eq!(dev.dump_ui().unwrap(), COMPOSER);
        assert_eq!(dev.calls(), vec![Call::DumpUi, Call::DumpUi, Call::DumpUi]);

        let empty = FakeDevice::new();
        assert_eq!(empty.dump_ui().unwrap_err(), "fake: no ui dumps scripted");
        assert_eq!(empty.calls(), vec![Call::DumpUi]);

        // an error-only script never had a successful dump to repeat
        let errored = FakeDevice::new();
        errored.dumps.borrow_mut().push_back(Err("boom".into()));
        assert_eq!(errored.dump_ui().unwrap_err(), "boom");
        assert_eq!(errored.dump_ui().unwrap_err(), "fake: no ui dumps scripted");
    }

    #[test]
    fn fake_fail_push_at() {
        let dev = FakeDevice::new();
        *dev.fail_push_at.borrow_mut() = Some(1);
        assert_eq!(dev.push("a.png", "0").unwrap(), "content://media/external/images/media/1");
        let err = dev.push("b.png", "0").unwrap_err();
        assert!(err.contains("b.png"), "{err}");
        // index counts failed pushes too, so the next one succeeds
        assert_eq!(dev.push("c.png", "0").unwrap(), "content://media/external/images/media/3");
    }

    #[test]
    fn dry_run_logs_and_increments_uris() {
        let dev = DryRunDevice::new();
        dev.ensure_user("10").unwrap();
        let u1 = dev.push("slides/slide-1.png", "10").unwrap();
        let u2 = dev.push("slides/slide-2.png", "10").unwrap();
        assert_eq!(u1, "content://media/external/images/media/1");
        assert_eq!(u2, "content://media/external/images/media/2");
        dev.share_multi(&[u1.clone(), u2.clone()], "image/*", "instagram", "10").unwrap();
        dev.tap(540, 1800).unwrap();
        dev.type_text("'hi'").unwrap();
        dev.press(66).unwrap();
        let ui = dev.dump_ui().unwrap();
        assert!(ui.contains("android.widget.EditText"));
        dev.screenshot("/tmp/nox-shot.png").unwrap();
        assert_eq!(dev.foreground().unwrap(), "com.instagram.android/.MainTabActivity");
        dev.settle(700);

        let lines = dev.lines();
        assert_eq!(lines.len(), 11);
        assert!(lines[1].contains("+ push slides/slide-1.png"));
        assert!(lines[1].contains(&u1));
        assert!(lines.iter().any(|l| l.contains("shell input tap 540 1800")));
        assert!(lines.iter().any(|l| l.contains("sleep 700ms")));
    }
}
