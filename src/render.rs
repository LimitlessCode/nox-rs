//! Software painter: the chrome is drawn into the shared framebuffer with
//! plain integer fills plus fontdue-rasterised glyphs. No GL, no toolkit.
//!
//! FROZEN: w3 (ui.rs) may ADD `impl Painter` methods, but must not change the
//! existing signatures. Colour values are 0x00RRGGBB (bytes B,G,R,X in memory).
use crate::icons::Mask;
use crate::types::Rect;
use fontdue::{Font, FontSettings};
use std::collections::HashMap;

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

pub fn mix(a: u32, b: u32, t: u8) -> u32 {
    let t = t as u32;
    let f = |sh: u32| {
        let x = (a >> sh) & 0xff;
        let y = (b >> sh) & 0xff;
        ((x * (255 - t) + y * t) / 255) & 0xff
    };
    (f(16) << 16) | (f(8) << 8) | f(0)
}

pub struct Fonts {
    pub regular: Font,
    pub bold: Font,
    cache: HashMap<(bool, u32, u8), (fontdue::Metrics, Vec<u8>)>,
}

impl Fonts {
    pub fn load(regular: &str, bold: &str) -> Result<Fonts, String> {
        let rd = std::fs::read(regular).map_err(|e| format!("{regular}: {e}"))?;
        let bd = std::fs::read(bold).unwrap_or_else(|_| rd.clone());
        Ok(Fonts {
            regular: Font::from_bytes(rd, FontSettings::default())
                .map_err(|e| format!("font: {e}"))?,
            bold: Font::from_bytes(bd, FontSettings::default())
                .map_err(|e| format!("font: {e}"))?,
            cache: HashMap::new(),
        })
    }

    fn glyph(&mut self, ch: char, px: u8, bold: bool) -> &(fontdue::Metrics, Vec<u8>) {
        let key = (bold, ch as u32, px);
        if !self.cache.contains_key(&key) {
            let f = if bold { &self.bold } else { &self.regular };
            let g = f.rasterize(ch, px as f32);
            self.cache.insert(key, g);
        }
        self.cache.get(&key).unwrap()
    }

    pub fn text_w(&mut self, s: &str, px: u8, bold: bool) -> i32 {
        // sum the SAME rounded per-glyph advances that `text_opt` walks with:
        // the panels are sized from this number and painted by that one, so any
        // difference (rounding the total instead of each advance) leaves a long
        // hint clipped at the panel edge.
        let mut w = 0i32;
        for ch in s.chars() {
            let adv = if ch == '\t' {
                self.glyph(' ', px, bold).0.advance_width * 4.0
            } else {
                self.glyph(ch, px, bold).0.advance_width
            };
            w += adv.round() as i32;
        }
        w
    }

    pub fn line_h(px: u8) -> i32 {
        (px as i32 * 5) / 4
    }
}

pub struct Painter<'a> {
    pub pix: &'a mut [u32],
    pub w: i32,
    pub h: i32,
}

impl<'a> Painter<'a> {
    pub fn new(pix: &'a mut [u32], w: i32, h: i32) -> Self {
        Painter { pix, w, h }
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, c: u32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let i = (y * self.w + x) as usize;
        if i < self.pix.len() {
            self.pix[i] = c;
        }
    }

    #[inline]
    fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return 0;
        }
        let i = (y * self.w + x) as usize;
        *self.pix.get(i).unwrap_or(&0)
    }

    /// Alpha-blend a colour over what is already there.
    #[inline]
    fn blendpx(&mut self, x: i32, y: i32, c: u32, a: u8) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let d = self.get(x, y);
        let t = a as u32;
        let ch = |sh: u32| {
            let dv = (d >> sh) & 0xff;
            let sv = (c >> sh) & 0xff;
            ((dv * (255 - t) + sv * t) / 255) & 0xff
        };
        self.put(x, y, (ch(16) << 16) | (ch(8) << 8) | ch(0));
    }

    pub fn clear(&mut self, c: u32) {
        for p in self.pix.iter_mut() {
            *p = c;
        }
    }

    pub fn fill(&mut self, r: Rect, c: u32) {
        let x0 = r.x.max(0);
        let y0 = r.y.max(0);
        let x1 = r.right().min(self.w);
        let y1 = r.bottom().min(self.h);
        for y in y0..y1 {
            let base = (y * self.w) as usize;
            for x in x0..x1 {
                let i = base + x as usize;
                if i < self.pix.len() {
                    self.pix[i] = c;
                }
            }
        }
    }

    pub fn fill_a(&mut self, r: Rect, c: u32, a: u8) {
        for y in r.y.max(0)..r.bottom().min(self.h) {
            for x in r.x.max(0)..r.right().min(self.w) {
                self.blendpx(x, y, c, a);
            }
        }
    }

    /// Blend an icon mask over the framebuffer at top-left `(x, y)`.
    ///
    /// The effective coverage is `m.alpha * a / 255`, and the blend uses
    /// `blendpx` -- the exact same per-pixel arithmetic as the glyph blend in
    /// `text_opt` -- so icons and text antialias identically. The loop is
    /// clamped to the painter bounds and `blendpx` re-checks every pixel, so a
    /// mask half off-screen is clipped, never a panic. A zero mask byte or a
    /// zero `a` is a no-op.
    pub fn blit_alpha(&mut self, m: &Mask, x: i32, y: i32, tint: u32, a: u8) {
        if a == 0 || m.w == 0 || m.h == 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + m.w as i32).min(self.w);
        let y1 = (y + m.h as i32).min(self.h);
        let stride = m.w as usize;
        for py in y0..y1 {
            let row = (py - y) as usize * stride;
            for px in x0..x1 {
                let cov = m.alpha[row + (px - x) as usize];
                if cov == 0 {
                    continue;
                }
                let blend = ((cov as u32 * a as u32) / 255) as u8;
                self.blendpx(px, py, tint, blend);
            }
        }
    }

    /// Filled rect with rounded corners (radius in pixels).
    pub fn round_rect(&mut self, r: Rect, c: u32, rad: i32) {
        let rad = rad.max(0).min(r.w / 2).min(r.h / 2);
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                if rad > 0 {
                    let (dx, dy) = if x < r.x + rad {
                        (r.x + rad - x, 0)
                    } else if x >= r.right() - rad {
                        (x - (r.right() - rad - 1), 0)
                    } else {
                        (0, 0)
                    };
                    let dy = if y < r.y + rad {
                        (r.y + rad - y).max(dy)
                    } else if y >= r.bottom() - rad {
                        (y - (r.bottom() - rad - 1)).max(dy)
                    } else {
                        dy
                    };
                    let dx = if dy > 0 { dx.max(0) } else { dx };
                    if dy > 0 && dx > 0 {
                        let rr = rad * rad;
                        if dx * dx + dy * dy > rr {
                            continue;
                        }
                    }
                }
                self.put(x, y, c);
            }
        }
    }

    pub fn border(&mut self, r: Rect, c: u32, t: i32) {
        self.fill(Rect::new(r.x, r.y, r.w, t), c);
        self.fill(Rect::new(r.x, r.bottom() - t, r.w, t), c);
        self.fill(Rect::new(r.x, r.y, t, r.h), c);
        self.fill(Rect::new(r.right() - t, r.y, t, r.h), c);
    }

    /// Draw text with a baseline at (x, baseline). Returns the advance width.
    pub fn text(&mut self, f: &mut Fonts, x: i32, baseline: i32, s: &str, px: u8, c: u32) -> i32 {
        self.text_opt(f, x, baseline, s, px, c, false, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_opt(
        &mut self,
        f: &mut Fonts,
        x0: i32,
        baseline: i32,
        s: &str,
        px: u8,
        c: u32,
        bold: bool,
        clip_right: bool,
    ) -> i32 {
        let mut pen = x0;
        for ch in s.chars() {
            let (m, bmp) = {
                let g = f.glyph(ch, px, bold);
                (g.0, g.1.clone())
            };
            if m.width > 0 && m.height > 0 {
                let top = baseline + m.ymin + m.height as i32;
                for row in 0..m.height {
                    for col in 0..m.width {
                        let cov = bmp[row * m.width + col];
                        if cov == 0 {
                            continue;
                        }
                        let gx = pen + m.xmin + col as i32;
                        if clip_right && gx >= x0 + 4096 {
                            continue;
                        }
                        self.blendpx(gx, top + row as i32, c, cov);
                    }
                }
            }
            pen += m.advance_width.round() as i32;
        }
        pen - x0
    }

    /// Text truncated to fit `max_w`, with an ellipsis.
    pub fn text_fit(
        &mut self,
        f: &mut Fonts,
        x: i32,
        baseline: i32,
        s: &str,
        px: u8,
        c: u32,
        max_w: i32,
    ) {
        if f.text_w(s, px, false) <= max_w {
            self.text(f, x, baseline, s, px, c);
            return;
        }
        let ell = f.text_w("…", px, false);
        let mut acc = String::new();
        for ch in s.chars() {
            let mut trial = acc.clone();
            trial.push(ch);
            if f.text_w(&trial, px, false) + ell > max_w {
                break;
            }
            acc = trial;
        }
        acc.push('…');
        self.text(f, x, baseline, &acc, px, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Fonts {
        Fonts::load(
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        )
        .expect("DejaVuSans must be installed")
    }

    /// The tip panel is sized from `text_w` and painted by `text`: if the two
    /// ever disagree the last glyphs are clipped at the panel border.
    #[test]
    fn text_w_matches_the_painted_advance() {
        let mut f = fonts();
        let samples = [
            "Volume up",
            "presses the phone's volume up key",
            "closes this window and stops the mirror",
            "armed: every send opens Instagram",
            "opens Instagram's share sheet for this file",
            "iiiii",
            "mmmmm",
            "|Mi W|",
            "presses the phone's Home key",
        ];
        for px in [9u8, 11, 13] {
            let mut pix = vec![0u32; 2000 * 40];
            for s in samples {
                let measured = f.text_w(s, px, false);
                let painted = {
                    let mut p = Painter::new(&mut pix, 2000, 40);
                    p.text(&mut f, 4, 30, s, px, 0xffffff)
                };
                assert_eq!(
                    measured, painted,
                    "{s:?} at {px}px: text_w says {measured} but text() paints {painted}"
                );
            }
        }
    }

    /// A solid mask blits to exactly `mix(base, tint, a)` per pixel, `a` scales
    /// the coverage, a zero mask is a no-op, and an off-screen mask clips
    /// instead of panicking.
    #[test]
    fn blit_alpha_matches_mix_and_clips() {
        let (w, h) = (12i32, 10i32);
        let base = rgb(0x10, 0x20, 0x30);
        let tint = rgb(0xaa, 0xbb, 0xcc);
        let solid: &'static [u8] = Box::leak(vec![255u8; 9].into_boxed_slice());
        let zero: &'static [u8] = Box::leak(vec![0u8; 9].into_boxed_slice());
        let m = Mask { w: 3, h: 3, alpha: solid };
        let z = Mask { w: 3, h: 3, alpha: zero };

        let mut pix = vec![base; (w * h) as usize];
        {
            let mut p = Painter::new(&mut pix, w, h);
            p.blit_alpha(&m, 2, 3, tint, 255);
        }
        for yy in 0..3 {
            for xx in 0..3 {
                let i = ((3 + yy) * w + 2 + xx) as usize;
                assert_eq!(pix[i], mix(base, tint, 255), "solid pixel {xx},{yy}");
            }
        }
        assert_eq!(pix[0], base, "outside the mask must be untouched");
        assert_eq!(pix[0], base);

        // `a` scales the coverage with the same `/255` as the glyph blend.
        let mut pix2 = vec![base; (w * h) as usize];
        {
            let mut p = Painter::new(&mut pix2, w, h);
            p.blit_alpha(&m, 0, 0, tint, 128);
        }
        assert_eq!(pix2[0], mix(base, tint, 128));

        // a fully transparent mask, or a zero multiplier, changes nothing
        let mut pix3 = vec![base; (w * h) as usize];
        {
            let mut p = Painter::new(&mut pix3, w, h);
            p.blit_alpha(&z, 4, 4, tint, 255);
            p.blit_alpha(&m, 4, 4, tint, 0);
        }
        assert!(pix3.iter().all(|c| *c == base), "zero mask/a must be a no-op");

        // the framebuffer edge clips instead of panicking
        let mut pix4 = vec![base; (w * h) as usize];
        {
            let mut p = Painter::new(&mut pix4, w, h);
            p.blit_alpha(&m, -2, -2, tint, 255);
            p.blit_alpha(&m, w - 1, h - 1, tint, 255);
            p.blit_alpha(&m, w + 50, h + 50, tint, 255);
        }
        // the visible 1x1 of the top-left blit is blended, the rest clipped
        assert_eq!(pix4[0], mix(base, tint, 255));
        assert_eq!(pix4[(h - 1) as usize * w as usize + (w - 1) as usize], mix(base, tint, 255));
    }
}
