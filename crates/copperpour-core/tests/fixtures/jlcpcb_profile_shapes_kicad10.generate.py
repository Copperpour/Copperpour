"""Builds the JLCPCB profile's shapes and unmeasured fixtures, and the oracle.

Run with KiCad 10's own Python, in this directory:

    <KiCad's python3> jlcpcb_profile_shapes_kicad10.generate.py

The boards are written as text, then loaded and saved by pcbnew. Everything in
the oracle is KiCad's: the mask webs and silkscreen pens are read from the
Gerbers kicad-cli plots, the copper gaps from its DRC, and the edge webs from
the outline polygons pcbnew builds.
"""

import ast
import json
import math
import os
import re
import shutil
import subprocess
import tempfile

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
CLI = os.environ.get(
    "KICAD_CLI", "/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli"
)

HEAD = """(kicad_pcb (version 20260206) (generator "pcbnew") (generator_version "10.0")
(general (thickness 1.6)) (paper "A4")
(layers (0 "F.Cu" signal) (2 "B.Cu" signal) (1 "F.Mask" user) (3 "B.Mask" user)
 (5 "F.SilkS" user "F.Silkscreen") (7 "B.SilkS" user "B.Silkscreen") (25 "Edge.Cuts" user) (35 "F.Fab" user))
(setup (stackup
  (layer "F.SilkS" (type "Top Silk Screen"))
  (layer "F.Mask" (type "Top Solder Mask") (color "Black") (thickness 0.01))
  (layer "F.Cu" (type "copper") (thickness 0.035))
  (layer "dielectric 1" (type "core") (thickness 1.51) (material "FR4") (epsilon_r 4.5) (loss_tangent 0.02))
  (layer "B.Cu" (type "copper") (thickness 0.035))
  (layer "B.Mask" (type "Bottom Solder Mask") (color "#204060FF") (thickness 0.01))
  (layer "B.SilkS" (type "Bottom Silk Screen")))
 (pad_to_mask_clearance 0.03) (tenting (front yes) (back yes)))
"""


def footprint(ref, at, body, extra="", side="F"):
    return (
        f'(footprint "t:{ref}" (layer "{side}.Cu") (at {at}) {extra} '
        f'(property "Reference" "{ref}" (at 0 0 0) (layer "F.Fab") '
        f"(effects (font (size 1 1) (thickness 0.15)))) {body})\n"
    )


def pad(ref, number, at, kind, size, more="", side="F"):
    return (
        f'(pad "{number}" smd {kind} (at {at}) (size {size}) '
        f'(layers "{side}.Cu" "{side}.Mask") {more} (net "{ref}_{number}"))'
    )


def hole(at, drill, size=None, kind="np_thru_hole", number="", more=""):
    size = size or drill
    oval = "oval " if " " in str(drill) else ""
    shape = "oval" if oval else "circle"
    pair = size if oval else f"{size} {size}"
    net = f'(net "{more or number}")' if kind == "thru_hole" else ""
    return (
        f'(pad "{number}" {kind} {shape} (at {at}) (size {pair}) '
        f'(drill {oval}{drill}) (layers "*.Cu" "*.Mask") {net})'
    )


# Pairs of pads: name, footprint angle, side, first pad, second pad, each as
# (offset and angle in the footprint, shape, size, more).
CHAMFER = "(roundrect_rratio 0.2) (chamfer_ratio 0.3) (chamfer top_right bottom_left)"
CHAMFER_SHARP = "(roundrect_rratio 0) (chamfer_ratio 0.4) (chamfer top_right)"
PAIRS = [
    ("rect_diagonal", 0, "F", ("0 0", "rect", "1 1", ""), ("1.12 1.1", "rect", "1 1", "")),
    ("round_roundrect", 0, "F", ("0 0", "roundrect", "1 1", "(roundrect_rratio 0.5)"), ("1.15 0", "rect", "1 1", "")),
    ("long_roundrect", 20, "F", ("0 0 20", "roundrect", "2 1", "(roundrect_rratio 0.5)"), ("1.7 0.3 20", "rect", "1 1", "")),
    ("roundrects", 0, "B", ("0 0", "roundrect", "1 1", "(roundrect_rratio 0.25)"), ("1.02 1.02", "roundrect", "1 1", "(roundrect_rratio 0.25)")),
    ("trapezoid", 0, "F", ("0 0", "trapezoid", "2 1", "(rect_delta 0 0.5)"), ("1.6 0.9", "rect", "0.5 1", "")),
    ("trapezoid_turned", 37, "F", ("0 0 37", "trapezoid", "2 1", "(rect_delta 0.3 0)"), ("0.9 -1.2 37", "rect", "1 1", "")),
    ("trapezoid_back", 0, "B", ("0 0", "trapezoid", "2 1", "(rect_delta 0 0.5)"), ("1.6 -0.95", "rect", "0.7 1", "")),
    ("chamfered", 0, "F", ("0 0", "roundrect", "1 1", CHAMFER), ("0.93 -0.93", "rect", "1 1", "")),
    ("chamfered_round_side", 0, "F", ("0 0", "roundrect", "1 1", CHAMFER), ("1.03 1.03", "rect", "1 1", "")),
    ("chamfered_turned", 30, "F", ("0 0 30", "roundrect", "2 1", CHAMFER_SHARP), ("1.36 -0.9 30", "rect", "1 1", "")),
    ("oval_circle", 0, "F", ("0 0 45", "oval", "2 1", ""), ("1.05 0.45", "circle", "1 1", "")),
]


def shapes_board():
    out = HEAD
    names = {}
    # A rounded outline, 100 x 80.
    out += '(gr_rect (start 0 0) (end 100 80) (radius 5) (stroke (width 0.1) (type default)) (fill no) (layer "Edge.Cuts"))\n'
    # Each pair with its openings larger, and smaller, than its pads.
    for row, margin in enumerate((0.05, -0.04)):
        for i, (name, turn, side, a, b) in enumerate(PAIRS):
            ref = f"M{row}{i:02}"
            names[ref] = name
            body = "".join(pad(ref, n, p[0], p[1], p[2], p[3], side) for n, p in (("1", a), ("2", b)))
            out += footprint(ref, f"{8 + 8 * i} {8 + 7 * row} {turn}", body, f"(solder_mask_margin {margin})", side)
    # Openings that are not copper pads. Both margins here are the board's.
    aperture = lambda n, x: f'(pad "{n}" smd rect (at {x} 0) (size 1 1) (layers "F.Mask"))'
    out += footprint("A1", "8 22", aperture(1, 0) + aperture(2, 1.07), "(solder_mask_margin 0.2)")
    out += footprint("A2", "16 22", hole("0 0", 1) + pad("A2", "1", "1.17 0", "rect", "1 1"))
    out += footprint("A3", "24 22", pad("A3", "1", "0 0", "rect", "1 1"))
    out += '(via (at 24.9 22) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (tenting (front no) (back yes)) (net "V1"))\n'
    # Webs either side of the 0.13 mm black limit, with 1:1 openings.
    for ref, x, gap in (("L1", 32, 0.129), ("L2", 40, 0.131)):
        out += footprint(ref, f"{x} 22", pad(ref, "1", "0 0", "rect", "1 1") + pad(ref, "2", f"{1 + gap} 0", "rect", "1 1"), "(solder_mask_margin 0)")
    # And of the 0.10 mm one assumed for the back's colour.
    for ref, x, gap in (("L3", 48, 0.099), ("L4", 56, 0.101)):
        out += footprint(ref, f"{x} 22", pad(ref, "1", "0 0", "rect", "1 1", "", "B") + pad(ref, "2", f"{1 + gap} 0", "rect", "1 1", "", "B"), "(solder_mask_margin 0)", "B")

    # Holes. One hole twice: in alternate footprints, turned half round.
    slot = lambda ref: hole("0 0", "2 1")
    out += footprint("H1", "10 32 0", slot("H1")) + footprint("H2", "10 32 180", hole("0 0 180", "2 1"))
    out += footprint("H3", "20 32 33", hole("1.5 0 33", 1.5)) + footprint("H4", "20 32 213", hole("-1.5 0 213", 1.5))
    # The same hole plated and not, and two plated holes that cross.
    out += footprint("H5", "30 32", hole("0 0", 1, 2, "thru_hole", "1", "H5") + hole("0 0", 1))
    out += footprint("H6", "40 32", hole("0 0", 1, 2, "thru_hole", "1", "H6") + hole("0.9 0", 1, 2, "thru_hole", "1", "H6"))
    # Webs either side of 0.45 mm, and of 0.2 mm between vias.
    for ref, x, web in (("H7", 50, 0.449), ("H8", 58, 0.451)):
        out += footprint(ref, f"{x} 32", hole("0 0", 1) + hole(f"{1 + web} 0", 1))
    for x, web in ((66, 0.199), (74, 0.201)):
        for at in (x, x + 0.3 + web):
            out += f'(via (at {at:.3f} 32) (size 0.5) (drill 0.3) (layers "F.Cu" "B.Cu") (net "V2"))\n'

    # Edges: a corner, an arc in a polygon, a Bezier curve, a circle.
    out += footprint("E1", "1.8 1.8", hole("0 0", 0.6))
    out += '(gr_poly (pts (arc (start 20 45) (mid 25 40) (end 30 45)) (xy 30 50) (xy 20 50)) (stroke (width 0.1) (type solid)) (fill no) (layer "Edge.Cuts"))\n'
    out += footprint("E2", "25 39.5", hole("0 0", 0.6))
    out += '(gr_curve (pts (xy 40 50) (xy 40 40) (xy 55 40) (xy 55 50)) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))\n'
    out += '(gr_line (start 55 50) (end 40 50) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))\n'
    out += footprint("E3", "47.5 42.0", hole("0 0", 0.6))
    out += '(gr_circle (center 70 46) (end 74 46) (stroke (width 0.1) (type solid)) (fill no) (layer "Edge.Cuts"))\n'
    # Exactly 0.275 mm from the circle, and a slot 0.2 mm from it.
    out += footprint("E4", "65.225 46", hole("0 0", 1))
    out += footprint("E5", "70 41.3", hole("0 0", "3 1"))
    # A castellated pad on the edge.
    out += footprint("E6", "100 40", '(pad "1" thru_hole circle (at 0 0) (size 1.6 1.6) (drill 0.8) (property pad_prop_castellated) (layers "*.Cu" "*.Mask") (net "E6"))')

    # Silkscreen, one footprint per case.
    font = lambda size, more="": f"(effects (font (size {size}) {more}))"
    text = lambda at, f, layer="F.SilkS": f'(fp_text user "T" (at {at}) (layer "{layer}") {f})'
    box = lambda border, w, f: f'(fp_text_box "T" (start 0 0) (end 5 3) (layer "F.SilkS") {f} {border} (stroke (width {w}) (type solid)))'
    line = lambda w: f'(fp_line (start 0 0) (end 3 0) (stroke (width {w}) (type solid)) (layer "F.SilkS"))'
    cases = {
        "S01": text("0 0", font("1 1")),
        "S02": text("0 0", font("1.2 1.2", "(bold yes)")),
        "S03": text("0 0", font("1.3 0.4", "(thickness 0.15)")),
        "S04": text("0 0", font("1 1", '(face "KiCad Font") (thickness 0.08)')),
        "S05": box("(border yes)", 0.08, font("1.4 1.4", "(thickness 0.2)")),
        "S06": box("(border no)", 0.08, font("1.4 1.4", "(thickness 0.21)")),
        "S07": '(property "Value" "" (at 0 0 0) (layer "F.SilkS") (effects (font (size 0.7 0.7) (thickness 0.1))))',
        "S08": '(private_layers "F.SilkS")' + line(0.1),
        "S09": '(fp_rect (start 0 0) (end 3 2) (stroke (width 0.06) (type solid)) (fill yes) (layer "F.SilkS"))',
        "S10": '(property "Value" "V" (at 0 0 0) (layer "F.SilkS") (hide yes) (effects (font (size 0.7 0.7) (thickness 0.1))))',
        "S11": line(0.149) + text("0 2", font("0.99 1.2", "(thickness 0.149)")),
        "S12": line(0.15) + text("0 2", font("1 1.2", "(thickness 0.15)")),
    }
    for i, (ref, body) in enumerate(cases.items()):
        out += footprint(ref, f"{6 + 14 * (i % 6)} {58 + 10 * (i // 6)}", body)
    return out + ")\n", names


def unmeasured_board():
    out = HEAD
    out += '(gr_rect (start 0 0) (end 60 40) (stroke (width 0.1) (type default)) (fill no) (layer "Edge.Cuts"))\n'
    custom = lambda n, x: pad("JP1", n, f"{x} 0", "custom", "0.5 0.5", "(options (clearance outline) (anchor rect)) (primitives (gr_poly (pts (xy -0.5 -0.5) (xy 0.5 -0.5) (xy 0.5 0.5) (xy -0.5 0.5)) (width 0) (fill yes)))")
    out += footprint("JP1", "10 10", custom(1, 0) + custom(2, 1.05))
    out += footprint("U1", "20 10", '(pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu" "*.Mask") (net "U1") (padstack (mode front_inner_back) (layer "Inner" (shape circle) (size 1.5 1.5)) (layer "B.Cu" (shape rect) (size 1.8 1.8))))')
    out += footprint("R1", "30 10", pad("R1", "1", "0 0", "rect", "1 1"))
    for x in (40, 40.45):
        out += f'(via (at {x} 10) (size 0.6) (drill 0) (layers "F.Cu" "B.Cu") (net "V"))\n'
    out += '(gr_poly (pts (xy 10 20) (xy 15 20) (xy 15 25)) (stroke (width 0) (type solid)) (fill yes) (layer "F.Mask"))\n'
    out += '(dimension (type aligned) (layer "F.SilkS") (pts (xy 20 25) (xy 30 25)) (height -3) (format (prefix "") (suffix "") (units 3) (units_format 1) (precision 4)) (style (thickness 0.1) (arrow_length 1.27) (text_position_mode 0) (arrow_direction outward) (extension_height 0.58642) (extension_offset 0.5) (keep_text_aligned yes)) (gr_text "10 mm" (at 25 21) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15)))))\n'
    return out + ")\n"


# ─── Reading Gerbers ──────────────────────────────────────────────────────────


def number(expression, args):
    text = re.sub(r"\$(\d+)", lambda m: repr(args[int(m[1]) - 1]), expression)
    value = eval(compile(ast.parse(text, mode="eval"), "macro", "eval"), {"__builtins__": {}})
    return float(value)


def turned(points, degrees):
    c, s = math.cos(math.radians(degrees)), math.sin(math.radians(degrees))
    return [(x * c - y * s, x * s + y * c) for x, y in points]


def macro_parts(body, args):
    """A macro's primitives, each a polygon and a radius round it."""
    parts = []
    for primitive in body.split("*"):
        primitive = primitive.strip()
        if not primitive or primitive.startswith("0"):
            continue
        v = [number(field, args) for field in primitive.split(",")]
        assert v[1] == 1 or v[0] == 4 and v[1] == 1, primitive
        if v[0] == 1:
            centre = turned([(v[3], v[4])], v[5] if len(v) > 5 else 0)
            parts.append((centre, v[2] / 2))
        elif v[0] == 4:
            n = int(v[2])
            points = [(v[3 + 2 * i], v[4 + 2 * i]) for i in range(n)]
            parts.append((turned(points, v[5 + 2 * n]), 0.0))
        elif v[0] == 20:
            (x1, y1), (x2, y2), w = (v[3], v[4]), (v[5], v[6]), v[2] / 2
            length = math.hypot(x2 - x1, y2 - y1)
            if length:
                nx, ny = (y1 - y2) / length * w, (x2 - x1) / length * w
                points = [(x1 + nx, y1 + ny), (x2 + nx, y2 + ny), (x2 - nx, y2 - ny), (x1 - nx, y1 - ny)]
                parts.append((turned(points, v[7]), 0.0))
        elif v[0] == 21:
            w, h = v[2] / 2, v[3] / 2
            points = [(v[4] + x, v[5] + y) for x, y in ((-w, -h), (w, -h), (w, h), (-w, h))]
            parts.append((turned(points, v[6]), 0.0))
        else:
            raise ValueError(primitive)
    return parts


def aperture_parts(kind, values, macros):
    if kind == "C":
        return [([(0.0, 0.0)], values[0] / 2)]
    if kind == "R":
        w, h = values[0] / 2, values[1] / 2
        return [([(-w, -h), (w, -h), (w, h), (-w, h)], 0.0)]
    if kind == "O":
        w, h = values
        r = min(w, h) / 2
        return [([(r - w / 2, r - h / 2), (w / 2 - r, h / 2 - r)], r)]
    return macro_parts(macros[kind], values)


def gerber(path):
    """Flashes as (x, y, parts), and strokes as (x, y, pen). Board coordinates:
    Y down."""
    text = open(path).read()
    macros = {m[1]: m[2] for m in re.finditer(r"%AM([^*]+)\*(.*?)%", text, re.S)}
    macros = {name: body.replace("\n", "") for name, body in macros.items()}
    text = re.sub(r"%AM.*?%", "", text, flags=re.S)
    apertures, flashes, strokes = {}, [], []
    current = None
    region = False
    for command in re.findall(r"%([^%]*)%|([^*%]+)\*", text):
        command = (command[0] or command[1]).strip().rstrip("*")
        if m := re.fullmatch(r"ADD(\d+)([^,]+),?(.*)", command):
            apertures[int(m[1])] = (m[2], [float(v) for v in m[3].split("X") if v])
        elif command in ("G36", "G37"):
            region = command == "G36"
        elif m := re.fullmatch(r"D(\d+)", command):
            current = int(m[1])
        elif m := re.fullmatch(r"(?:G0?1)?X(-?\d+)Y(-?\d+)D0([123])", command):
            x, y = int(m[1]) / 1e6, -int(m[2]) / 1e6
            if m[3] == "3":
                parts = [([(x + px, y - py) for px, py in points], r) for points, r in aperture_parts(*apertures[current], macros)]
                flashes.append((x, y, parts))
            elif m[3] == "1" and not region:
                strokes.append((x, y, apertures[current][1][0]))
    return flashes, strokes


def segments(points):
    if len(points) < 3:
        return [(points[0], points[-1])]
    return list(zip(points, points[1:] + points[:1]))


def point_segment(p, a, b):
    dx, dy = b[0] - a[0], b[1] - a[1]
    length = dx * dx + dy * dy
    t = 0 if length == 0 else max(0, min(1, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length))
    return math.hypot(p[0] - a[0] - t * dx, p[1] - a[1] - t * dy)


def web(a, b):
    """Between shapes that do not overlap, which no pair here does."""
    best = math.inf
    for p, r in a:
        for q, s in b:
            for m, n in segments(p):
                for u, v in segments(q):
                    d = min(point_segment(m, u, v), point_segment(n, u, v), point_segment(u, m, n), point_segment(v, m, n))
                    best = min(best, d - r - s)
    return best


def oracle(path, names):
    board = pcbnew.LoadBoard(path)
    out = {"kicad": pcbnew.GetBuildVersion(), "cases": names}
    with tempfile.TemporaryDirectory() as work:
        copy = os.path.join(work, "board.kicad_pcb")
        shutil.copy(path, copy)
        shutil.copy(os.path.join(HERE, "jlcpcb_profile_kicad10.oracle.kicad_dru"), os.path.join(work, "board.kicad_dru"))
        run = lambda *args: subprocess.run([CLI, "pcb", *args, copy], check=True, capture_output=True)
        run("export", "gerbers", "--layers", "F.Mask,B.Mask,F.SilkS", "--no-protel-ext", "-o", work)
        run("drc", "--format", "json", "--severity-all", "-o", os.path.join(work, "drc.json"))
        webs = []
        for side in "FB":
            flashes, _ = gerber(os.path.join(work, f"board-{side}_Mask.gbr"))
            for i, one in enumerate(flashes):
                for two in flashes[i + 1 :]:
                    d = web(one[2], two[2])
                    if d < 0.5:
                        ends = [{"x": round(f[0], 6), "y": round(f[1], 6)} for f in (one, two)]
                        webs.append({"front": side == "F", "at": ends, "web_mm": round(d, 6)})
        out["mask_webs"] = webs
        _, strokes = gerber(os.path.join(work, "board-F_Silkscreen.gbr"))
        out["silkscreen_pens_mm"] = {}
        for fp in board.GetFootprints():
            ref, at = fp.GetReference(), fp.GetPosition()
            if ref.startswith("S"):
                left, top = pcbnew.ToMM(at.x) - 3, pcbnew.ToMM(at.y) - 3
                pens = {pen for x, y, pen in strokes if left < x < left + 12 and top < y < top + 9}
                out["silkscreen_pens_mm"][ref] = sorted(pens)
        gaps = []
        for violation in json.load(open(os.path.join(work, "drc.json")))["violations"]:
            if violation["type"] == "clearance":
                pads = [re.match(r"Pad (\S+) \[.*?\] of (\S+)", i["description"]) for i in violation["items"]]
                if all(pads):
                    actual = float(re.search(r"actual ([\d.]+) mm", violation["description"])[1])
                    gaps.append({"pads": sorted(f"{m[2]}:{m[1]}" for m in pads), "gap_mm": actual})
        out["pad_gaps"] = sorted(gaps, key=lambda g: g["pads"])
    polygons = pcbnew.SHAPE_POLY_SET()
    assert board.GetBoardPolygonOutlines(polygons, True)
    chains = [polygons.Outline(i) for i in range(polygons.OutlineCount())]
    chains += [polygons.Hole(i, h) for i in range(polygons.OutlineCount()) for h in range(polygons.HoleCount(i))]
    out["edge_webs"] = {}
    for p in board.GetPads():
        ref = p.GetParentFootprint().GetReference()
        if ref.startswith("E") and ref != "E6":
            segment = p.GetEffectiveHoleShape()
            ends = [(pcbnew.ToMM(e.x), pcbnew.ToMM(e.y)) for e in (segment.GetSeg().A, segment.GetSeg().B)]
            rings = [[(pcbnew.ToMM(c.CPoint(i).x), pcbnew.ToMM(c.CPoint(i).y)) for i in range(c.PointCount())] for c in chains]
            out["edge_webs"][ref] = round(min(web([(ends, segment.GetWidth() / 2e6)], [(ring, 0.0)]) for ring in rings), 6)
    return out


def main():
    text, names = shapes_board()
    for name, content in (("shapes", text), ("unmeasured", unmeasured_board())):
        path = os.path.join(HERE, f"jlcpcb_profile_{name}_kicad10.kicad_pcb")
        with tempfile.TemporaryDirectory() as work:
            draft = os.path.join(work, "draft.kicad_pcb")
            open(draft, "w").write(content)
            pcbnew.SaveBoard(path, pcbnew.LoadBoard(draft))
            for extra in (".kicad_pro", ".kicad_prl"):
                sibling = path.replace(".kicad_pcb", extra)
                if os.path.exists(sibling):
                    os.remove(sibling)
        if name == "shapes":
            with open(os.path.join(HERE, "jlcpcb_profile_shapes_kicad10.oracle.json"), "w") as out:
                json.dump(oracle(path, names), out, indent=1, sort_keys=True)
                out.write("\n")


main()
