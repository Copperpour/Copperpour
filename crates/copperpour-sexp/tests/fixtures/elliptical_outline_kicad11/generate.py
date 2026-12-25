"""Write the sources of the boards in this directory (see README.md).

Usage: python3 generate.py KICAD10_BOARD OUT_DIR

KICAD10_BOARD is ../../../../copperpour-core/tests/fixtures/
edge_stitching_two_lobes_kicad10.kicad_pcb: its header is reused. KiCad 11's
`kicad-cli pcb upgrade --force` then rewrites each source, and only that is
committed.
"""

import pathlib
import sys
import uuid

header = pathlib.Path(sys.argv[1]).read_text().split("\t(gr_line", 1)[0]
out = pathlib.Path(sys.argv[2])
STROKE = "(stroke (width 0.05) (type solid))"


class Board:
    def __init__(self, name):
        self.name, self.items, self.count = name, [], 0

    def uid(self):
        self.count += 1
        return f'(uuid "{uuid.uuid5(uuid.NAMESPACE_URL, f"{self.name}/{self.count}")}")'

    def line(self, a, b, prefix="gr", layer="Edge.Cuts"):
        return (f"({prefix}_line (start {a[0]} {a[1]}) (end {b[0]} {b[1]}) {STROKE} "
                f'(layer "{layer}") {self.uid()})')

    def ellipse(self, c, major, minor, rot, arc=None, prefix="gr", layer="Edge.Cuts"):
        tag, angles, fill = f"{prefix}_ellipse", "", "(fill no)"
        if arc:
            tag, fill = tag + "_arc", ""
            angles = f"(start_angle {arc[0]}) (end_angle {arc[1]})"
        return (f"({tag} (center {c[0]} {c[1]}) (major_radius {major}) (minor_radius {minor}) "
                f'(rotation_angle {rot}) {angles} {STROKE} {fill} (layer "{layer}") {self.uid()})')

    def footprint(self, ref, at, items, side="F"):
        return (f'(footprint "Fixture:{ref}" (layer "{side}.Cu") {self.uid()} (at {at[0]} {at[1]} {at[2]}) '
                f'(property "Reference" "{ref}" (at 0 0 0) (layer "{side}.Fab") {self.uid()} '
                f'(effects (font (size 1 1) (thickness 0.15)))) (attr smd) {" ".join(items)})')

    def pad(self, x, y):
        return (f'(pad "1" smd rect (at {x} {y}) (size 1 1) (layers "F.Cu" "F.Mask") '
                f'(net "GND") {self.uid()})')

    def via(self, x, y):
        return (f'(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") '
                f'(net "GND") {self.uid()})')

    def write(self, *items):
        (out / f"{self.name}.kicad_pcb").write_text(header + "\n".join(items) + "\n)\n")


# One turned ellipse for the outline, an elliptical cut-out in it.
b = Board("ellipse")
b.write(
    b.ellipse((100, 80), 40, 25, 30),
    b.ellipse((110, 80), 4, 2, 100),
    b.via(95, 80),
    b.footprint("R1", (100, 70, 0), [b.pad(0, 0)]),
)

# Two lines joined by half ellipses, one of them turned, and arcs off the
# outline whose angles start below 0, wrap past 360 and span a full turn.
b = Board("ellipse_arcs")
b.write(
    b.line((80, 60), (120, 60)),
    b.line((120, 100), (80, 100)),
    b.ellipse((120, 80), 20, 15, 90, (180, 360)),
    b.ellipse((80, 80), 25, 20, 0, (90, 270)),
    b.ellipse((100, 80), 12, 5, 25, (-50, 80), layer="F.SilkS"),
    b.ellipse((100, 80), 9, 4, 140, (200, 20), layer="F.SilkS"),
    b.ellipse((100, 80), 3, 2, 10, (30, 390), layer="F.SilkS"),
    b.via(90, 80),
    b.footprint("R1", (100, 70, 0), [b.pad(0, 0)]),
)

# The outline drawn by a footprint turned 30 degrees: a line and half an
# ellipse. Another footprint's elliptical slot is a cut-out, its pad outside
# it, and a third has an elliptical courtyard.
b = Board("footprint_ellipses")
b.write(
    b.footprint("MECH1", (100, 80, 30), [
        b.line((-30, 0), (30, 0), "fp"),
        b.ellipse((0, 0), 30, 20, 0, (0, 180), "fp"),
    ]),
    b.footprint("SLOT1", (105, 90, 45), [
        b.pad(4, 0),
        b.ellipse((0, 0), 2, 1, 20, None, "fp"),
    ]),
    b.footprint("U1", (92, 92, 60), [
        b.pad(0, 0),
        b.ellipse((0, 0), 3, 1.5, 15, None, "fp", "F.CrtYd"),
    ]),
)
