//! Icon lookup layer: maps an `Action` (or a canonical name) plus a pack id and
//! a pixel size to a `Mask`, a direct borrowed view into the generated alpha
//! atlas. FROZEN INTERFACE: see docs/ICONS-INTERFACE.md.
//!
//! `lookup` is an exact `(canon, pack, px)` match: it never scales, never
//! substitutes and never falls back. Callers that want a fallback ask `glyph()`
//! in `ui.rs`.
use crate::icons_gen as gen;
use crate::types::Action;
use std::collections::HashMap;
use std::sync::OnceLock;

/// One rasterized icon: `w * h` coverage bytes, row-major, top-left origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mask {
    pub w: u16,
    pub h: u16,
    pub alpha: &'static [u8],
}

/// Rail buttons are 46 px; their icons are drawn at this pixel size.
pub const RAIL_PX: u16 = 26;
/// Tray rows and chips draw at this pixel size.
pub const ROW_PX: u16 = 18;
/// The settings preview draws at this pixel size.
pub const BIG_PX: u16 = 34;

/// Pack ids in registry order.
pub fn packs() -> &'static [&'static str] {
    gen::PACKS
}

/// Human-readable pack labels, parallel to `packs()`.
pub fn pack_labels() -> &'static [(&'static str, &'static str)] {
    gen::LABELS
}

/// Licence of a pack, or `""` for an unknown id.
pub fn pack_license(pack: &str) -> &'static str {
    gen::LICENSES
        .iter()
        .find(|(p, _)| *p == pack)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

/// True when `pack` is a registered pack id.
pub fn has_pack(pack: &str) -> bool {
    gen::PACKS.contains(&pack)
}

/// The pack used when nothing else is configured.
pub fn default_pack() -> &'static str {
    gen::DEFAULT_PACK
}

type Key = (&'static str, &'static str, u16);

/// The generated sheet, indexed once. Values are `(offset, len)` into
/// `icons_gen::ATLAS`, so a `Mask` borrows the atlas directly and no lookup
/// allocates. The keys borrow the `SHEET` string literals (which are `'static`).
fn index() -> &'static HashMap<Key, (usize, usize)> {
    static IDX: OnceLock<HashMap<Key, (usize, usize)>> = OnceLock::new();
    IDX.get_or_init(|| {
        gen::SHEET
            .iter()
            .map(|(canon, pack, px, off, len)| ((*canon, *pack, *px), (*off, *len)))
            .collect()
    })
}

/// Exact-match lookup into the generated sheet. `None` for an unknown name,
/// pack or size: there is no nearest match and nothing is scaled.
pub fn lookup(canon: &str, pack: &str, px: u16) -> Option<Mask> {
    let (off, len) = *index().get(&(canon, pack, px))?;
    Some(Mask {
        w: px,
        h: px,
        alpha: &gen::ATLAS[off..off + len],
    })
}

/// Canonical icon name for an action, or `None` for actions that never draw an
/// icon (`None`, the two row targets).
pub fn icon_name(a: Action) -> Option<&'static str> {
    Some(match a {
        Action::Power => "power",
        Action::VolUp => "vol-up",
        Action::VolDown => "vol-down",
        Action::Mute => "vol-mute",
        Action::Home => "home",
        Action::Back => "back",
        Action::Recents => "recents",
        Action::TypeInput => "type-input",
        Action::Rotate => "rotate",
        Action::ScreenOff => "screen-off",
        Action::Mirror => "mirror",
        Action::Transfers => "transfers",
        Action::PickFiles => "pick-files",
        Action::ArmIg => "arm-ig",
        Action::ClearDone => "clear-done",
        Action::Settings => "settings",
        Action::DragStart => "drag",
        Action::Quit => "quit",
        // no atlas icon: Probe draws its glyph from `ui::glyph` (and must stay
        // out of GLYPH_ACTIONS, which asserts atlas coverage)
        Action::Probe => return None,
        // no atlas icon either: the carousel panel draws `▦` from `ui::glyph`
        Action::IgPost => return None,
        Action::None | Action::ShareRow(_) | Action::RemoveRow(_) => return None,
    })
}

/// The icon an action draws in `pack` at `px`, if that pack supplies it.
pub fn for_action(a: Action, pack: &str, px: u16) -> Option<Mask> {
    lookup(icon_name(a)?, pack, px)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::GLYPH_ACTIONS;

    /// Every action the chrome has a glyph for must have a real icon in every
    /// shipped pack at the rail size. A missing cell fails here, not on screen.
    #[test]
    fn every_glyph_action_has_an_icon_in_every_pack() {
        for p in packs() {
            for a in GLYPH_ACTIONS {
                let m = for_action(a, p, RAIL_PX)
                    .unwrap_or_else(|| panic!("{a:?} has no icon in {p}@{RAIL_PX}"));
                assert_eq!(m.w as usize * m.h as usize, m.alpha.len(), "{a:?}/{p}");
            }
        }
    }

    /// `lookup` is exact: unknown pack, unknown name and an unshipped size all
    /// miss, and every hit's mask is exactly `w * h` coverage bytes.
    #[test]
    fn lookup_is_exact_and_masks_are_consistent() {
        assert!(lookup("power", "does-not-exist", RAIL_PX).is_none());
        assert!(lookup("not-an-icon", "lucide", RAIL_PX).is_none());
        assert!(lookup("power", "lucide", 25).is_none());
        assert!(lookup("power", "lucide", 0).is_none());
        for c in gen::CANON {
            for p in packs() {
                for &s in gen::SIZES {
                    let m = lookup(c, p, s).unwrap_or_else(|| panic!("missing {c}/{p}@{s}"));
                    assert_eq!(m.w, s, "{c}/{p}@{s}");
                    assert_eq!(m.h, s, "{c}/{p}@{s}");
                    assert_eq!(m.w as usize * m.h as usize, m.alpha.len(), "{c}/{p}@{s}");
                }
            }
        }
    }

    #[test]
    fn non_icon_actions_map_to_none() {
        assert!(icon_name(Action::None).is_none());
        assert!(icon_name(Action::ShareRow(0)).is_none());
        assert!(icon_name(Action::RemoveRow(0)).is_none());
        assert!(for_action(Action::None, "lucide", RAIL_PX).is_none());
    }

    #[test]
    fn pack_registry_helpers() {
        assert!(has_pack("lucide"));
        assert!(!has_pack("nope"));
        assert_eq!(default_pack(), gen::DEFAULT_PACK);
        assert_eq!(pack_license("lucide"), "ISC");
        assert_eq!(pack_license("nope"), "");
        assert_eq!(pack_labels().len(), packs().len());
    }
}
