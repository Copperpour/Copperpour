"""Write the source of edge_stitching_two_lobes_kicad10.kicad_pcb (see its README).

KiCad's pcbnew then loads it and saves the committed file.

Usage: python3 edge_stitching_two_lobes_kicad10.generate.py OUT.kicad_pcb [--bare]
  --bare  the outline and one GND via in the middle of the large lobe only
"""
import sys
import uuid

U = lambda: str(uuid.uuid4())


def edge_line(x1, y1, x2, y2):
    return (f'\t(gr_line (start {x1} {y1}) (end {x2} {y2}) (stroke (width 0.05) (type default)) '
            f'(layer "Edge.Cuts") (uuid "{U()}"))\n')


def via(x, y, net):
    return (f'\t(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "{net}") '
            f'(uuid "{U()}"))\n')


# Two lobes joined by a neck narrower than twice the default inset (0.81 mm):
# the large lobe 100..140 x 50..80, the neck 140..142 x 63.5..65 (1.5 mm wide),
# the small lobe 142..145.5 x 62.75..65.75.
corners = [
    (100, 50), (140, 50), (140, 63.5), (142, 63.5), (142, 62.75), (145.5, 62.75),
    (145.5, 65.75), (142, 65.75), (142, 65), (140, 65), (140, 80), (100, 80),
]
outline = ''.join(
    edge_line(*corners[i], *corners[(i + 1) % len(corners)]) for i in range(len(corners))
)

# One GND via in the middle of the large lobe, far from the path.
items = via(120.0, 65.0, 'GND')
if '--bare' not in sys.argv:
    # Placed from the tool's answer on the --bare board (README, "What is on it"):
    # one in the small lobe, 0.22 mm from its loop and 3.0 mm from the large
    # lobe's; one on the large lobe's top edge between positions 3 and 4.
    items += via(142.7, 64.25, 'GND')
    items += via(118.0, 50.81, 'GND')

out = f'''(kicad_pcb
\t(version 20260206)
\t(generator "pcbnew")
\t(generator_version "10.0")
\t(general (thickness 1.6) (legacy_teardrops no))
\t(paper "A4")
\t(layers
\t\t(0 "F.Cu" signal)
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
{items}{outline})
'''
open(sys.argv[1], 'w', newline='\n').write(out)
