//! Device side of the adb input verbs. Everything here blocks on adb, so it
//! must run on a worker thread - never on the UI thread.
//!
//! (The MediaStore push/index/share pipeline and its selftest were removed
//! with the transfer queue and the Instagram panel; the input verbs and the
//! console/status `shell()` are what remains.)
use std::process::Command;

#[derive(Clone, Debug)]
pub struct Cfg {
    pub serial: String,
    /// the Android user the app drives: `am start --user`, `--emit-uri` era is
    /// gone but the probe and `am start` still scope to it
    pub user: String,
}

impl Cfg {
    pub fn from_env() -> Cfg {
        Cfg {
            serial: std::env::var("NOX_SERIAL").unwrap_or_else(|_| "DEFAULTSERIAL".into()),
            user: std::env::var("NOX_XFER_USER").unwrap_or_else(|_| "0".into()),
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

// (the MediaStore push/index/share pipeline and its selftest were removed
// with the transfer queue; the input verbs above are what remains.)
