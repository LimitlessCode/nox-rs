//! Device status for the dock's STATUS card (W-B owns this file). The public
//! API below is frozen in `docs/DOCK-INTERFACE.md`.
//!
//! Parsers are pure functions over adb output, `poll` is the only one that
//! touches the device and must run on a worker thread.

use crate::transfer::Cfg;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub battery_pct: Option<u8>,
    pub temp_c: Option<f32>,
    pub user: Option<String>,
    pub focus: Option<String>,
    pub screen: Option<String>,
    pub storage: Option<String>,
    pub uptime: Option<String>,
}

/// `dumpsys battery` -> (level, temperature / 10).
pub fn parse_battery(dumpsys_battery: &str) -> (Option<u8>, Option<f32>) {
    let mut level = None;
    let mut temp = None;
    for line in dumpsys_battery.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("level:") {
            level = v.trim().parse::<u8>().ok();
        } else if let Some(v) = line.strip_prefix("temperature:") {
            temp = v.trim().parse::<f32>().ok().map(|t| t / 10.0);
        }
    }
    (level, temp)
}

/// The package part of a `Window{... pkg/activity ...}` / `ActivityRecord{...}`
/// token. System windows such as `StatusBar` have no package, in which case
/// this returns None and the caller can fall back to `mFocusedApp`.
fn focus_package(rest: &str) -> Option<String> {
    let inner = match rest.find('{') {
        Some(i) => &rest[i + 1..],
        None => rest,
    };
    let inner = inner.trim_end_matches('}');
    let mut fallback = None;
    for tok in inner.split_whitespace() {
        let tok = tok.trim_end_matches('}');
        if let Some((pkg, _activity)) = tok.split_once('/') {
            if !pkg.is_empty() {
                return Some(pkg.to_string());
            }
        }
        // A bare package name (no slash) also counts, but not the hash, `u0`
        // or the system-window labels (`StatusBar`, `NotificationShade`, ...).
        if fallback.is_none()
            && tok.contains('.')
            && !tok.starts_with('u')
            && !tok.starts_with('t')
        {
            fallback = Some(tok.to_string());
        }
    }
    fallback
}

pub fn parse_focus(dumpsys_window: &str) -> Option<String> {
    let mut current = None;
    let mut focused = None;
    for raw in dumpsys_window.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("mCurrentFocus=") {
            current = focus_package(rest);
        } else if let Some(rest) = line.strip_prefix("mFocusedApp=") {
            focused = focus_package(rest);
        }
    }
    current.or(focused)
}

/// `pm list users` + `am get-current-user` -> "10 Pi" / "0 Owner" / "10".
pub fn parse_users(pm_list_users: &str, current: &str) -> Option<String> {
    let current = current.trim();
    if current.is_empty() {
        return None;
    }
    for line in pm_list_users.lines() {
        let Some(start) = line.find("UserInfo{") else {
            continue;
        };
        let body_start = start + "UserInfo{".len();
        let Some(end_rel) = line[body_start..].find('}') else {
            continue;
        };
        let body = &line[body_start..body_start + end_rel];
        let mut fields = body.splitn(3, ':');
        let id = fields.next().unwrap_or("").trim();
        let name = fields.next().unwrap_or("").trim();
        if id != current {
            continue;
        }
        return Some(if name.is_empty() {
            id.to_string()
        } else {
            format!("{id} {name}")
        });
    }
    None
}

/// `dumpsys power` -> "on" / "off".
pub fn parse_screen(dumpsys_power: &str) -> Option<String> {
    let mut display = None;
    for raw in dumpsys_power.lines() {
        let line = raw.trim();
        if let Some(v) = line.strip_prefix("mWakefulness=") {
            match v.trim() {
                "Awake" => return Some("on".into()),
                "Asleep" | "Dozing" => return Some("off".into()),
                _ => {}
            }
        }
        if line.contains("Display Power") {
            if let Some(i) = line.find("state=") {
                let state = line[i + "state=".len()..]
                    .split([' ', ','])
                    .next()
                    .unwrap_or("")
                    .trim();
                display = match state {
                    "ON" => Some("on".into()),
                    "OFF" => Some("off".into()),
                    _ => None,
                };
            }
        }
    }
    display
}

/// Parse a `df` block count into bytes. Android's plain `df` reports 1K blocks;
/// `-h` suffixes are tolerated too.
fn blocks_bytes(tok: &str) -> Option<u64> {
    let tok = tok.replace(',', "");
    let (num, mult) = if let Some(s) = tok.strip_suffix(['K', 'k']) {
        (s, 1u64 << 10)
    } else if let Some(s) = tok.strip_suffix(['M', 'm']) {
        (s, 1u64 << 20)
    } else if let Some(s) = tok.strip_suffix(['G', 'g']) {
        (s, 1u64 << 30)
    } else if let Some(s) = tok.strip_suffix(['T', 't']) {
        (s, 1u64 << 40)
    } else {
        (tok.as_str(), 1u64 << 10)
    };
    let n: u64 = num.trim().parse().ok()?;
    n.checked_mul(mult)
}

/// `df /data` -> free space, e.g. "41G free".
pub fn parse_storage(df_output: &str) -> Option<String> {
    let line = df_output
        .lines()
        .find(|l| l.split_whitespace().any(|t| t == "/data"))?;
    let toks: Vec<&str> = line.split_whitespace().collect();
    // ... Used Available Use% Mounted-on -> available sits before the Use%.
    let pct = toks.iter().position(|t| t.ends_with('%'))?;
    let available = toks.get(pct.checked_sub(1)?)?;
    let bytes = blocks_bytes(available)?;
    let out = if bytes >= 1_000_000_000 {
        format!("{}G free", (bytes as f64 / 1_000_000_000.0).round() as u64)
    } else if bytes >= 1_000_000 {
        format!("{}M free", (bytes as f64 / 1_000_000.0).round() as u64)
    } else {
        format!("{}K free", (bytes as f64 / 1_000.0).round() as u64)
    };
    Some(out)
}

fn leading_u64(s: &str) -> Option<u64> {
    let digits: String = s
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// `uptime` -> compact "3d 4h" (hours/minutes when there is no day count).
pub fn parse_uptime(uptime_output: &str) -> Option<String> {
    let i = uptime_output.find("up ")?;
    let after = &uptime_output[i + 3..];
    let end = ["user", "load average"]
        .iter()
        .filter_map(|k| after.find(k))
        .min()
        .unwrap_or(after.len());
    let segment = &after[..end];

    let mut days = 0u64;
    let mut hours = 0u64;
    let mut mins = 0u64;
    for part in segment.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let lower = part.to_ascii_lowercase();
        if lower.contains("day") {
            if let Some(n) = leading_u64(part) {
                days = n;
            }
        } else if part.contains(':') {
            let mut it = part.split(':');
            if let Some(h) = it.next().and_then(|s| s.trim().parse::<u64>().ok()) {
                hours = h;
                if let Some(m) = it.next().and_then(|s| s.trim().parse::<u64>().ok()) {
                    mins = m;
                }
            }
        } else if lower.contains("hour") {
            if let Some(n) = leading_u64(part) {
                hours = n;
            }
        } else if lower.contains("min") {
            if let Some(n) = leading_u64(part) {
                mins = n;
            }
        }
    }

    if days == 0 && hours == 0 && mins == 0 {
        return None;
    }
    let out = if days > 0 {
        if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        }
    } else if hours > 0 {
        if mins > 0 {
            format!("{hours}h {mins}m")
        } else {
            format!("{hours}h")
        }
    } else {
        format!("{mins}m")
    };
    Some(out)
}

fn read(cfg: &Cfg, cmd: &str) -> Option<String> {
    crate::transfer::shell(cfg, cmd).ok()
}

/// Worker thread only: six `adb shell` reads, never panics.
pub fn poll(cfg: &Cfg) -> Status {
    let (battery_pct, temp_c) = read(cfg, "dumpsys battery | grep -E 'level|temperature'")
        .map(|s| parse_battery(&s))
        .unwrap_or((None, None));

    let focus = read(
        cfg,
        "dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'",
    )
    .and_then(|s| parse_focus(&s));

    let user = match (
        read(cfg, "pm list users"),
        read(cfg, "am get-current-user"),
    ) {
        (Some(users), Some(current)) => parse_users(&users, &current),
        _ => None,
    };

    let screen = read(cfg, "dumpsys power | grep -E 'mWakefulness=|Display Power'")
        .and_then(|s| parse_screen(&s));

    let storage = read(cfg, "df /data | tail -1").and_then(|s| parse_storage(&s));

    let uptime = read(cfg, "uptime").and_then(|s| parse_uptime(&s));

    Status {
        battery_pct,
        temp_c,
        user,
        focus,
        screen,
        storage,
        uptime,
    }
}

impl Status {
    pub fn pairs(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();

        if let Some(pct) = self.battery_pct {
            let mut parts = vec![format!("{pct}%")];
            if let Some(t) = self.temp_c {
                parts.push(format!("{t:.1}C"));
            }
            out.push(("battery".into(), parts.join("  ")));
        } else if let Some(t) = self.temp_c {
            out.push(("battery".into(), format!("{t:.1}C")));
        }

        if let Some(v) = &self.user {
            out.push(("user".into(), v.clone()));
        }
        if let Some(v) = &self.screen {
            out.push(("screen".into(), v.clone()));
        }
        if let Some(v) = &self.focus {
            out.push(("focus".into(), v.clone()));
        }
        if let Some(v) = &self.storage {
            out.push(("storage".into(), v.clone()));
        }
        if let Some(v) = &self.uptime {
            out.push(("uptime".into(), v.clone()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BATTERY: &str = "  level: 78\n  temperature: 324\n";
    const WINDOW: &str = "  mCurrentFocus=Window{8f2c1e u0 com.instagram.android/com.instagram.android.activity.MainTabActivity}\n  mFocusedApp=ActivityRecord{7e1 u0 com.instagram.android/.activity.MainTabActivity t42}\n";
    const USERS: &str = "Users:\n\tUserInfo{0:Owner:c13} running\n\tUserInfo{10:Pi:410} running\n";
    const DF: &str = "Filesystem      1K-blocks     Used Available Use% Mounted on\n/dev/block/dm-42 110321664 70321152  40000512  64% /data\n";

    #[test]
    fn parses_the_battery_fixture() {
        let (level, temp) = parse_battery(BATTERY);
        assert_eq!(level, Some(78));
        assert!((temp.unwrap() - 32.4).abs() < 1e-4, "324 -> 32.4C");
    }

    #[test]
    fn parses_the_focus_fixture() {
        assert_eq!(parse_focus(WINDOW).as_deref(), Some("com.instagram.android"));
    }

    #[test]
    fn focus_on_a_system_window_falls_back_to_the_package() {
        let s = "  mCurrentFocus=Window{1 u0 StatusBar}\n  mFocusedApp=ActivityRecord{2 u0 com.instagram.android/.activity.MainTabActivity t42}\n";
        assert_eq!(parse_focus(s).as_deref(), Some("com.instagram.android"));

        let sysui = "  mCurrentFocus=Window{1 u0 com.android.systemui/com.android.systemui.statusbar.phone.StatusBar}\n";
        assert_eq!(parse_focus(sysui).as_deref(), Some("com.android.systemui"));
    }

    #[test]
    fn parses_the_users_fixture() {
        assert_eq!(parse_users(USERS, "10").as_deref(), Some("10 Pi"));
        assert_eq!(parse_users(USERS, "0\n").as_deref(), Some("0 Owner"));
        assert_eq!(parse_users("Users:\n\tUserInfo{10::410} running\n", "10").as_deref(), Some("10"));
        assert_eq!(parse_users(USERS, "11"), None);
        assert_eq!(parse_users(USERS, ""), None);
    }

    #[test]
    fn parses_the_storage_fixture() {
        assert_eq!(parse_storage(DF).as_deref(), Some("41G free"));
    }

    #[test]
    fn parses_screen_state() {
        assert_eq!(
            parse_screen("  mWakefulness=Awake\n  Display Power: state=ON\n").as_deref(),
            Some("on")
        );
        assert_eq!(
            parse_screen("  mWakefulness=Asleep\n  Display Power: state=OFF\n").as_deref(),
            Some("off")
        );
        assert_eq!(parse_screen("  Display Power: state=ON\n").as_deref(), Some("on"));
        assert_eq!(parse_screen("  Display Power: state=OFF\n").as_deref(), Some("off"));
        assert_eq!(parse_screen("nothing here\n"), None);
    }

    #[test]
    fn parses_uptime_shapes() {
        assert_eq!(
            parse_uptime(" 12:34:56 up 3 days,  4:02,  2 users,  load average: 0.00, 0.00, 0.00\n")
                .as_deref(),
            Some("3d 4h")
        );
        assert_eq!(
            parse_uptime(" 12:34:56 up 4:02,  1 user,  load average: 0.00, 0.00, 0.00\n").as_deref(),
            Some("4h 2m")
        );
        assert_eq!(parse_uptime(" 12:34:56 up 5 min, 1 user\n").as_deref(), Some("5m"));
        assert_eq!(parse_uptime("garbage\n"), None);
    }

    #[test]
    fn garbage_input_is_none_never_a_panic() {
        for s in ["", "\n", "not adb output at all", "level: x\ntemperature: y"] {
            let (level, temp) = parse_battery(s);
            assert_eq!(level, None);
            assert_eq!(temp, None);
            assert_eq!(parse_focus(s), None);
            assert_eq!(parse_users(s, "0"), None);
            assert_eq!(parse_screen(s), None);
            assert_eq!(parse_storage(s), None);
            assert_eq!(parse_uptime(s), None);
        }
    }

    #[test]
    fn pairs_come_out_in_dock_order_and_omit_unknowns() {
        let s = Status {
            battery_pct: Some(78),
            temp_c: Some(32.4),
            user: Some("10 Pi".into()),
            focus: Some("com.instagram.android".into()),
            screen: Some("on".into()),
            storage: Some("41G free".into()),
            uptime: Some("3d 4h".into()),
        };
        assert_eq!(
            s.pairs(),
            vec![
                ("battery".to_string(), "78%  32.4C".to_string()),
                ("user".to_string(), "10 Pi".to_string()),
                ("screen".to_string(), "on".to_string()),
                ("focus".to_string(), "com.instagram.android".to_string()),
                ("storage".to_string(), "41G free".to_string()),
                ("uptime".to_string(), "3d 4h".to_string()),
            ]
        );
        assert!(Status::default().pairs().is_empty());
    }
}
