"""Write the source of edge_stitching_kicad10.kicad_pcb (see its README).

KiCad's pcbnew then loads it and saves the committed file.

Usage: python3 edge_stitching_kicad10.generate.py OUT.kicad_pcb [--bare]
  --bare  the outline, the cut-out and one GND via in the middle only
"""
import sys
import uuid

U = lambda: str(uuid.uuid4())


def edge_line(x1, y1, x2, y2):
    return (f'\t(gr_line (start {x1} {y1}) (end {x2} {y2}) (stroke (width 0.05) (type default)) '
            f'(layer "Edge.Cuts") (uuid "{U()}"))\n')


def edge_arc(sx, sy, mx, my, ex, ey):
    return (f'\t(gr_arc (start {sx} {sy}) (mid {mx} {my}) (end {ex} {ey}) '
            f'(stroke (width 0.05) (type default)) (layer "Edge.Cuts") (uuid "{U()}"))\n')


def seg(x1, y1, x2, y2, layer, net, w=0.25):
    return (f'\t(segment (start {x1} {y1}) (end {x2} {y2}) (width {w}) (layer "{layer}") '
            f'(net "{net}") (uuid "{U()}"))\n')


def via(x, y, net, layers=('F.Cu', 'B.Cu'), kind=''):
    lay = ' '.join(f'"{l}"' for l in layers)
    k = f' {kind}' if kind else ''
    return (f'\t(via{k} (at {x} {y}) (size 0.6) (drill 0.3) (layers {lay}) (net "{net}") '
            f'(uuid "{U()}"))\n')


def footprint(ref, x, y, pads):
    s = f'''\t(footprint "Fence:{ref}" (layer "F.Cu") (uuid "{U()}") (at {x} {y})
\t\t(property "Reference" "{ref}" (at 0 -3 0) (layer "F.SilkS") (hide yes) (uuid "{U()}") (effects (font (size 1 1) (thickness 0.15))))
\t\t(property "Value" "pads" (at 0 3 0) (layer "F.Fab") (hide yes) (uuid "{U()}") (effects (font (size 1 1) (thickness 0.15))))
'''
    for num, kind, lx, ly, w, h, net in pads:
        if kind == 'smd':
            s += (f'\t\t(pad "{num}" smd rect (at {lx} {ly}) (size {w} {h}) '
                  f'(layers "F.Cu" "F.Paste" "F.Mask") (net "{net}") (uuid "{U()}"))\n')
        else:
            s += (f'\t\t(pad "{num}" thru_hole circle (at {lx} {ly}) (size {w} {h}) (drill 1) '
                  f'(layers "*.Cu" "*.Mask") (net "{net}") (uuid "{U()}"))\n')
    return s + '\t)\n'


def keepout(x1, y1, x2, y2, name):
    return f'''\t(zone (layers "F.Cu" "In1.Cu" "In2.Cu" "B.Cu") (uuid "{U()}") (name "{name}") (hatch edge 0.5)
\t\t(connect_pads (clearance 0)) (min_thickness 0.25)
\t\t(keepout (tracks allowed) (vias not_allowed) (pads allowed) (copperpour allowed) (footprints allowed))
\t\t(placement (enabled no) (sheetname ""))
\t\t(fill (thermal_gap 0.5) (thermal_bridge_width 0.5))
\t\t(polygon (pts (xy {x1} {y1}) (xy {x2} {y1}) (xy {x2} {y2}) (xy {x1} {y2})))
\t)
'''


# The outline: 60 x 40 mm from (100, 50) to (160, 90), corners rounded by 3 mm,
# a 10 x 6 mm notch in the bottom edge.
R = 3
S = R * (1 - 0.5 ** 0.5)  # an arc's mid point inset from the corner
outline = (
    edge_line(103, 50, 157, 50)
    + edge_arc(157, 50, 160 - S, 50 + S, 160, 53)
    + edge_line(160, 53, 160, 87)
    + edge_arc(160, 87, 160 - S, 90 - S, 157, 90)
    + edge_line(157, 90, 135, 90)
    + edge_line(135, 90, 135, 84)
    + edge_line(135, 84, 125, 84)
    + edge_line(125, 84, 125, 90)
    + edge_line(125, 90, 103, 90)
    + edge_arc(103, 90, 100 + S, 90 - S, 100, 87)
    + edge_line(100, 87, 100, 53)
    + edge_arc(100, 53, 100 + S, 50 + S, 103, 50)
)
# A slot cut out of the board across the left edge's path.
cutout = (f'\t(gr_rect (start 100.4 66) (end 101.4 74) (stroke (width 0.05) (type default)) '
          f'(fill no) (layer "Edge.Cuts") (uuid "{U()}"))\n')

# One GND via in the middle, far from the path.
items = via(130.0, 70.0, 'GND')
if '--bare' not in sys.argv:
    # Obstacles on the path's positions for spacing_mm 5 (README, "What is on it").
    items += footprint('J1', 118.09, 51.9, [('1', 'thru', 0, 0, 1.7, 1.7, 'GND')])
    items += footprint('J2', 138.196, 51.3, [('1', 'smd', 0, 0, 1.0, 1.0, 'VCC')])
    items += footprint('J3', 158.5, 65.943, [('1', 'smd', 0, 0, 1.0, 8.0, 'VCC')])
    items += seg(148.25, 60.0, 148.25, 50.7, 'F.Cu', 'SIG')
    items += via(103.0, 50.81, 'GND')
    items += via(159.19, 81.0, 'GND')
    items += via(128.14, 50.81, 'GND', layers=('F.Cu', 'In1.Cu'), kind='blind')
    items += keepout(108, 84, 122, 92, 'no_vias')

out = f'''(kicad_pcb
\t(version 20260206)
\t(generator "pcbnew")
\t(generator_version "10.0")
\t(general (thickness 1.6) (legacy_teardrops no))
\t(paper "A4")
\t(layers
\t\t(0 "F.Cu" signal)
\t\t(4 "In1.Cu" signal)
\t\t(6 "In2.Cu" signal)
\t\t(2 "B.Cu" signal)
\t\t(13 "F.Paste" user)
\t\t(15 "B.Paste" user)
\t\t(5 "F.SilkS" user "F.Silkscreen")
\t\t(7 "B.SilkS" user "B.Silkscreen")
\t\t(1 "F.Mask" user)
\t\t(3 "B.Mask" user)
\t\t(25 "Edge.Cuts" user)
\t\t(27 "Margin" user)
\t\t(31 "F.CrtYd" user "F.Courtyard")
\t\t(29 "B.CrtYd" user "B.Courtyard")
\t\t(35 "F.Fab" user)
\t\t(33 "B.Fab" user)
\t)
\t(setup (pad_to_mask_clearance 0))
{items}{outline}{cutout})
'''
open(sys.argv[1], 'w', newline='\n').write(out)
