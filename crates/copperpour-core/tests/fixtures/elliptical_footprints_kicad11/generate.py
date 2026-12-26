"""Write the sources of the footprints in this directory (see README.md).

Usage: python3 generate.py KICAD10_FOOTPRINT OUT_DIR

KICAD10_FOOTPRINT is ../model-3d/outlines.pretty/rectangle-fab.kicad_mod: all
but its two rectangles is reused. KiCad 11's `kicad-cli fp upgrade` then
rewrites each source, and only that is committed.
"""

import pathlib
import sys

source = pathlib.Path(sys.argv[1]).read_text()
out = pathlib.Path(sys.argv[2])
STROKE = "(stroke (width 0.05) (type solid))"
BODY = f'(fp_rect (start -2 -1) (end 2 1) {STROKE} (fill no) (layer "F.Fab"))'


def ellipse(major, minor, layer, arc=None):
    tag, angles, fill = "fp_ellipse", "", "(fill no)"
    if arc:
        tag, fill = "fp_ellipse_arc", ""
        angles = f"(start_angle {arc[0]}) (end_angle {arc[1]})"
    return (f"({tag} (center 0 0) (major_radius {major}) (minor_radius {minor}) "
            f'(rotation_angle 0) {angles} {STROKE} {fill} (layer "{layer}"))')


def write(name, *items):
    head = source.split("\t(fp_rect", 1)[0].replace("rectangle-fab", name)
    (out / f"{name}.kicad_mod").write_text(
        head + "\n".join(items) + "\n\t(embedded_fonts no)\n)\n")


write("ellipse", ellipse(3, 1.5, "F.CrtYd"), BODY, ellipse(4, 2, "F.Fab"))
write("ellipse_arcs",
      ellipse(3, 1.5, "B.CrtYd", (0, 180)), ellipse(3, 1.5, "B.CrtYd", (180, 360)),
      BODY, ellipse(4, 2, "F.Fab", (0, 180)))
