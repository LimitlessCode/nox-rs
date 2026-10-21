//! Coordinate probe: video-rect pixel -> device pixel, and the recipe line it
//! produces (W-C owns this file). The public API below is frozen in
//! `docs/DOCK-INTERFACE.md`.
//!
//! Everything here is pure math over `Rect`s, so it is unit-testable without an
//! X server: `main.rs` turns a button press into `device_of(...)` and pushes
//! `recipe_line(...)` into the console.

use crate::types::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tap {
    pub x: i32,
    pub y: i32,
}

/// Map one axis: `v` is `0 .. from-1` inside the video rect, the result is
/// `0 .. to-1` inside the device framebuffer. Endpoints are inclusive on both
/// sides, so the last video pixel is the last device pixel (no dead border).
fn scale_axis(v: i32, from: i32, to: i32) -> i32 {
    if to <= 1 {
        return 0;
    }
    if from <= 1 {
        return 0;
    }
    let t = (v as f64) / ((from - 1) as f64);
    let d = (t * ((to - 1) as f64)).round() as i32;
    d.clamp(0, to - 1)
}

/// Video-rect pixel -> device pixel. `video` is window-relative, the pointer
/// coords come in root/window relative the same way. None when the point is
/// outside the video rect or the device size is unknown.
pub fn device_of(
    video: Rect,
    dev_w: i32,
    dev_h: i32,
    px: i32,
    py: i32,
) -> Option<Tap> {
    if dev_w <= 0 || dev_h <= 0 || video.w <= 0 || video.h <= 0 {
        return None;
    }
    if !video.contains(px, py) {
        return None;
    }
    Some(Tap {
        x: scale_axis(px - video.x, video.w, dev_w),
        y: scale_axis(py - video.y, video.h, dev_h),
    })
}

/// One recipe step, newline-free, trailing comma included:
///     {"tap":{"x":700,"y":1400}},
pub fn recipe_line(t: &Tap) -> String {
    format!("{{\"tap\":{{\"x\":{},\"y\":{}}}}},", t.x, t.y)
}

/// `wm size` output -> (1440, 2960). Handles "Override size:" lines.
///
/// `wm size` prints the physical panel first and, when the phone is set to a
/// different display size, an `Override size:` line after it. The override is
/// what clicks actually hit, so it wins when both are present.
pub fn parse_wm_size(s: &str) -> Option<(i32, i32)> {
    let mut physical = None;
    let mut override_size = None;
    for line in s.lines() {
        let line = line.trim();
        let (dst, rest) = if let Some(r) = line.strip_prefix("Physical size:") {
            (&mut physical, r)
        } else if let Some(r) = line.strip_prefix("Override size:") {
            (&mut override_size, r)
        } else {
            continue;
        };
        let tok = rest.split_whitespace().next().unwrap_or("");
        let mut parts = tok.split(['x', 'X']);
        let (Some(w), Some(h), None) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(w), Ok(h)) = (w.trim().parse::<i32>(), h.trim().parse::<i32>()) else {
            continue;
        };
        if w > 0 && h > 0 {
            *dst = Some((w, h));
        }
    }
    override_size.or(physical)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mirror inside the 604-wide window at base_h = 982 (left rail + video).
    fn video() -> Rect {
        Rect::new(118, 6, 472, 970)
    }

    #[test]
    fn corners_map_to_device_edges() {
        let v = video();
        assert_eq!(device_of(v, 1440, 2960, v.x, v.y), Some(Tap { x: 0, y: 0 }));
        assert_eq!(
            device_of(v, 1440, 2960, v.right() - 1, v.bottom() - 1),
            Some(Tap { x: 1439, y: 2959 })
        );
        assert_eq!(
            device_of(v, 1440, 2960, v.x, v.bottom() - 1),
            Some(Tap { x: 0, y: 2959 })
        );
        assert_eq!(
            device_of(v, 1440, 2960, v.right() - 1, v.y),
            Some(Tap { x: 1439, y: 0 })
        );
    }

    #[test]
    fn centre_maps_near_half_device() {
        let v = video();
        let t = device_of(v, 1440, 2960, v.x + v.w / 2, v.y + v.h / 2).unwrap();
        assert!((t.x - 720).abs() <= 3, "{t:?}");
        assert!((t.y - 1480).abs() <= 3, "{t:?}");
        // Monotone along the axis and never outside the device.
        let mut last = -1;
        for dx in 0..v.w {
            let t = device_of(v, 1440, 2960, v.x + dx, v.y).unwrap();
            assert!(t.x >= last && (0..1440).contains(&t.x));
            last = t.x;
        }
    }

    #[test]
    fn outside_rect_is_none() {
        let v = video();
        assert_eq!(device_of(v, 1440, 2960, v.x - 1, v.y), None);
        assert_eq!(device_of(v, 1440, 2960, v.right(), v.y), None);
        assert_eq!(device_of(v, 1440, 2960, v.x, v.y - 1), None);
        assert_eq!(device_of(v, 1440, 2960, v.x, v.bottom()), None);
        // A click on the left rail is a UI click, never a tap.
        assert_eq!(device_of(v, 1440, 2960, 40, 500), None);
    }

    #[test]
    fn unknown_size_is_none() {
        let v = video();
        assert_eq!(device_of(v, 0, 2960, v.x + 10, v.y + 10), None);
        assert_eq!(device_of(v, 1440, 0, v.x + 10, v.y + 10), None);
        assert_eq!(device_of(v, -1440, -2960, v.x + 10, v.y + 10), None);
        assert_eq!(device_of(Rect::new(0, 0, 0, 0), 1440, 2960, 0, 0), None);
    }

    #[test]
    fn recipe_line_is_exact() {
        assert_eq!(
            recipe_line(&Tap { x: 700, y: 1400 }),
            r#"{"tap":{"x":700,"y":1400}},"#
        );
        assert_eq!(recipe_line(&Tap { x: 0, y: 0 }), r#"{"tap":{"x":0,"y":0}},"#);
        // No newline inside the step: main.rs adds it when pushing to console.
        assert!(!recipe_line(&Tap { x: 1, y: 2 }).contains('\n'));
    }

    #[test]
    fn wm_size_physical_and_override() {
        assert_eq!(
            parse_wm_size("Physical size: 1440x2960\n"),
            Some((1440, 2960))
        );
        assert_eq!(
            parse_wm_size("Physical size: 1440x2960\nOverride size: 1080x2220\n"),
            Some((1080, 2220))
        );
        assert_eq!(
            parse_wm_size("Physical size: 1440x2960\r\nOverride size: 1440x2960\r\n"),
            Some((1440, 2960))
        );
        // Junk never panics.
        assert_eq!(parse_wm_size(""), None);
        assert_eq!(parse_wm_size("garbage"), None);
        assert_eq!(parse_wm_size("Physical size: axb"), None);
        assert_eq!(parse_wm_size("Physical size: 1440x"), None);
    }
}
