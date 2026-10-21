//! The posting state machine.
//!
//! `run()` is the whole flow: check the marker, make sure the right Android
//! user is foreground, push and index every slide, fire the SEND_MULTIPLE share
//! intent at Instagram, wait for the composer, type the caption line by line,
//! and - only when the caller explicitly approved auto-share - tap Share and
//! wait for the "Post shared" screen before writing the `.nox-posted` marker.
//!
//! Default is **stop before Share**: the composer is filled and the human taps
//! the button. A carousel is a real post; the machine must never be able to
//! publish one by accident.

use std::path::Path;

use crate::device::Device;
use crate::plan::Plan;
use crate::uitree;

/// How long each wait may take, and how often it is polled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// share intent -> composer with a caption field visible
    pub composer_ms: u64,
    /// Share tap -> "Post shared" screen
    pub posted_ms: u64,
    /// a plain "wait for the activity to change" pause
    pub step_ms: u64,
    /// between UI dumps
    pub poll_ms: u64,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts {
            composer_ms: 20_000,
            posted_ms: 45_000,
            step_ms: 1_200,
            poll_ms: 700,
        }
    }
}

/// What the caller asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Target Android user, or "" for "whatever the phone is on". A bundle's
    /// `post.conf` can name one too; either way a switch needs `allow_switch`.
    pub user: String,
    /// Permit switching the foreground Android user to `user`. Off by default:
    /// the phone is a live session, and silently bouncing it to another
    /// profile (Instagram usually lives on user 0) is not a thing a posting
    /// tool may do on its own.
    pub allow_switch: bool,
    /// "instagram" | "chooser"
    pub app: String,
    pub mime: String,
    /// tap Share automatically. Requires `approve` and the bundle's `.confirm`
    /// file, so two independent signals are needed before a post can go out.
    pub auto_share: bool,
    /// the human said yes (`--yes` / the modal's Post button)
    pub approve: bool,
    /// post the first comment after sharing
    pub first_comment: bool,
    /// post even when `.nox-posted` exists
    pub force: bool,
    /// evidence directory; None = `~/Pictures/pixel-shots/ig/<id>-<run>`
    pub evidence: Option<String>,
    pub timeouts: Timeouts,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            user: String::new(),
            allow_switch: false,
            app: "instagram".into(),
            mime: "image/*".into(),
            auto_share: false,
            approve: false,
            first_comment: false,
            force: false,
            evidence: None,
            timeouts: Timeouts::default(),
        }
    }
}

/// Coarse position in the flow, for a progress bar and for tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Start,
    EnsureUser,
    Push,
    Share,
    Composer,
    Caption,
    Confirm,
    Post,
    Assert,
    Done,
}

/// One progress line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub line: String,
}

/// What actually happened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// the Android user the run actually used (resolved, never "")
    pub user: String,
    pub uris: Vec<String>,
    pub posted: bool,
    /// the composer is filled and the human still has to tap Share
    pub waiting_for_human: bool,
    pub evidence: Option<String>,
    /// the caption was typed but the first comment was not posted
    pub first_comment_skipped: bool,
}

/// Run the flow. `log` is called for every progress line (the CLI prints, the
/// app forwards to the modal, tests collect).
pub fn run<D: Device, F: FnMut(Progress)>(
    dev: &D,
    plan: &Plan,
    opt: &Options,
    log: F,
) -> Result<Outcome, String> {
    // 1. marker guard: the marker is only ever read through `Plan::is_posted`.
    if plan.is_posted() && !opt.force {
        return Err(format!(
            "posted: {} already exists for {}; pass --force only if the earlier post did not actually publish",
            plan.posted_marker().display(),
            plan.id()
        ));
    }

    // 2. auto-share needs two independent signals: --yes and the bundle's
    //    per-post `.confirm` file. Neither can be implied by the other.
    if opt.auto_share && !opt.approve {
        return Err("auto-share needs --yes: without it the human taps Share".into());
    }
    if opt.auto_share {
        let confirm = Path::new(plan.dir()).join(".confirm");
        if !confirm.is_file() {
            return Err(format!(
                "auto-share needs {}: create that file when you really want this bundle posted automatically",
                confirm.display()
            ));
        }
    }

    let run_id = run_id();
    let mut lg = Logger::new(log);
    let dir = evidence_dir(plan, opt, &run_id);
    let ev = match std::fs::create_dir_all(&dir) {
        Ok(()) => {
            lg.log(Phase::Start, format!("evidence: {dir}"));
            Some(dir)
        }
        Err(e) => {
            lg.log(Phase::Start, format!("evidence: cannot create {dir}: {e}"));
            None
        }
    };
    lg.log(
        Phase::Start,
        format!(
            "post {}: {} slides, user {}, app {}, mime {}",
            plan.id(),
            plan.slides().len(),
            if opt.user.trim().is_empty() {
                "current"
            } else {
                opt.user.as_str()
            },
            opt.app,
            opt.mime
        ),
    );

    match flow(dev, plan, opt, &mut lg, &run_id, &ev) {
        Ok(mut out) => {
            out.evidence = ev.clone();
            lg.log(
                Phase::Done,
                if out.posted {
                    format!("done: posted {}", plan.id())
                } else {
                    format!("done: composer ready for {} - waiting for the human", plan.id())
                },
            );
            write_evidence(plan, opt, &mut lg, &ev, &out, &run_id);
            Ok(out)
        }
        Err(e) => {
            shot(dev, &mut lg, &ev, "failure.png");
            lg.log(Phase::Assert, format!("failed: {e}"));
            let out = Outcome {
                evidence: ev.clone(),
                ..Outcome::default()
            };
            write_evidence(plan, opt, &mut lg, &ev, &out, &run_id);
            Err(e)
        }
    }
}

/// Watch the screen (up to `timeout_ms`) until the post-success screen shows,
/// then write the `.nox-posted` marker. This is the path after a HUMAN tap on
/// Share: `nox-ig watch <bundle>`.
pub fn watch_posted<D: Device>(
    dev: &D,
    plan: &Plan,
    timeout_ms: u64,
    poll_ms: u64,
) -> Result<bool, String> {
    let run_id = run_id();
    match poll_until(dev, timeout_ms, poll_ms, uitree::is_posted_screen) {
        Some(_) => {
            let marker = plan.posted_marker();
            std::fs::write(&marker, plan.marker_contents(now_unix(), &run_id))
                .map_err(|e| format!("watch: write {}: {e}", marker.display()))?;
            Ok(true)
        }
        None => Ok(false),
    }
}

// ------------------------------------------------------------------ internals

/// Collects every `Progress` line (for `progress.log`) while forwarding it to
/// the caller's sink.
struct Logger<F: FnMut(Progress)> {
    sink: F,
    lines: Vec<String>,
}

impl<F: FnMut(Progress)> Logger<F> {
    fn new(sink: F) -> Logger<F> {
        Logger {
            sink,
            lines: Vec::new(),
        }
    }
    fn log(&mut self, phase: Phase, line: impl Into<String>) {
        let progress = Progress {
            phase,
            line: line.into(),
        };
        self.lines.push(progress.line.clone());
        (self.sink)(progress);
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A run id without a `rand` dependency: seconds since the epoch + the pid.
fn run_id() -> String {
    format!("{}-{}", now_unix(), std::process::id())
}

/// `20000 -> "20"`, `1500 -> "1.5"` (for the "after Ns" part of an error).
fn secs(ms: u64) -> String {
    if ms % 1000 == 0 {
        format!("{}", ms / 1000)
    } else {
        format!("{:.1}", ms as f64 / 1000.0)
    }
}

/// Every failure has to say what was on screen.
fn screen_context<D: Device>(dev: &D, msg: impl Into<String>) -> String {
    let fg = dev
        .foreground()
        .unwrap_or_else(|e| format!("unknown ({e})"));
    format!("{} (foreground: {fg})", msg.into())
}

/// Dump the UI, test it, and keep polling until `ok` matches or `budget_ms`
/// has been slept away. Returns the matching document and the time it took.
fn poll_until<D: Device>(
    dev: &D,
    budget_ms: u64,
    poll_ms: u64,
    mut ok: impl FnMut(&[uitree::Node]) -> bool,
) -> Option<(Vec<uitree::Node>, u64)> {
    let pause = poll_ms.max(1);
    let mut elapsed = 0u64;
    loop {
        if let Ok(xml) = dev.dump_ui() {
            let nodes = uitree::parse(&xml);
            if ok(&nodes) {
                return Some((nodes, elapsed));
            }
        }
        if elapsed >= budget_ms {
            return None;
        }
        let step = pause.min(budget_ms - elapsed);
        dev.settle(step);
        elapsed += step;
    }
}

/// Anything that means "the composer is on screen now".
fn composer_ready(nodes: &[uitree::Node]) -> bool {
    uitree::caption_field(nodes).is_some()
        || uitree::find_any(nodes, uitree::NEXT).is_some()
        || uitree::find_any(nodes, uitree::SHARE).is_some()
}

/// The edit screen after `NEXT`: a caption field or the Share button.
fn composer_final(nodes: &[uitree::Node]) -> bool {
    uitree::caption_field(nodes).is_some() || uitree::find_any(nodes, uitree::SHARE).is_some()
}

/// The first-comment entry point on the post-success screen.
fn comment_field(nodes: &[uitree::Node]) -> Option<&uitree::Node> {
    uitree::find_id(nodes, "comment")
        .or_else(|| uitree::find_any(nodes, &["add a comment", "comment"]))
        .or_else(|| uitree::caption_field(nodes))
}

/// `<evidence root>/<id>-<run id>`, default under `~/Pictures/pixel-shots/ig`.
fn evidence_dir(plan: &Plan, opt: &Options, run_id: &str) -> String {
    let root = match opt.evidence.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => s.trim_end_matches('/').to_string(),
        _ => {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
            format!("{}/Pictures/pixel-shots/ig", home.trim_end_matches('/'))
        }
    };
    format!("{root}/{}-{run_id}", plan.id())
}

/// Best-effort screenshot; a failing `screencap` is logged, never returned.
fn shot<D: Device, F: FnMut(Progress)>(
    dev: &D,
    lg: &mut Logger<F>,
    ev: &Option<String>,
    name: &str,
) {
    let Some(dir) = ev else { return };
    let path = Path::new(dir).join(name);
    if let Err(e) = dev.screenshot(&path.to_string_lossy()) {
        lg.log(Phase::Assert, format!("screenshot {}: {e}", path.display()));
    }
}

fn write_best_effort<F: FnMut(Progress)>(lg: &mut Logger<F>, path: &Path, body: &str) {
    if let Err(e) = std::fs::write(path, body) {
        lg.log(
            Phase::Assert,
            format!("evidence: write {}: {e}", path.display()),
        );
    }
}

fn plan_txt(plan: &Plan, opt: &Options, out: &Outcome, run_id: &str) -> String {
    let mut s = String::new();
    s.push_str(&format!("bundle={}\n", plan.id()));
    s.push_str(&format!("dir={}\n", plan.dir()));
    s.push_str(&format!(
        "user={}\n",
        if out.user.is_empty() {
            opt.user.as_str()
        } else {
            out.user.as_str()
        }
    ));
    s.push_str(&format!("app={}\n", opt.app));
    s.push_str(&format!("mime={}\n", opt.mime));
    s.push_str(&format!("run={run_id}\n"));
    s.push_str(&format!("slides={}\n", plan.slides().len()));
    for (i, slide) in plan.slides().iter().enumerate() {
        s.push_str(&format!(
            "slide{}={} {}x{} {}\n",
            i + 1,
            slide.name,
            slide.w,
            slide.h,
            slide.path
        ));
    }
    s.push_str(&format!("caption_chars={}\n", plan.caption_chars()));
    s.push_str(&format!("caption_source={}\n", plan.bundle.caption_source));
    s.push_str(&format!("hashtags={}\n", plan.hashtags.len()));
    s.push_str(&format!(
        "first_comment={}\n",
        if plan.first_comment.is_some() {
            "yes"
        } else {
            "none"
        }
    ));
    s.push_str(&format!("posted={}\n", out.posted));
    s.push_str(&format!("waiting_for_human={}\n", out.waiting_for_human));
    s.push_str(&format!(
        "first_comment_skipped={}\n",
        out.first_comment_skipped
    ));
    s
}

/// Write `plan.txt` + `progress.log`. Best effort: a write failure is logged.
fn write_evidence<F: FnMut(Progress)>(
    plan: &Plan,
    opt: &Options,
    lg: &mut Logger<F>,
    ev: &Option<String>,
    out: &Outcome,
    run_id: &str,
) {
    let Some(dir) = ev else { return };
    let _ = std::fs::create_dir_all(dir);
    let body = plan_txt(plan, opt, out, run_id);
    write_best_effort(lg, &Path::new(dir).join("plan.txt"), &body);
    let mut log_lines = lg.lines.join("\n");
    log_lines.push('\n');
    write_best_effort(lg, &Path::new(dir).join("progress.log"), &log_lines);
}

/// Best-effort first comment: a comment that will not type is skipped, never
/// fatal - the post is already live at this point.
fn try_first_comment<D: Device>(
    dev: &D,
    posted_nodes: &[uitree::Node],
    comment: &str,
) -> Result<(), String> {
    let mut nodes = posted_nodes.to_vec();
    if comment_field(&nodes).is_none() {
        if let Ok(xml) = dev.dump_ui() {
            nodes = uitree::parse(&xml);
        }
    }
    let field = comment_field(&nodes).ok_or_else(|| "no comment field on screen".to_string())?;
    let (x, y) = field.center();
    dev.tap(x, y)
        .map_err(|e| format!("tap comment field {x},{y}: {e}"))?;
    for (i, payload) in crate::caption::type_lines(comment).iter().enumerate() {
        if i > 0 {
            dev.press(66)
                .map_err(|e| format!("comment newline before line {}: {e}", i + 1))?;
        }
        dev.type_text(payload)
            .map_err(|e| format!("type comment line {}: {e}", i + 1))?;
    }
    dev.press(66).map_err(|e| format!("comment Enter: {e}"))?;
    Ok(())
}

/// Steps 3-9 of the flow. `run()` owns the guards, the evidence and the two
/// screenshots (Confirm here, failure there).
fn flow<D: Device, F: FnMut(Progress)>(
    dev: &D,
    plan: &Plan,
    opt: &Options,
    lg: &mut Logger<F>,
    run_id: &str,
    ev: &Option<String>,
) -> Result<Outcome, String> {
    // 3. the right Android user in the foreground. Naming a user is not
    //    permission to switch to it: the phone is a live session, so a
    //    mismatch stops the run unless the caller asked for the switch.
    let current = dev.current_user().map_err(|e| format!("user: {e}"))?;
    // The caller's `--user`/NOX_IG_USER wins; otherwise the bundle's own
    // `post.conf` is a *request*, not an instruction.
    let requested = if !opt.user.trim().is_empty() {
        opt.user.trim()
    } else {
        plan.user.trim()
    };
    let user = if requested.is_empty() {
        current.clone()
    } else {
        requested.to_string()
    };
    if user != current {
        if !opt.allow_switch {
            return Err(format!(
                "user: this bundle targets Android user {user}, but the phone is on user {current}; \
                 pass --user {user} (CLI) or NOX_IG_USER={user} (panel) to switch on purpose"
            ));
        }
        lg.log(
            Phase::EnsureUser,
            format!("user: switching user {current} -> {user} (you asked for it)"),
        );
        dev.ensure_user(&user)
            .map_err(|e| format!("user: {e}"))?;
    } else {
        lg.log(
            Phase::EnsureUser,
            format!("user: staying on user {current}"),
        );
    }

    // 4. push every slide, in plan order; a partial push never opens the
    //    composer, so a failure here returns before share_multi.
    let total = plan.slides().len();
    let mut uris: Vec<String> = Vec::with_capacity(total);
    for (i, slide) in plan.slides().iter().enumerate() {
        let uri = dev
            .push(&slide.path, &user)
            .map_err(|e| format!("push: slide {}/{} {}: {e}", i + 1, total, slide.name))?;
        lg.log(
            Phase::Push,
            format!("push: {}/{} {} -> {uri}", i + 1, total, slide.name),
        );
        uris.push(uri);
    }

    // 5. one share intent for the whole carousel
    lg.log(
        Phase::Share,
        format!(
            "share: {} slides to {} ({}) as user {}",
            uris.len(),
            opt.app,
            opt.mime,
            user
        ),
    );
    dev.share_multi(&uris, &opt.mime, &opt.app, &user)
        .map_err(|e| format!("share: {e}"))?;

    // 6. wait for the composer; advance past crop/filter once when `NEXT` is up
    lg.log(
        Phase::Composer,
        format!(
            "composer: waiting up to {}s for {}",
            secs(opt.timeouts.composer_ms),
            opt.app
        ),
    );
    let mut nodes = match poll_until(
        dev,
        opt.timeouts.composer_ms,
        opt.timeouts.poll_ms,
        composer_ready,
    ) {
        Some((nodes, _)) => nodes,
        None => {
            return Err(screen_context(
                dev,
                format!(
                    "composer: no caption field or Share button after {}s",
                    secs(opt.timeouts.composer_ms)
                ),
            ))
        }
    };
    if uitree::caption_field(&nodes).is_none() {
        if let Some(next) = uitree::find_any(&nodes, uitree::NEXT) {
            let (nx, ny) = next.center();
            lg.log(Phase::Composer, format!("composer: tap Next at {nx},{ny}"));
            dev.tap(nx, ny)
                .map_err(|e| format!("composer: tap Next {nx},{ny}: {e}"))?;
            dev.settle(opt.timeouts.step_ms);
            nodes = match poll_until(
                dev,
                opt.timeouts.composer_ms,
                opt.timeouts.poll_ms,
                composer_final,
            ) {
                Some((nodes, _)) => nodes,
                None => {
                    return Err(screen_context(
                        dev,
                        format!(
                            "composer: no caption field or Share button {}s after tapping Next",
                            secs(opt.timeouts.composer_ms)
                        ),
                    ))
                }
            };
        }
    }

    // 7. only type into Instagram, never into a chooser that fell back to
    //    another app (the caption would land in a stranger's text field).
    if !uitree::is_instagram(&nodes) {
        return Err(screen_context(
            dev,
            "composer: not Instagram - the dump only shows another app",
        ));
    }
    let (fx, fy) = uitree::caption_field(&nodes)
        .map(|n| n.center())
        .ok_or_else(|| screen_context(dev, "caption: no caption field on the composer screen"))?;
    dev.tap(fx, fy)
        .map_err(|e| format!("caption: tap {fx},{fy}: {e}"))?;
    let payloads = crate::caption::type_lines(&plan.caption);
    lg.log(
        Phase::Caption,
        format!(
            "caption: {} lines, {} chars, {} hashtags",
            payloads.len(),
            plan.caption_chars(),
            plan.hashtags.len()
        ),
    );
    for (i, payload) in payloads.iter().enumerate() {
        if i > 0 {
            // keyevent 66 between lines only: no leading and no trailing Enter
            dev.press(66)
                .map_err(|e| format!("caption: newline before line {}: {e}", i + 1))?;
        }
        dev.type_text(payload)
            .map_err(|e| format!("caption: type line {}: {e}", i + 1))?;
    }

    // 8. stop before Share unless the caller asked for the whole post
    lg.log(
        Phase::Confirm,
        "composer ready - tap Share on the phone".to_string(),
    );
    shot(dev, lg, ev, "confirm.png");

    let mut out = Outcome {
        user,
        uris,
        posted: false,
        waiting_for_human: !opt.auto_share,
        evidence: None,
        first_comment_skipped: false,
    };
    if !opt.auto_share {
        return Ok(out);
    }

    let (sx, sy) = match uitree::find_any(&nodes, uitree::SHARE).map(|n| n.center()) {
        Some(center) => center,
        None => match poll_until(dev, opt.timeouts.composer_ms, opt.timeouts.poll_ms, |ns| {
            uitree::find_any(ns, uitree::SHARE).is_some()
        }) {
            Some((ns, _)) => uitree::find_any(&ns, uitree::SHARE)
                .map(|n| n.center())
                .ok_or_else(|| screen_context(dev, "confirm: no Share button on screen"))?,
            None => {
                return Err(screen_context(
                    dev,
                    format!(
                        "confirm: no Share button after {}s",
                        secs(opt.timeouts.composer_ms)
                    ),
                ))
            }
        },
    };
    lg.log(Phase::Post, format!("post: tap Share at {sx},{sy}"));
    dev.tap(sx, sy)
        .map_err(|e| format!("post: tap Share {sx},{sy}: {e}"))?;
    let posted_nodes: Vec<uitree::Node> = match poll_until(
        dev,
        opt.timeouts.posted_ms,
        opt.timeouts.poll_ms,
        uitree::is_posted_screen,
    ) {
        Some((nodes, _)) => {
            let marker = plan.posted_marker();
            std::fs::write(&marker, plan.marker_contents(now_unix(), run_id))
                .map_err(|e| format!("post: write {}: {e}", marker.display()))?;
            lg.log(
                Phase::Post,
                format!("post shared - wrote {}", marker.display()),
            );
            out.posted = true;
            out.waiting_for_human = false;
            nodes
        }
        None => {
            return Err(screen_context(
                dev,
                format!(
                    "post: no \"Post shared\" screen after {}s",
                    secs(opt.timeouts.posted_ms)
                ),
            ))
        }
    };

    // 9. first comment, only after the post is really live. Best effort.
    if out.posted && opt.first_comment {
        if let Some(comment) = plan.first_comment.clone() {
            match try_first_comment(dev, &posted_nodes, &comment) {
                Ok(()) => lg.log(Phase::Post, "first comment posted".to_string()),
                Err(e) => {
                    out.first_comment_skipped = true;
                    lg.log(Phase::Post, format!("first comment skipped: {e}"));
                }
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{Call, FakeDevice};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // ------------------------------------------------------------- fixtures

    /// The crop screen: only a Next button, no caption yet.
    const CROP: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node text="New post" resource-id="com.instagram.android:id/header" class="android.widget.TextView" clickable="false" bounds="[0,0][1080,100]" content-desc=""/><node text="Next" resource-id="com.instagram.android:id/next_button" class="android.widget.Button" clickable="true" bounds="[900,100][1020,180]" content-desc="Next"/></hierarchy>"#;

    /// The finished composer: caption field + Share.
    const COMPOSER: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node text="" resource-id="com.instagram.android:id/caption_text_view" class="android.widget.EditText" clickable="true" bounds="[0,300][1080,900]" content-desc="Write a caption"/><node text="Share" resource-id="com.instagram.android:id/share_button" class="android.widget.Button" clickable="true" bounds="[840,2100][1056,2220]" content-desc="Share"/></hierarchy>"#;

    /// The success screen.
    const POSTED: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node text="Your post has been shared" resource-id="com.instagram.android:id/post_shared" class="android.widget.TextView" clickable="false" bounds="[0,100][1080,300]" content-desc=""/></hierarchy>"#;

    /// Instagram never came up: a generic loading screen.
    const STUCK: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node text="Loading" resource-id="com.instagram.android:id/progress" class="android.widget.ProgressBar" clickable="false" bounds="[0,0][1080,100]" content-desc=""/></hierarchy>"#;

    /// The share sheet fell back to another app: a Share label, no Instagram id.
    const CHOOSER: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node text="Share with" resource-id="android:id/chooser" class="android.widget.TextView" clickable="true" bounds="[0,100][1080,300]" content-desc=""/></hierarchy>"#;

    const CAPTION: &str = "Three slides and a caption\nwith a second line\n\n#ig #carousel";

    const COMPOSER_TAP: (i32, i32) = (540, 600); // caption field centre
    const SHARE_TAP: (i32, i32) = (948, 2160); // Share button centre

    /// A PNG header `imageinfo` can sniff: signature + IHDR with the size. No
    /// pixels, nothing decodes them.
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        v.extend_from_slice(&13u32.to_be_bytes()); // IHDR length
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0]); // bit depth, colour, compression...
        v.extend_from_slice(&[0, 0, 0, 0]); // fake CRC
        v
    }

    /// A temp directory that removes itself.
    struct Temp {
        dir: PathBuf,
    }

    impl Temp {
        fn new(tag: &str) -> Temp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "nox-ig-post-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Temp { dir }
        }
        fn path(&self) -> String {
            self.dir.to_str().unwrap().to_string()
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A real bundle on disk, loaded through `manifest::load` + `plan::plan`.
    fn bundle(tag: &str, slides: usize, caption: &str, conf: Option<&str>) -> (Temp, Plan) {
        let t = Temp::new(tag);
        let sd = t.dir.join("slides");
        std::fs::create_dir_all(&sd).unwrap();
        for i in 1..=slides {
            std::fs::write(sd.join(format!("slide-{i}.png")), png(1080, 1350)).unwrap();
        }
        std::fs::write(t.dir.join("caption.txt"), caption).unwrap();
        if let Some(c) = conf {
            std::fs::write(t.dir.join("post.conf"), c).unwrap();
        }
        let plan = crate::plan::plan(crate::manifest::load(&t.path()).unwrap(), None)
            .expect("bundle should plan cleanly");
        (t, plan)
    }

    fn fast() -> Timeouts {
        Timeouts {
            composer_ms: 500,
            posted_ms: 200,
            step_ms: 10,
            poll_ms: 50,
        }
    }

    fn opts(ev: &Temp, t: Timeouts) -> Options {
        Options {
            evidence: Some(ev.path()),
            timeouts: t,
            ..Options::default()
        }
    }

    /// A bundle that names an Android user must never bounce the phone to that
    /// profile on its own: the run stops and says how to ask for it.
    #[test]
    fn a_bundle_that_names_another_user_does_not_switch_the_phone() {
        let (_b, plan) = bundle("other-user", 2, CAPTION, Some("user = 0\n"));
        let ev = Temp::new("other-user-ev");
        // the phone is on user 10 (the Pi profile), the bundle wants 0
        let dev = FakeDevice::with_current("10");
        let err = run(&dev, &plan, &opts(&ev, fast()), |_| {}).expect_err("must refuse");
        assert!(
            err.contains("user 0") && err.contains("on user 10"),
            "the error must name both users: {err}"
        );
        assert!(err.contains("--user 0"), "and how to do it on purpose: {err}");
        let calls = dev.calls();
        assert!(
            !calls.iter().any(|c| matches!(c, Call::EnsureUser(_))),
            "nothing may switch the user: {calls:?}"
        );
        assert!(dev.pushes().is_empty(), "and nothing may be pushed: {calls:?}");
        assert!(dev.taps().is_empty());
    }

    /// The same bundle, same phone, but a human asked for the switch.
    #[test]
    fn allow_switch_switches_and_reports_the_resolved_user() {
        let (_b, plan) = bundle("force-user", 2, CAPTION, Some("user = 0\n"));
        let ev = Temp::new("force-user-ev");
        let dev = FakeDevice::with_dumps(&[CROP, COMPOSER]);
        *dev.current.borrow_mut() = "10".into();
        let mut opt = opts(&ev, fast());
        opt.allow_switch = true;
        let out = run(&dev, &plan, &opt, |_| {}).unwrap();
        assert_eq!(out.user, "0");
        assert_eq!(
            dev.calls().iter().find(|c| matches!(c, Call::EnsureUser(_))),
            Some(&Call::EnsureUser("0".into()))
        );
        // and the pushes went to the user that was asked for
        assert!(dev.pushes().len() == 2);
        let txt = std::fs::read_to_string(evidence_dir_of(&ev, &plan).join("plan.txt")).unwrap();
        assert!(txt.contains("user=0"), "{txt}");
    }

    /// A bundle that names no user runs in whatever profile the phone is on,
    /// and says so instead of calling `am switch-user`.
    #[test]
    fn a_bundle_without_a_user_stays_on_the_current_profile() {
        let (_b, plan) = bundle("current-user", 2, CAPTION, None);
        assert_eq!(plan.user, "", "planning must not assume a profile");
        let ev = Temp::new("current-user-ev");
        let dev = FakeDevice::with_dumps(&[CROP, COMPOSER]);
        *dev.current.borrow_mut() = "10".into();
        let out = run(&dev, &plan, &opts(&ev, fast()), |_| {}).unwrap();
        assert_eq!(out.user, "10");
        let calls = dev.calls();
        assert!(
            !calls.iter().any(|c| matches!(c, Call::EnsureUser(_))),
            "no switch for the profile we are already in: {calls:?}"
        );
        let txt = std::fs::read_to_string(evidence_dir_of(&ev, &plan).join("plan.txt")).unwrap();
        assert!(txt.contains("user=10"), "{txt}");
    }

    /// The one `<evidence>/<id>-<run>` directory the run created.
    fn evidence_dir_of(ev: &Temp, plan: &Plan) -> PathBuf {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&ev.dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        assert_eq!(dirs.len(), 1, "expected one evidence dir, got {dirs:?}");
        let name = dirs[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with(plan.id()),
            "evidence dir {name} should start with the bundle id {}",
            plan.id()
        );
        dirs[0].clone()
    }

    fn phases_are_ordered(seen: &[Phase]) {
        const ORDER: [Phase; 9] = [
            Phase::Start,
            Phase::EnsureUser,
            Phase::Push,
            Phase::Share,
            Phase::Composer,
            Phase::Caption,
            Phase::Confirm,
            Phase::Post,
            Phase::Done,
        ];
        let mut at = 0;
        for phase in seen {
            let pos = ORDER
                .iter()
                .position(|p| p == phase)
                .unwrap_or_else(|| panic!("unknown phase {phase:?}"));
            assert!(pos >= at, "phase {phase:?} out of order in {seen:?}");
            at = pos;
        }
    }

    // ---------------------------------------------------------------- happy path

    #[test]
    fn happy_path_fills_the_composer_and_stops_before_share() {
        let (_b, plan) = bundle("happy", 3, CAPTION, None);
        let ev = Temp::new("happy-ev");
        let dev = FakeDevice::with_dumps(&[CROP, COMPOSER]);
        let mut seen: Vec<Phase> = Vec::new();
        let out = run(&dev, &plan, &opts(&ev, fast()), |p| seen.push(p.phase)).unwrap();

        assert!(!out.posted);
        assert!(out.waiting_for_human, "no auto_share => the human taps Share");
        assert!(!out.first_comment_skipped);
        assert_eq!(out.evidence, Some(evidence_dir_of(&ev, &plan).to_str().unwrap().to_string()));
        assert_eq!(out.uris.len(), 3);
        assert_eq!(out.uris[0], "content://media/external/images/media/1");

        // nothing published, so no marker
        assert!(!plan.posted_marker().exists(), "marker must not be written");
        assert!(evidence_dir_of(&ev, &plan).is_dir());

        // typed payloads are exactly caption::type_lines
        assert_eq!(dev.typed(), crate::caption::type_lines(&plan.caption));
        assert_eq!(dev.typed().len(), 4, "{:?}", dev.typed());

        // the crop screen's Next was tapped, the caption field was tapped,
        // Share never was
        let taps = dev.taps();
        assert!(taps.contains(&(960, 140)), "Next tap missing: {taps:?}");
        assert!(taps.contains(&COMPOSER_TAP), "caption tap missing: {taps:?}");
        assert!(!taps.contains(&SHARE_TAP), "Share must not be tapped: {taps:?}");
        assert_eq!(taps.len(), 2, "{taps:?}");

        // pushes follow the plan's slide order
        let expect: Vec<String> = plan.slides().iter().map(|s| s.path.clone()).collect();
        assert_eq!(dev.pushes(), expect);
        assert_eq!(
            dev.calls()
                .iter()
                .filter(|c| matches!(c, Call::ShareMulti(_)))
                .count(),
            1
        );

        // Enter only between lines: 4 payloads -> 3 keyevent 66, none trailing
        let presses: Vec<i32> = dev
            .calls()
            .iter()
            .filter_map(|c| match c {
                Call::Press(k) => Some(*k),
                _ => None,
            })
            .collect();
        assert_eq!(presses, vec![66, 66, 66], "no trailing Enter: {presses:?}");

        phases_are_ordered(&seen);
        for need in [
            Phase::EnsureUser,
            Phase::Push,
            Phase::Share,
            Phase::Composer,
            Phase::Caption,
            Phase::Confirm,
            Phase::Done,
        ] {
            assert!(seen.contains(&need), "missing {need:?} in {seen:?}");
        }
    }

    #[test]
    fn evidence_holds_the_plan_and_the_progress_log() {
        let (_b, plan) = bundle("evidence", 2, CAPTION, Some("user = 0\n"));
        let ev = Temp::new("evidence-ev");
        let dev = FakeDevice::with_dumps(&[COMPOSER]);
        let out = run(&dev, &plan, &opts(&ev, fast()), |_| {}).unwrap();
        let dir = evidence_dir_of(&ev, &plan);

        let plan_txt = std::fs::read_to_string(dir.join("plan.txt")).expect("plan.txt");
        assert!(plan_txt.contains(&format!("bundle={}", plan.id())), "{plan_txt}");
        assert!(plan_txt.contains(&format!("dir={}", plan.dir())), "{plan_txt}");
        assert!(plan_txt.contains("user=0"), "{plan_txt}");
        assert!(plan_txt.contains("app=instagram"), "{plan_txt}");
        assert!(plan_txt.contains("mime=image/*"), "{plan_txt}");
        assert!(plan_txt.contains("slide-1.png 1080x1350"), "{plan_txt}");
        assert!(plan_txt.contains("slide-2.png 1080x1350"), "{plan_txt}");
        assert!(plan_txt.contains("caption_chars="), "{plan_txt}");
        assert!(plan_txt.contains("hashtags=2"), "{plan_txt}");
        assert!(plan_txt.contains("first_comment=none"), "{plan_txt}");

        let progress = std::fs::read_to_string(dir.join("progress.log")).expect("progress.log");
        assert!(
            progress.contains("composer ready - tap Share on the phone"),
            "{progress}"
        );
        assert!(progress.lines().count() >= 6, "{progress}");
        assert!(out.evidence.is_some());
        // Confirm screenshot lands at <evidence>/confirm.png
        assert!(dev
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Screenshot(p) if p.ends_with("confirm.png"))));
    }

    // ------------------------------------------------------------- auto-share

    #[test]
    fn auto_share_without_yes_touches_nothing() {
        let (_b, plan) = bundle("noyes", 2, CAPTION, None);
        let ev = Temp::new("noyes-ev");
        let mut o = opts(&ev, fast());
        o.auto_share = true;
        let dev = FakeDevice::with_dumps(&[COMPOSER, POSTED]);
        let err = run(&dev, &plan, &o, |_| {}).unwrap_err();
        assert!(err.contains("--yes"), "{err}");
        assert!(dev.calls().is_empty(), "{:?}", dev.calls());
        assert!(!plan.posted_marker().exists());
    }

    #[test]
    fn auto_share_without_the_confirm_file_fails() {
        let (_b, plan) = bundle("noconfirm", 2, CAPTION, None);
        let ev = Temp::new("noconfirm-ev");
        let mut o = opts(&ev, fast());
        o.auto_share = true;
        o.approve = true;
        let dev = FakeDevice::with_dumps(&[COMPOSER, POSTED]);
        let err = run(&dev, &plan, &o, |_| {}).unwrap_err();
        assert!(err.contains(".confirm"), "{err}");
        assert!(dev.calls().is_empty(), "{:?}", dev.calls());
        assert!(!plan.posted_marker().exists());
    }

    #[test]
    fn auto_share_taps_share_once_and_writes_the_marker() {
        let (b, plan) = bundle("auto", 2, CAPTION, None);
        std::fs::write(b.dir.join(".confirm"), "").unwrap();
        let ev = Temp::new("auto-ev");
        let mut o = opts(&ev, fast());
        o.auto_share = true;
        o.approve = true;
        let dev = FakeDevice::with_dumps(&[COMPOSER, POSTED]);
        let out = run(&dev, &plan, &o, |_| {}).unwrap();

        assert!(out.posted);
        assert!(!out.waiting_for_human);
        assert_eq!(
            dev.taps().iter().filter(|t| **t == SHARE_TAP).count(),
            1,
            "{:?}",
            dev.taps()
        );
        let marker = std::fs::read_to_string(plan.posted_marker()).expect("marker written");
        assert!(marker.contains(&format!("bundle={}", plan.id())), "{marker}");
        assert!(marker.contains("caption_sha="), "{marker}");
        assert!(marker.contains("slides=2"), "{marker}");
        assert!(marker.contains("run="), "{marker}");
    }

    // ------------------------------------------------------- marker guard

    #[test]
    fn marker_blocks_an_unforced_run_before_touching_the_phone() {
        let (_b, plan) = bundle("blocked", 2, CAPTION, None);
        std::fs::write(plan.posted_marker(), plan.marker_contents(1_700_000_000, "prev")).unwrap();
        let ev = Temp::new("blocked-ev");
        let dev = FakeDevice::with_dumps(&[COMPOSER]);
        let err = run(&dev, &plan, &opts(&ev, fast()), |_| {}).unwrap_err();
        assert!(err.contains(".nox-posted"), "{err}");
        assert!(err.contains("--force"), "{err}");
        assert!(dev.calls().is_empty(), "{:?}", dev.calls());
    }

    #[test]
    fn force_posts_a_bundle_that_already_has_a_marker() {
        let (_b, plan) = bundle("forced", 2, CAPTION, None);
        std::fs::write(plan.posted_marker(), plan.marker_contents(1_700_000_000, "prev")).unwrap();
        let ev = Temp::new("forced-ev");
        let mut o = opts(&ev, fast());
        o.force = true;
        let dev = FakeDevice::with_dumps(&[COMPOSER]);
        let out = run(&dev, &plan, &o, |_| {}).unwrap();
        assert!(out.waiting_for_human);
        assert_eq!(dev.pushes().len(), 2);
    }

    // --------------------------------------------------------- failure modes

    #[test]
    fn a_failed_push_never_opens_the_composer() {
        let (_b, plan) = bundle("badpush", 3, CAPTION, None);
        let ev = Temp::new("badpush-ev");
        let dev = FakeDevice::with_dumps(&[COMPOSER, POSTED]);
        *dev.fail_push_at.borrow_mut() = Some(1);
        let err = run(&dev, &plan, &opts(&ev, fast()), |_| {}).unwrap_err();
        assert!(err.contains("push"), "{err}");
        assert_eq!(dev.pushes().len(), 2, "stops at the failing slide");
        assert!(
            !dev.calls().iter().any(|c| matches!(c, Call::ShareMulti(_))),
            "{:?}",
            dev.calls()
        );
        assert!(!plan.posted_marker().exists());
    }

    #[test]
    fn a_composer_that_never_appears_names_the_foreground_app() {
        let (_b, plan) = bundle("stuck", 2, CAPTION, None);
        let ev = Temp::new("stuck-ev");
        let dev = FakeDevice::with_dumps(&[STUCK]);
        let err = run(&dev, &plan, &opts(&ev, fast()), |_| {}).unwrap_err();
        assert!(err.contains("foreground"), "{err}");
        assert!(err.contains("com.instagram.android"), "{err}");
        assert!(dev.typed().is_empty());
    }

    #[test]
    fn another_app_on_screen_is_never_typed_into() {
        let (_b, plan) = bundle("chooser", 2, CAPTION, None);
        let ev = Temp::new("chooser-ev");
        let dev = FakeDevice::with_dumps(&[CHOOSER]);
        let err = run(&dev, &plan, &opts(&ev, fast()), |_| {}).unwrap_err();
        assert!(err.contains("Instagram"), "{err}");
        assert!(dev.typed().is_empty(), "{:?}", dev.typed());
        assert!(dev.taps().is_empty(), "{:?}", dev.taps());
    }

    #[test]
    fn no_post_shared_screen_means_no_marker() {
        let (b, plan) = bundle("nopost", 2, CAPTION, None);
        std::fs::write(b.dir.join(".confirm"), "").unwrap();
        let ev = Temp::new("nopost-ev");
        let mut o = opts(&ev, fast());
        o.auto_share = true;
        o.approve = true;
        // only the composer is ever dumped: Share is tapped, success never shows
        let dev = FakeDevice::with_dumps(&[COMPOSER]);
        let err = run(&dev, &plan, &o, |_| {}).unwrap_err();
        assert!(err.contains("Post shared"), "{err}");
        assert!(err.contains("foreground"), "{err}");
        assert_eq!(
            dev.taps().iter().filter(|t| **t == SHARE_TAP).count(),
            1,
            "the tap is not retried: {:?}",
            dev.taps()
        );
        assert!(!plan.posted_marker().exists(), "no marker without the success screen");
    }

    #[test]
    fn a_failed_first_comment_is_skipped_not_fatal() {
        let (b, plan) = bundle("firstcomment", 2, CAPTION, Some("first_comment = say hello\n"));
        assert_eq!(plan.first_comment.as_deref(), Some("say hello"));
        std::fs::write(b.dir.join(".confirm"), "").unwrap();
        let ev = Temp::new("firstcomment-ev");
        let mut o = opts(&ev, fast());
        o.auto_share = true;
        o.approve = true;
        o.first_comment = true;
        // the posted screen has no comment field to tap
        let dev = FakeDevice::with_dumps(&[COMPOSER, POSTED]);
        let mut lines = Vec::new();
        let out = run(&dev, &plan, &o, |p| lines.push(p.line)).unwrap();
        assert!(out.posted);
        assert!(out.first_comment_skipped, "the comment could not be posted");
        assert!(lines.iter().any(|l| l.contains("first comment skipped")), "{lines:?}");
        assert!(std::fs::read_to_string(plan.posted_marker()).is_ok());
        // the caption itself was still typed, exactly once
        assert_eq!(dev.typed(), crate::caption::type_lines(&plan.caption));
    }

    // ----------------------------------------------------------- watch mode

    #[test]
    fn watch_posted_writes_the_marker_on_the_success_screen() {
        let (_b, plan) = bundle("watch", 2, CAPTION, None);
        let dev = FakeDevice::with_dumps(&[COMPOSER, POSTED]);
        assert!(watch_posted(&dev, &plan, 500, 50).unwrap());
        let marker = std::fs::read_to_string(plan.posted_marker()).expect("marker");
        assert!(marker.contains(&format!("bundle={}", plan.id())), "{marker}");
        assert!(marker.contains("caption_sha="), "{marker}");
        assert!(marker.contains("run="), "{marker}");
    }

    #[test]
    fn watch_posted_never_writes_the_marker_on_timeout() {
        let (_b, plan) = bundle("watch-timeout", 2, CAPTION, None);
        let dev = FakeDevice::with_dumps(&[COMPOSER]);
        assert!(!watch_posted(&dev, &plan, 200, 50).unwrap());
        assert!(!plan.posted_marker().exists());
        // even when every dump is an error
        let broken = FakeDevice::new();
        assert!(!watch_posted(&broken, &plan, 100, 50).unwrap());
        assert!(!plan.posted_marker().exists());
    }
}
