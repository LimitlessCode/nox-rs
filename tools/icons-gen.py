#!/usr/bin/env python3
"""Rasterize the vendored SVGs into one 8-bit alpha atlas + a Rust table.

Dev-time only, and deliberately NOT a build step: the app ships the generated
assets/icons.bin and never rasterizes anything at runtime (no resvg in the
dependency tree, no SVG parsing on the UI thread).

    tools/icons-gen.py [--check] [--no-preview] [--only PACK]

In:  assets/icons/packs.tsv, assets/icons/manifest.tsv, assets/icons/<pack>/*.svg
Out: assets/icons.bin          packed alpha masks, 1 byte per pixel
     src/icons_gen.rs          @generated: PACKS/SIZES/ATLAS/SHEET + a test
     assets/icons-preview.png  contact sheet for eyeballing the raw atlas

Why Qt: PyQt5's QSvgRenderer is already on this box and rasterizes the packs
correctly (paths, strokes, viewBoxes, currentColor), so vendoring resvg (~140
crates) just to run this once would buy nothing. Each icon is rendered at 4x and
box-downscaled to the target size -- Qt's own scaling thins strokes noticeably,
and the downscale also gives a cleaner antialiased edge than a direct 1:1 render.
"""
import os
import sys

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")  # no display, ever

import argparse  # noqa: E402
import hashlib  # noqa: E402
import re  # noqa: E402

from PyQt5.QtCore import QByteArray, QRectF, Qt  # noqa: E402
from PyQt5.QtGui import QColor, QFont, QImage, QPainter  # noqa: E402
from PyQt5.QtSvg import QSvgRenderer  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
A = os.path.join(ROOT, "assets", "icons")
OUT_BIN = os.path.join(ROOT, "assets", "icons.bin")
OUT_RS = os.path.join(ROOT, "src", "icons_gen.rs")
OUT_PNG = os.path.join(ROOT, "assets", "icons-preview.png")

# the exact pixel sizes the UI draws at: 34 = settings preview, 26 = rail
# button, 18 = tray row / chip. The painter is 1:1, so nothing is ever scaled.
SIZES = [34, 26, 18]
SS = 4  # supersample factor
MIN_INK = 0.01  # a mask with less ink than this is a broken icon, not a thin one


def rows(path):
    out = []
    with open(path, encoding="utf-8") as fh:
        for i, line in enumerate(fh, 1):
            line = line.rstrip("\n")
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            out.append((i, line.split("\t")))
    return out


def load_packs():
    packs = []
    for i, f in rows(os.path.join(A, "packs.tsv")):
        if len(f) != 7:
            sys.exit(f"packs.tsv:{i}: want 7 tab fields, got {len(f)}")
        pack, label, lic, tmpl, weight, scale, lic_url = f
        packs.append(dict(pack=pack, label=label, lic=lic, tmpl=tmpl,
                          weight=float(weight), scale=float(scale), lic_url=lic_url))
    if not packs:
        sys.exit("packs.tsv: no packs")
    return packs


def load_manifest():
    man = []
    for i, f in rows(os.path.join(A, "manifest.tsv")):
        if len(f) != 3:
            sys.exit(f"manifest.tsv:{i}: want 3 tab fields, got {len(f)}")
        man.append(dict(canon=f[0], pack=f[1], file=f[2]))
    if not man:
        sys.exit("manifest.tsv: no rows")
    return man


def tune(svg_bytes, weight):
    """Scale every stroke-width by `weight`. The packs draw at different
    weights (lucide/feather 2 on a 24 grid, phosphor 16 on a 256 grid), and
    equalising them is what makes the rails look consistent when the human
    switches packs."""
    s = svg_bytes.decode("utf-8")
    n = [0]

    def sub(m):
        n[0] += 1
        return "%s%.3f%s" % (m.group(1), float(m.group(2)) * weight, m.group(3))

    s = re.sub(r'(stroke-width\s*=\s*")([0-9.]+)(")', sub, s)
    return s.encode("utf-8"), n[0]


def raster(svg_bytes, size, scale):
    """One square alpha mask: render at 4x, box-downscale, keep the alpha byte."""
    r = QSvgRenderer(QByteArray(svg_bytes))
    if not r.isValid():
        raise ValueError("Qt rejected the SVG")
    big = size * SS
    img = QImage(big, big, QImage.Format_ARGB32_Premultiplied)
    img.fill(0)
    p = QPainter(img)
    p.setRenderHint(QPainter.Antialiasing, True)
    p.setRenderHint(QPainter.SmoothPixmapTransform, True)
    inner = big * scale
    off = (big - inner) / 2.0
    r.render(p, QRectF(off, off, inner, inner))
    p.end()
    small = img.scaled(size, size, Qt.IgnoreAspectRatio, Qt.SmoothTransformation)
    return bytes(((small.pixel(x, y) >> 24) & 0xFF)
                 for y in range(size) for x in range(size))


def ink(a):
    return sum(1 for v in a if v > 40) / float(len(a))


def collect(packs, man, only=None):
    """-> list of (pack-dict, canon, size, mask). Fails loudly on a blank icon."""
    by_pack = {}
    for p in packs:
        by_pack[p["pack"]] = p
    cells, problems = [], []
    for pack in packs:
        if only and pack["pack"] != only:
            continue
        for row in man:
            if row["pack"] != pack["pack"]:
                continue
            path = os.path.join(A, pack["pack"], row["file"] + ".svg")
            if not os.path.isfile(path):
                problems.append(f"{pack['pack']}/{row['file']}: missing {path}")
                continue
            with open(path, "rb") as fh:
                raw = fh.read()
            svg, nsw = tune(raw, pack["weight"])
            if pack["weight"] != 1.0 and nsw == 0:
                problems.append(f"{pack['pack']}/{row['file']}: weight set but no stroke-width found")
            for size in SIZES:
                try:
                    mask = raster(svg, size, pack["scale"])
                except ValueError as e:
                    problems.append(f"{pack['pack']}/{row['file']} @{size}: {e}")
                    continue
                i = ink(mask)
                if i < MIN_INK:
                    problems.append(f"{pack['pack']}/{row['file']} @{size}: blank mask ({i:.4%} ink)")
                    continue
                cells.append((pack, row["canon"], size, mask, i))
    return cells, problems


def report(packs, man, cells):
    """Per-icon ink table, plus a check that every canonical name is covered by
    every pack (the Rust coverage test asserts the same thing through the real
    lookup -- this is the earlier, cheaper copy of that invariant)."""
    print("  pack      canon         " + "".join(f"{'@'+str(s):>9}" for s in SIZES))
    for pack in packs:
        for row in man:
            if row["pack"] != pack["pack"]:
                continue
            line = f"  {pack['pack']:<9} {row['canon']:<13}"
            for size in SIZES:
                hit = [c for c in cells
                       if c[0]["pack"] == pack["pack"] and c[1] == row["canon"] and c[2] == size]
                line += f"{hit[0][4]:>8.2%} " if hit else f"{'MISSING':>9}"
            print(line)
    want = {(p["pack"], r["canon"], s)
            for p in packs for r in man if r["pack"] == p["pack"] for s in SIZES}
    got = {(c[0]["pack"], c[1], c[2]) for c in cells}
    missing = want - got
    return missing


def gen_rust(packs, man, atlas, sheet):
    sha = hashlib.sha256(atlas).hexdigest()
    L = []
    L.append("//! @generated by tools/icons-gen.py -- DO NOT EDIT.")
    L.append("//!")
    L.append("//! Rasterized from assets/icons/<pack>/*.svg by the vendoring script")
    L.append("//! (assets/icons/manifest.tsv is the source of truth for names).")
    L.append("//! Regenerate with: python3 tools/icons-gen.py")
    L.append("")
    L.append("/// Pack ids, in packs.tsv order. `icons::packs()` returns these.")
    L.append("pub const PACKS: &[&str] = &[%s];" % ", ".join(f'"{p["pack"]}"' for p in packs))
    L.append("/// Human-readable pack names for the settings panel.")
    L.append("pub const LABELS: &[(&str, &str)] = &[%s];"
             % ", ".join(f'("{p["pack"]}", "{p["label"]}")' for p in packs))
    L.append("/// Licence of each vendored pack (the full text is next to the SVGs).")
    L.append("pub const LICENSES: &[(&str, &str)] = &[%s];"
             % ", ".join(f'("{p["pack"]}", "{p["lic"]}")' for p in packs))
    L.append("/// The sizes every icon is rasterized at; the painter is 1:1, so an")
    L.append("/// icon is always drawn at exactly one of these, never scaled.")
    L.append("pub const SIZES: &[u16] = &[%s];" % ", ".join(str(s) for s in SIZES))
    L.append("/// Canonical icon names, in manifest order (icons::icon_name maps an")
    L.append("/// Action to one of these; every pack must supply all of them).")
    L.append("pub const CANON: &[&str] = &[%s];"
             % ", ".join(f'"{c}"' for c in sorted({r["canon"] for r in man})))
    L.append("/// The pack used when nothing else is configured.")
    L.append('pub const DEFAULT_PACK: &str = "%s";' % packs[0]["pack"])
    L.append("")
    L.append("/// All masks, packed back to back, one byte (alpha) per pixel.")
    L.append('pub const ATLAS: &[u8] = include_bytes!("../assets/icons.bin");')
    L.append("/// sha256 of the committed atlas; `--check` compares against it.")
    L.append('pub const ATLAS_SHA: &str = "%s";' % sha)
    L.append("pub const ATLAS_LEN: usize = %d;" % len(atlas))
    L.append("")
    L.append("/// (canonical, pack, px, offset, len) -- every cell is px*px bytes of")
    L.append("/// alpha. Linear scan is fine: the UI asks for a few dozen of these per")
    L.append("/// repaint and there are only a few hundred cells.")
    L.append("pub const SHEET: &[(&str, &str, u16, usize, usize)] = &[")
    for canon, pack, px, off, ln in sheet:
        L.append(f'    ("{canon}", "{pack}", {px}, {off}, {ln}),')
    L.append("];")
    L.append("")
    L.append("#[cfg(test)]")
    L.append("mod generated {")
    L.append("    use super::*;")
    L.append("    #[test]")
    L.append("    fn every_pack_has_every_icon_at_every_size() {")
    L.append("        for p in PACKS {")
    L.append("            for c in CANON {")
    L.append("                for s in SIZES {")
    L.append("                    let hit = SHEET.iter().find(|r| r.0 == *c && r.1 == *p && r.2 == *s);")
    L.append("                    assert!(hit.is_some(), \"missing icon {c}/{p}@{s}\");")
    L.append("                }")
    L.append("            }")
    L.append("        }")
    L.append("    }")
    L.append("    #[test]")
    L.append("    fn every_cell_is_inside_the_atlas() {")
    L.append("        for (canon, pack, px, off, len) in SHEET {")
    L.append("            assert_eq!(*len, (*px as usize) * (*px as usize), \"{canon}/{pack}@{px}\");")
    L.append("            assert!(off + len <= ATLAS.len(), \"{canon}/{pack}@{px} runs past the atlas\");")
    L.append("        }")
    L.append("        assert_eq!(ATLAS.len(), ATLAS_LEN);")
    L.append("    }")
    L.append("}")
    L.append("")
    return "\n".join(L)


def preview(packs, man, cells, path):
    """Contact sheet: every pack on a row, every canonical name in a column, at
    all three sizes. Drawn with Qt so it needs nothing from the app. Text needs
    a QGuiApplication (offscreen: no display is ever touched)."""
    from PyQt5.QtGui import QGuiApplication

    app = QGuiApplication.instance() or QGuiApplication([sys.argv[0]])
    names = sorted({r["canon"] for r in man})
    gut, col, pad = 96, 46, 8
    row_h = max(SIZES) + 6 * pad
    w = gut + col * len(names) + pad
    h = pad + 52 + row_h * len(packs) + pad
    img = QImage(w, h, QImage.Format_ARGB32_Premultiplied)
    img.fill(QColor(18, 18, 20))
    p = QPainter(img)
    p.setRenderHint(QPainter.Antialiasing, True)
    p.setRenderHint(QPainter.TextAntialiasing, True)
    p.setFont(QFont("DejaVu Sans", 8))
    p.setPen(QColor(220, 220, 225))
    p.drawText(pad, pad + 12, "icon pack contact sheet -- generated by tools/icons-gen.py")
    for ci, name in enumerate(names):
        p.save()
        p.translate(gut + ci * col + col // 2 + 4, pad + 20)
        p.rotate(60)
        p.setPen(QColor(140, 140, 150))
        p.drawText(0, 0, name)
        p.restore()
    for pi, pack in enumerate(packs):
        y0 = pad + 52 + pi * row_h
        p.setPen(QColor(230, 230, 235))
        p.setFont(QFont("DejaVu Sans", 10, QFont.Bold))
        p.drawText(pad, y0 + 20, pack["label"])
        p.setFont(QFont("DejaVu Sans", 7))
        p.setPen(QColor(120, 120, 130))
        p.drawText(pad, y0 + 34, pack["lic"])
        for ci, name in enumerate(names):
            cx = gut + ci * col + col // 2
            for si, size in enumerate(SIZES):
                hit = [c for c in cells if c[0]["pack"] == pack["pack"]
                       and c[1] == name and c[2] == size]
                if not hit:
                    continue
                mask = hit[0][3]
                tile = QImage(size, size, QImage.Format_ARGB32_Premultiplied)
                tile.fill(QColor(0, 0, 0, 0))
                for yy in range(size):
                    for xx in range(size):
                        a = mask[yy * size + xx]
                        if a:
                            tile.setPixelColor(xx, yy, QColor(235, 235, 240, a))
                oy = y0 + pad + (max(SIZES) - size) // 2 + si * (size + 2)
                p.drawImage(cx - size // 2, oy, tile)
    p.end()
    img.save(path)
    return path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true",
                    help="regenerate in memory and fail if it differs from what is committed")
    ap.add_argument("--no-preview", action="store_true")
    ap.add_argument("--only", default=None, help="one pack id")
    ap.add_argument("--quiet", action="store_true")
    a = ap.parse_args()

    packs, man = load_packs(), load_manifest()
    cells, problems = collect(packs, man, a.only)
    missing = report(packs, man, cells)
    for m in missing:
        problems.append(f"no mask for {m[1]}/{m[0]}@{m[2]}")
    if problems:
        print("\n".join("  !! " + p for p in problems), file=sys.stderr)
        sys.exit(f"icons-gen: {len(problems)} problem(s), nothing written")

    atlas = bytearray()
    sheet = []
    for pack in packs:
        for row in man:
            if row["pack"] != pack["pack"]:
                continue
            for size in SIZES:
                hit = [c for c in cells if c[0]["pack"] == pack["pack"]
                       and c[1] == row["canon"] and c[2] == size]
                if not hit:
                    continue
                off = len(atlas)
                atlas.extend(hit[0][3])
                sheet.append((row["canon"], pack["pack"], size, off, size * size))
    rs = gen_rust(packs, man, bytes(atlas), sheet)

    if a.check:
        bad = []
        old_bin = open(OUT_BIN, "rb").read() if os.path.isfile(OUT_BIN) else b""
        old_rs = open(OUT_RS, encoding="utf-8").read() if os.path.isfile(OUT_RS) else ""
        if old_bin != bytes(atlas):
            bad.append(f"{os.path.relpath(OUT_BIN, ROOT)} differs "
                       f"({len(old_bin)} vs {len(atlas)} bytes)")
        if old_rs != rs:
            bad.append(f"{os.path.relpath(OUT_RS, ROOT)} differs")
        if bad:
            print("\n".join("  !! " + b for b in bad), file=sys.stderr)
            sys.exit("icons-gen --check: regenerate (the committed atlas is stale)")
        print(f"icons-gen --check: IDENTICAL ({len(atlas)} bytes, "
              f"{len(sheet)} cells, sha {hashlib.sha256(bytes(atlas)).hexdigest()[:16]})")
        return

    with open(OUT_BIN, "wb") as fh:
        fh.write(atlas)
    with open(OUT_RS, "w", encoding="utf-8") as fh:
        fh.write(rs)
    print(f"wrote {os.path.relpath(OUT_BIN, ROOT)}: {len(atlas)} bytes, "
          f"{len(sheet)} cells, {len(packs)} packs x {len({r['canon'] for r in man})} icons "
          f"x {len(SIZES)} sizes")
    print(f"wrote {os.path.relpath(OUT_RS, ROOT)}: {len(rs)} bytes")
    if not a.no_preview:
        print("wrote " + os.path.relpath(preview(packs, man, cells, OUT_PNG), ROOT))


if __name__ == "__main__":
    main()
