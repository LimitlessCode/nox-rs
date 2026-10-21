//! `nox-ig`: the standalone CLI. This is the entry point pi drives.
//!
//! ```text
//! nox-ig list [--root DIR] [--json]
//! nox-ig inspect <bundle-dir>
//! nox-ig validate <bundle-dir>          exit 1 when an error blocks posting
//! nox-ig import <project-dir> [--slug S] [--caption-file F] [--root DIR]
//! nox-ig stage <bundle-dir> [--user U] [--dry-run]
//! nox-ig post <bundle-dir> [--user U] [--auto-share --yes] [--first-comment]
//!                          [--dry-run] [--force] [--evidence DIR]
//! nox-ig watch <bundle-dir> [--timeout MS]
//! ```
//!
//! Exit codes: 0 ok, 1 validation/flow failure, 2 usage error.
//!
//! Output discipline: results and the `--json` payload go to stdout, progress
//! lines (`[phase] line`), issue lists and errors go to stderr.

use nox_ig_carousel::{caption, device, import, manifest, plan, post};
use std::process::ExitCode;

// ------------------------------------------------------------------ commands

/// One parsed command line. Every subcommand is one variant; no string is
/// validated until the command actually runs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Cmd {
    List {
        root: Option<String>,
        json: bool,
    },
    Inspect {
        dir: String,
    },
    Validate {
        dir: String,
    },
    Import {
        src: String,
        slug: Option<String>,
        caption_file: Option<String>,
        root: Option<String>,
    },
    Stage {
        dir: String,
        user: Option<String>,
        dry_run: bool,
    },
    Post {
        dir: String,
        user: Option<String>,
        auto_share: bool,
        yes: bool,
        first_comment: bool,
        dry_run: bool,
        force: bool,
        evidence: Option<String>,
    },
    Watch {
        dir: String,
        timeout_ms: u64,
    },
}

/// A tiny hand-rolled cursor over the arguments after the subcommand name.
struct Args<'a> {
    items: &'a [String],
    i: usize,
}

impl<'a> Args<'a> {
    fn new(items: &'a [String]) -> Args<'a> {
        Args { items, i: 0 }
    }

    fn bump(&mut self) -> Option<&'a str> {
        let v = self.items.get(self.i).map(|s| s.as_str());
        if v.is_some() {
            self.i += 1;
        }
        v
    }

    /// The value of a flag: the next argument, which must exist and must not
    /// look like another flag (`--root --json` is a usage error, not a dir).
    fn value(&mut self, cmd: &str, flag: &str) -> Result<String, String> {
        match self.bump() {
            Some(v) if !v.is_empty() && !v.starts_with("--") => Ok(v.to_string()),
            _ => Err(format!("{cmd}: {flag} needs a value")),
        }
    }

    /// A directory positional: the first non-flag argument, and only one.
    fn positional(&mut self, cmd: &str, slot: &mut Option<String>) -> Result<(), String> {
        let Some(arg) = self.bump() else { return Ok(()) };
        if arg.starts_with('-') {
            return Err(format!("{cmd}: unknown flag {arg}"));
        }
        if slot.is_some() {
            return Err(format!("{cmd}: unexpected argument {arg}"));
        }
        *slot = Some(arg.to_string());
        Ok(())
    }
}

fn unknown(cmd: &str, flag: &str) -> String {
    format!("{cmd}: unknown flag {flag}")
}

fn number(cmd: &str, flag: &str, value: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .map_err(|_| format!("{cmd}: {flag} needs a whole number of milliseconds, not {value:?}"))
}

/// Parse a whole argv (without the program name). `Err` is a usage error (exit 2).
fn parse(argv: &[String]) -> Result<Cmd, String> {
    let Some(name) = argv.first().map(|s| s.as_str()) else {
        return Err("no command".to_string());
    };
    let cmd = name;
    let mut a = Args::new(&argv[1..]);
    match cmd {
        "list" => {
            let mut root = None;
            let mut json = false;
            while let Some(arg) = a.bump() {
                match arg {
                    "--root" => root = Some(a.value(cmd, "--root")?),
                    "--json" => json = true,
                    other => return Err(unknown(cmd, other)),
                }
            }
            Ok(Cmd::List { root, json })
        }
        "inspect" | "validate" => {
            let mut dir = None;
            while let Some(arg) = a.bump() {
                if arg.starts_with('-') {
                    return Err(unknown(cmd, arg));
                }
                a.i -= 1;
                a.positional(cmd, &mut dir)?;
            }
            let dir = dir.ok_or_else(|| format!("{cmd}: needs a bundle directory"))?;
            if cmd == "inspect" {
                Ok(Cmd::Inspect { dir })
            } else {
                Ok(Cmd::Validate { dir })
            }
        }
        "import" => {
            let mut src = None;
            let mut slug = None;
            let mut caption_file = None;
            let mut root = None;
            while let Some(arg) = a.bump() {
                match arg {
                    "--slug" => slug = Some(a.value(cmd, "--slug")?),
                    "--caption-file" => caption_file = Some(a.value(cmd, "--caption-file")?),
                    "--root" => root = Some(a.value(cmd, "--root")?),
                    other if other.starts_with('-') => return Err(unknown(cmd, other)),
                    _ => {
                        a.i -= 1;
                        a.positional(cmd, &mut src)?;
                    }
                }
            }
            let src = src.ok_or_else(|| format!("{cmd}: needs a project directory"))?;
            Ok(Cmd::Import {
                src,
                slug,
                caption_file,
                root,
            })
        }
        "stage" => {
            let mut dir = None;
            let mut user = None;
            let mut dry_run = false;
            while let Some(arg) = a.bump() {
                match arg {
                    "--user" => user = Some(a.value(cmd, "--user")?),
                    "--dry-run" => dry_run = true,
                    other if other.starts_with('-') => return Err(unknown(cmd, other)),
                    _ => {
                        a.i -= 1;
                        a.positional(cmd, &mut dir)?;
                    }
                }
            }
            let dir = dir.ok_or_else(|| format!("{cmd}: needs a bundle directory"))?;
            Ok(Cmd::Stage {
                dir,
                user,
                dry_run,
            })
        }
        "post" => {
            let mut dir = None;
            let mut user = None;
            let mut auto_share = false;
            let mut yes = false;
            let mut first_comment = false;
            let mut dry_run = false;
            let mut force = false;
            let mut evidence = None;
            while let Some(arg) = a.bump() {
                match arg {
                    "--user" => user = Some(a.value(cmd, "--user")?),
                    "--auto-share" => auto_share = true,
                    "--yes" => yes = true,
                    "--first-comment" => first_comment = true,
                    "--dry-run" => dry_run = true,
                    "--force" => force = true,
                    "--evidence" => evidence = Some(a.value(cmd, "--evidence")?),
                    other if other.starts_with('-') => return Err(unknown(cmd, other)),
                    _ => {
                        a.i -= 1;
                        a.positional(cmd, &mut dir)?;
                    }
                }
            }
            let dir = dir.ok_or_else(|| format!("{cmd}: needs a bundle directory"))?;
            Ok(Cmd::Post {
                dir,
                user,
                auto_share,
                yes,
                first_comment,
                dry_run,
                force,
                evidence,
            })
        }
        "watch" => {
            let mut dir = None;
            let mut timeout_ms = 120_000;
            while let Some(arg) = a.bump() {
                match arg {
                    "--timeout" => {
                        let raw = a.value(cmd, "--timeout")?;
                        timeout_ms = number(cmd, "--timeout", &raw)?;
                    }
                    other if other.starts_with('-') => return Err(unknown(cmd, other)),
                    _ => {
                        a.i -= 1;
                        a.positional(cmd, &mut dir)?;
                    }
                }
            }
            let dir = dir.ok_or_else(|| format!("{cmd}: needs a bundle directory"))?;
            Ok(Cmd::Watch { dir, timeout_ms })
        }
        other => Err(unknown("<command>", other)),
    }
}

/// Checks that must fail with exit code 1 (not a usage error) *before* the
/// device is touched: they are policy, not syntax.
fn preflight(cmd: &Cmd) -> Result<(), String> {
    match cmd {
        Cmd::Post {
            auto_share: true,
            yes: false,
            ..
        } => Err("post: --auto-share also needs --yes: two independent signals before a post goes out"
            .to_string()),
        Cmd::Post {
            first_comment: true,
            ..
        } => Ok(()),
        _ => Ok(()),
    }
}

fn phase_label(phase: post::Phase) -> &'static str {
    match phase {
        post::Phase::Start => "start",
        post::Phase::EnsureUser => "user",
        post::Phase::Push => "push",
        post::Phase::Share => "share",
        post::Phase::Composer => "composer",
        post::Phase::Caption => "caption",
        post::Phase::Confirm => "confirm",
        post::Phase::Post => "post",
        post::Phase::Assert => "assert",
        post::Phase::Done => "done",
    }
}

fn level_label(issue: &plan::Issue) -> &'static str {
    if issue.is_error() {
        "ERR"
    } else {
        "warn"
    }
}

// ------------------------------------------------------------------- output

/// `demo-piece   3 slides  ok    caption 812 chars`
fn list_line(b: &plan::Bundle) -> String {
    let chars = caption::char_len(&b.caption);
    let mut line = format!("{:<16}{} slides  ", b.id, b.slides.len());
    if b.ok() {
        line.push_str(&format!("ok    caption {chars} chars"));
    } else {
        let errors = b.errors().count();
        line.push_str(&format!(
            "ERR   {errors} issue{}  caption {chars} chars",
            if errors == 1 { "" } else { "s" }
        ));
    }
    line
}

/// The indented detail under a `list` line: at most the first error and the
/// first warning, so a long list stays scannable.
fn list_issue_lines(b: &plan::Bundle) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(e) = b.errors().next() {
        out.push(format!("  ERR   {}", e.msg));
    }
    if let Some(w) = b.warnings().next() {
        out.push(format!("  warn  {}", w.msg));
    }
    out
}

/// Escape a string for a JSON string literal. Hand-rolled on purpose: this
/// crate has no serde. Quotes, backslashes, newlines and other control
/// characters are escaped; UTF-8 (emoji, accents) passes through untouched.
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn json_bundle(b: &plan::Bundle) -> String {
    let issues: Vec<String> = b
        .issues
        .iter()
        .map(|i| {
            format!(
                "{{\"level\":\"{}\",\"msg\":\"{}\"}}",
                level_label(i),
                json_escape(&i.msg)
            )
        })
        .collect();
    format!(
        "{{\"id\":\"{}\",\"dir\":\"{}\",\"slides\":{},\"caption_chars\":{},\"ok\":{},\"posted\":{},\"issues\":[{}]}}",
        json_escape(&b.id),
        json_escape(&b.dir),
        b.slides.len(),
        caption::char_len(&b.caption),
        b.ok(),
        plan::is_posted_dir(&b.dir),
        issues.join(",")
    )
}

fn json_list(bundles: &[plan::Bundle]) -> String {
    format!(
        "[{}]",
        bundles
            .iter()
            .map(json_bundle)
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn caption_preview(text: &str, lines: usize) -> Vec<String> {
    text.lines().take(lines).map(|l| l.to_string()).collect()
}

fn inspect_report(b: &plan::Bundle) -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("id        {}", b.id));
    out.push(format!("dir       {}", b.dir));
    out.push(format!("slides    {}", b.slides.len()));
    for s in &b.slides {
        out.push(format!("  {:<20}{}x{}  {}", s.name, s.w, s.h, s.path));
    }
    let source = if b.caption_source.trim().is_empty() {
        "none"
    } else {
        b.caption_source.as_str()
    };
    out.push(format!(
        "caption   {}  {} chars  {} hashtags",
        source,
        caption::char_len(&b.caption),
        caption::hashtags(&b.caption).len()
    ));
    let marker = plan::read_marker(&b.dir);
    let posted = plan::is_posted_dir(&b.dir) || !marker.is_empty();
    out.push(format!("posted    {}", if posted { "yes" } else { "no" }));
    for (k, v) in &marker {
        out.push(format!("  {k}={v}"));
    }
    out.push(format!("errors    {}", b.errors().count()));
    out.push(format!("warnings  {}", b.warnings().count()));
    for i in &b.issues {
        out.push(format!("  {:<4}  {}", level_label(i), i.msg));
    }
    out.push("caption preview".to_string());
    let preview = caption_preview(&b.caption, 8);
    if preview.is_empty() {
        out.push("  (empty)".to_string());
    }
    for line in preview {
        out.push(format!("  {line}"));
    }
    out
}

// ------------------------------------------------------------------ dispatch

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    }
    if argv[0] == "-h" || argv[0] == "--help" {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let cmd = match parse(&argv) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("nox-ig: {e}");
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    dispatch(cmd)
}

fn dispatch(cmd: Cmd) -> ExitCode {
    match cmd {
        Cmd::List { root, json } => run_list(root, json),
        Cmd::Inspect { dir } => run_inspect(&dir),
        Cmd::Validate { dir } => run_validate(&dir),
        Cmd::Import {
            src,
            slug,
            caption_file,
            root,
        } => run_import(&src, slug.as_deref(), caption_file.as_deref(), root),
        Cmd::Stage { .. } | Cmd::Post { .. } => run_flow(&cmd),
        Cmd::Watch { dir, timeout_ms } => run_watch(&dir, timeout_ms),
    }
}

fn root_or_default(root: Option<String>) -> String {
    match root {
        Some(r) => r,
        None => manifest::default_root().to_string_lossy().into_owned(),
    }
}

fn run_list(root: Option<String>, json: bool) -> ExitCode {
    let root = root_or_default(root);
    let bundles = manifest::discover(&root);
    if bundles.is_empty() {
        if json {
            println!("[]");
        } else {
            println!("no bundles in {root}");
        }
        return ExitCode::SUCCESS;
    }
    if json {
        println!("{}", json_list(&bundles));
        return ExitCode::SUCCESS;
    }
    for b in &bundles {
        println!("{}", list_line(b));
        for line in list_issue_lines(b) {
            println!("{line}");
        }
    }
    ExitCode::SUCCESS
}

fn load_or_fail(dir: &str) -> Option<plan::Bundle> {
    match manifest::load(dir) {
        Ok(b) => Some(b),
        Err(e) => {
            eprintln!("nox-ig: {e}");
            None
        }
    }
}

fn run_inspect(dir: &str) -> ExitCode {
    let Some(b) = load_or_fail(dir) else {
        return ExitCode::from(1);
    };
    for line in inspect_report(&b) {
        println!("{line}");
    }
    ExitCode::SUCCESS
}

fn run_validate(dir: &str) -> ExitCode {
    let Some(b) = load_or_fail(dir) else {
        return ExitCode::from(1);
    };
    if b.issues.is_empty() {
        println!("{}: ok", b.id);
        return ExitCode::SUCCESS;
    }
    for i in &b.issues {
        println!("{}  {}", level_label(i), i.msg);
    }
    if b.errors().count() > 0 {
        eprintln!("nox-ig: {} has {} blocking issue(s)", b.id, b.errors().count());
        ExitCode::from(1)
    } else {
        println!("{}: ok, {} warning(s)", b.id, b.warnings().count());
        ExitCode::SUCCESS
    }
}

fn run_import(
    src: &str,
    slug: Option<&str>,
    caption_file: Option<&str>,
    root: Option<String>,
) -> ExitCode {
    let root = root_or_default(root);
    match import::import_with_caption(src, &root, slug, caption_file) {
        Ok(b) => {
            println!("imported {} -> {}", src, b.dir);
            println!("slides    {}", b.slides.len());
            println!(
                "caption   {} chars  {} hashtags",
                caption::char_len(&b.caption),
                caption::hashtags(&b.caption).len()
            );
            for i in &b.issues {
                println!("{}  {}", level_label(i), i.msg);
            }
            if b.ok() {
                println!("ok");
                ExitCode::SUCCESS
            } else {
                eprintln!(
                    "nox-ig: {} imported with {} blocking issue(s)",
                    b.id,
                    b.errors().count()
                );
                ExitCode::from(1)
            }
        }
        Err(e) => {
            eprintln!("nox-ig: {e}");
            ExitCode::from(1)
        }
    }
}

/// `manifest::load` + `plan::plan`, printing the issues when the bundle cannot
/// be posted. `ExitCode::from(1)` on refusal.
fn build_plan(dir: &str, user: Option<&str>) -> Result<plan::Plan, ExitCode> {
    let Some(bundle) = load_or_fail(dir) else {
        return Err(ExitCode::from(1));
    };
    match plan::plan(bundle, user) {
        Ok(p) => Ok(p),
        Err(issues) => {
            eprintln!("nox-ig: {} cannot be posted", dir);
            for i in &issues {
                eprintln!("  {}  {}", level_label(i), i.msg);
            }
            Err(ExitCode::from(1))
        }
    }
}

fn options_for(cmd: &Cmd, p: &plan::Plan) -> post::Options {
    let mut opt = post::Options {
        user: p.user.clone(),
        app: p.app.clone(),
        mime: p.mime.clone(),
        // ONLY an explicit `--user` may switch the phone's profile: naming a
        // user is a deliberate act, and the engine refuses otherwise.
        allow_switch: user_of(cmd).is_some(),
        ..post::Options::default()
    };
    match cmd {
        Cmd::Stage { .. } => {
            // stage stops before Share: approve is implied, auto-share is not.
            opt.approve = true;
        }
        Cmd::Post {
            auto_share,
            yes,
            first_comment,
            force,
            evidence,
            ..
        } => {
            opt.auto_share = *auto_share;
            opt.approve = *yes;
            opt.first_comment = *first_comment;
            opt.force = *force;
            opt.evidence = evidence.clone();
        }
        _ => {}
    }
    opt
}

fn user_of(cmd: &Cmd) -> Option<&str> {
    match cmd {
        Cmd::Stage { user, .. } | Cmd::Post { user, .. } => user.as_deref(),
        _ => None,
    }
}

fn dry_run_of(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Stage { dry_run: true, .. } | Cmd::Post { dry_run: true, .. }
    )
}

fn run_flow(cmd: &Cmd) -> ExitCode {
    if let Err(e) = preflight(cmd) {
        eprintln!("nox-ig: {e}");
        return ExitCode::from(1);
    }
    let dir = match cmd {
        Cmd::Stage { dir, .. } | Cmd::Post { dir, .. } => dir.as_str(),
        _ => return ExitCode::from(2),
    };
    let p = match build_plan(dir, user_of(cmd)) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let opt = options_for(cmd, &p);
    match run_post(cmd, &p, &opt) {
        Ok(out) => {
            if out.waiting_for_human {
                println!("composer ready - tap Share on the phone");
            }
            if out.posted {
                println!("posted {}", p.id());
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("nox-ig: {e}");
            ExitCode::from(1)
        }
    }
}

/// Run the flow on the real phone, or on the dry-run device when asked. The
/// dry-run command log is printed after the run so it stays in order.
fn run_post(
    cmd: &Cmd,
    p: &plan::Plan,
    opt: &post::Options,
) -> Result<post::Outcome, String> {
    let log = |prog: post::Progress| eprintln!("[{}] {}", phase_label(prog.phase), prog.line);
    if dry_run_of(cmd) {
        let dev = device::DryRunDevice::new();
        let res = post::run(&dev, p, opt, log);
        for line in dev.lines() {
            println!("{line}");
        }
        res
    } else {
        let dev = device::AdbDevice::from_env();
        post::run(&dev, p, opt, log)
    }
}

fn run_watch(dir: &str, timeout_ms: u64) -> ExitCode {
    match build_plan(dir, None) {
        Ok(p) => watch(&p, timeout_ms),
        Err(code) => code,
    }
}

fn watch(p: &plan::Plan, timeout_ms: u64) -> ExitCode {
    const POLL_MS: u64 = 500;
    let dev = device::AdbDevice::from_env();
    match post::watch_posted(&dev, p, timeout_ms, POLL_MS) {
        Ok(true) => {
            println!("posted {} (.nox-posted written)", p.id());
            ExitCode::SUCCESS
        }
        Ok(false) => {
            println!(
                "not posted: no success screen within {timeout_ms} ms (marker not written)"
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("nox-ig: {e}");
            ExitCode::from(1)
        }
    }
}

fn usage() -> String {
    concat!(
        "nox-ig - stage, validate and post Instagram carousels\n\n",
        "USAGE\n",
        "  nox-ig list [--root DIR] [--json]\n",
        "  nox-ig inspect <bundle-dir>\n",
        "  nox-ig validate <bundle-dir>\n",
        "  nox-ig import <project-dir> [--slug S] [--caption-file F] [--root DIR]\n",
        "  nox-ig stage <bundle-dir> [--user U] [--dry-run]\n",
        "  nox-ig post <bundle-dir> [--user U] [--auto-share --yes] [--first-comment]\n",
        "              [--dry-run] [--force] [--evidence DIR]\n",
        "  nox-ig watch <bundle-dir> [--timeout MS]\n"
    )
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(|s| s.to_string()).collect()
    }

    fn bundle(id: &str, slides: usize, text: &str, issues: Vec<plan::Issue>) -> plan::Bundle {
        plan::Bundle {
            dir: format!("/tmp/ig/{id}"),
            id: id.to_string(),
            slides: (1..=slides)
                .map(|i| plan::Slide {
                    path: format!("/tmp/ig/{id}/slides/slide-{i}.png"),
                    name: format!("slide-{i}.png"),
                    w: 1080,
                    h: 1350,
                })
                .collect(),
            caption: text.to_string(),
            caption_source: "caption.txt".to_string(),
            meta: plan::Meta::default(),
            issues,
        }
    }

    #[test]
    fn usage_lists_every_subcommand() {
        let text = usage();
        for cmd in ["list", "inspect", "validate", "import", "stage", "post", "watch"] {
            assert!(text.contains(&format!("nox-ig {cmd}")), "usage is missing {cmd}");
        }
    }

    #[test]
    fn parse_list() {
        assert_eq!(
            parse(&args("list")).unwrap(),
            Cmd::List {
                root: None,
                json: false
            }
        );
        assert_eq!(
            parse(&args("list --root /tmp/ig --json")).unwrap(),
            Cmd::List {
                root: Some("/tmp/ig".to_string()),
                json: true
            }
        );
    }

    #[test]
    fn parse_one_dir_commands() {
        assert_eq!(
            parse(&args("inspect /tmp/ig/a")).unwrap(),
            Cmd::Inspect {
                dir: "/tmp/ig/a".to_string()
            }
        );
        assert_eq!(
            parse(&args("validate /tmp/ig/a")).unwrap(),
            Cmd::Validate {
                dir: "/tmp/ig/a".to_string()
            }
        );
        assert!(parse(&args("inspect")).is_err(), "a dir is required");
        assert!(parse(&args("validate a b")).is_err(), "one dir only");
    }

    #[test]
    fn parse_import() {
        assert_eq!(
            parse(&args("import /tmp/proj")).unwrap(),
            Cmd::Import {
                src: "/tmp/proj".to_string(),
                slug: None,
                caption_file: None,
                root: None
            }
        );
        assert_eq!(
            parse(&args(
                "import /tmp/proj --slug Demo --caption-file /tmp/c.txt --root /tmp/ig"
            ))
            .unwrap(),
            Cmd::Import {
                src: "/tmp/proj".to_string(),
                slug: Some("Demo".to_string()),
                caption_file: Some("/tmp/c.txt".to_string()),
                root: Some("/tmp/ig".to_string())
            }
        );
        assert!(parse(&args("import")).is_err(), "a src is required");
        assert!(parse(&args("import /tmp/proj --slug")).is_err(), "missing value");
    }

    #[test]
    fn parse_stage_and_watch() {
        assert_eq!(
            parse(&args("stage /tmp/ig/a --user 0 --dry-run")).unwrap(),
            Cmd::Stage {
                dir: "/tmp/ig/a".to_string(),
                user: Some("0".to_string()),
                dry_run: true
            }
        );
        assert_eq!(
            parse(&args("watch /tmp/ig/a --timeout 5000")).unwrap(),
            Cmd::Watch {
                dir: "/tmp/ig/a".to_string(),
                timeout_ms: 5000
            }
        );
        assert_eq!(
            parse(&args("watch /tmp/ig/a")).unwrap(),
            Cmd::Watch {
                dir: "/tmp/ig/a".to_string(),
                timeout_ms: 120_000
            }
        );
        assert!(
            parse(&args("watch /tmp/ig/a --timeout soon")).is_err(),
            "--timeout is a number"
        );
    }

    #[test]
    fn parse_post_every_flag() {
        let cmd = parse(&args(
            "post /tmp/ig/a --user 0 --auto-share --yes --first-comment --dry-run --force --evidence /tmp/ev",
        ))
        .unwrap();
        assert_eq!(
            cmd,
            Cmd::Post {
                dir: "/tmp/ig/a".to_string(),
                user: Some("0".to_string()),
                auto_share: true,
                yes: true,
                first_comment: true,
                dry_run: true,
                force: true,
                evidence: Some("/tmp/ev".to_string())
            }
        );
        assert!(preflight(&cmd).is_ok());
    }

    #[test]
    fn auto_share_without_yes_is_a_flow_error_not_a_usage_error() {
        let cmd = parse(&args("post /tmp/ig/a --auto-share")).expect("parses fine");
        assert!(
            !matches!(cmd, Cmd::Post { yes: true, .. }),
            "no --yes given"
        );
        // Exit 1 territory: the parser accepted it, the run refuses it.
        let e = preflight(&cmd).unwrap_err();
        assert!(e.contains("--yes"), "{e}");
        // And with --yes it passes.
        let ok = parse(&args("post /tmp/ig/a --auto-share --yes")).unwrap();
        assert!(preflight(&ok).is_ok());
        // stage never needs --yes.
        assert!(preflight(&parse(&args("stage /tmp/ig/a")).unwrap()).is_ok());
    }

    #[test]
    fn unknown_flags_and_commands_are_usage_errors() {
        for line in [
            "list --nope",
            "inspect /tmp/a --json",
            "validate /tmp/a --deep",
            "import /tmp/p --nope",
            "stage /tmp/a --auto-share",
            "post /tmp/a --now",
            "watch /tmp/a --poll 5",
            "poster /tmp/a",
        ] {
            let e = parse(&args(line)).unwrap_err();
            assert!(!e.is_empty(), "{line} should be a usage error");
        }
        assert!(parse(&[]).is_err());
        // A flag where a value belongs is also a usage error.
        assert!(parse(&args("list --root --json")).is_err());
    }

    #[test]
    fn list_line_formats_ok_and_error() {
        let ok = bundle("demo-piece", 3, "seven point nine million", Vec::new());
        let line = list_line(&ok);
        assert!(line.starts_with("demo-piece"), "{line}");
        assert!(line.contains("3 slides"), "{line}");
        assert!(line.contains("ok"), "{line}");
        assert!(line.contains("caption 24 chars"), "{line}");
        assert!(list_issue_lines(&ok).is_empty());

        let bad = bundle(
            "broken",
            2,
            "hi",
            vec![
                plan::Issue::error("slide-2.png: unreadable PNG/JPEG header"),
                plan::Issue::warn("single slide: this posts as a photo, not a carousel"),
            ],
        );
        let line = list_line(&bad);
        assert!(line.contains("ERR"), "{line}");
        assert!(line.contains("1 issue"), "{line}");
        let issues = list_issue_lines(&bad);
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues[0].starts_with("  ERR"), "{issues:?}");
        assert!(issues[1].starts_with("  warn"), "{issues:?}");
        assert!(issues[0].contains("slide-2.png"));
    }

    #[test]
    fn json_escapes_quotes_backslashes_and_newlines() {
        assert_eq!(json_escape("plain"), "plain");
        assert_eq!(json_escape("say \"hi\""), "say \\\"hi\\\"");
        assert_eq!(json_escape("a\\b"), "a\\\\b");
        assert_eq!(json_escape("one\ntwo"), "one\\ntwo");
        assert_eq!(json_escape("cr\rlf\ttab"), "cr\\rlf\\ttab");
        assert_eq!(json_escape("bell\u{07}"), "bell\\u0007");
        // A caption with an emoji and a hashtag survives as UTF-8.
        let caption = "7.9 million \u{1f3d9}\u{fe0f} live here\n\"quoted\" \\ #demo";
        let escaped = json_escape(caption);
        assert!(escaped.contains('\u{1f3d9}'), "{escaped}");
        assert!(escaped.contains("\\\"quoted\\\""), "{escaped}");
        assert!(escaped.contains("\\n"), "{escaped}");
        assert!(!escaped.contains('\n'), "no raw newline: {escaped}");
        assert!(!escaped.contains("\"quoted\""), "{escaped}");
    }

    #[test]
    fn json_list_is_compact_and_well_shaped() {
        let one = bundle("a\"b", 2, "line\none", Vec::new());
        let text = json_list(&[one]);
        assert!(text.starts_with('[') && text.ends_with(']'), "{text}");
        assert!(text.contains("\"id\":\"a\\\"b\""), "{text}");
        assert!(text.contains("\"slides\":2"), "{text}");
        assert!(text.contains("\"caption_chars\":8"), "{text}");
        assert!(text.contains("\"ok\":true"), "{text}");
        assert!(text.contains("\"posted\":false"), "{text}");
        assert!(text.contains("\"issues\":["), "{text}");
        assert!(!text.contains('\n'), "one line: {text}");
        assert_eq!(json_list(&[]), "[]");
    }

    #[test]
    fn caption_preview_stops_at_eight_lines() {
        let text = (1..=12)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let preview = caption_preview(&text, 8);
        assert_eq!(preview.len(), 8);
        assert_eq!(preview[0], "line1");
        assert_eq!(preview[7], "line8");
        assert!(caption_preview("", 8).is_empty());
    }

    #[test]
    fn inspect_report_covers_the_basics() {
        let b = bundle(
            "demo-piece",
            2,
            "seven point nine million\n#demo #ontario",
            vec![plan::Issue::warn("not 4:5")],
        );
        let text = inspect_report(&b).join("\n");
        assert!(text.contains("id        demo-piece"), "{text}");
        assert!(text.contains("dir       /tmp/ig/demo-piece"), "{text}");
        assert!(text.contains("slides    2"), "{text}");
        assert!(text.contains("slide-1.png"), "{text}");
        assert!(text.contains("1080x1350"), "{text}");
        assert!(text.contains("caption.txt"), "{text}");
        assert!(text.contains("hashtags"), "{text}");
        assert!(text.contains("warnings  1"), "{text}");
        assert!(text.contains("warn  not 4:5"), "{text}");
        assert!(text.contains("posted    no"), "{text}");
        assert!(text.contains("caption preview"), "{text}");
        assert!(text.contains("#demo #ontario"), "{text}");
    }

    #[test]
    fn every_phase_has_a_label() {
        // Exhaustive by construction: the match in phase_label() fails to compile
        // if post::Phase grows a variant.
        let phases = [
            post::Phase::Start,
            post::Phase::EnsureUser,
            post::Phase::Push,
            post::Phase::Share,
            post::Phase::Composer,
            post::Phase::Caption,
            post::Phase::Confirm,
            post::Phase::Post,
            post::Phase::Assert,
            post::Phase::Done,
        ];
        let mut seen: Vec<&str> = phases.iter().map(|p| phase_label(*p)).collect();
        assert!(seen.iter().all(|l| !l.is_empty()));
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), phases.len(), "labels collide: {seen:?}");
    }
}
