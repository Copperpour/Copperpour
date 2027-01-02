"""Write reference_planes_kicad10.* and reference_planes_stale_kicad10.kicad_pcb.

See reference_planes_kicad10.README.md. Run with the Python and the kicad-cli of
one KiCad 10. A rerun differs only in the UUIDs KiCad gives the footprints' own fields.

Usage: python3 reference_planes_kicad10.generate.py OUTDIR
"""
import json
import pathlib
import subprocess
import sys

import pcbnew

count = 0


def U():
    global count
    count += 1
    return f'6b000000-0000-4000-8000-{count:012d}'


def seg(x1, y1, x2, y2, layer, net, w=0.2):
    return (f'(segment (start {x1} {y1}) (end {x2} {y2}) (width {w}) (layer "{layer}") '
            f'(net "{net}") (uuid "{U()}"))\n')


def via(x, y, net, extra=''):
    return (f'(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") {extra} '
            f'(net "{net}") (uuid "{U()}"))\n')


def polygon(x1, y1, x2, y2):
    return f'(polygon (pts (xy {x1} {y1}) (xy {x2} {y1}) (xy {x2} {y2}) (xy {x1} {y2})))'


def pour(net, layer, name, *box, extra=''):
    return (f'(zone (net "{net}") (layer "{layer}") (uuid "{U()}") (name "{name}") (hatch edge 0.5) {extra} '
            f'(connect_pads (clearance 0.3)) (min_thickness 0.25) '
            f'(fill (thermal_gap 0.5) (thermal_bridge_width 0.5) (island_removal_mode 1)) '
            f'{polygon(*box)})\n')


def void(name, *box):
    return (f'(zone (layer "In1.Cu") (uuid "{U()}") (name "{name}") (hatch edge 0.5) '
            f'(connect_pads (clearance 0)) (min_thickness 0.25) '
            f'(keepout (tracks allowed) (vias allowed) (pads allowed) (copperpour not_allowed) '
            f'(footprints allowed)) (fill (thermal_gap 0.5) (thermal_bridge_width 0.5)) '
            f'{polygon(*box)})\n')


def header(ref, x, y, nets, pad_extra='', extra='', pad='circle', size='1.7 1.7', drill='1'):
    text = (f'(footprint "Test:{ref}" (layer "F.Cu") (uuid "{U()}") (at {x} {y}) '
            f'(property "Reference" "{ref}" (at 0 -3 0) (layer "F.SilkS") (uuid "{U()}") '
            f'(effects (font (size 1 1) (thickness 0.15)))) '
            f'(property "Value" "pads" (at 0 5 0) (layer "F.Fab") (uuid "{U()}") '
            f'(effects (font (size 1 1) (thickness 0.15))))\n')
    for index, net in enumerate(nets):
        text += (f'(pad "{index + 1}" thru_hole {pad} (at 0 {2 * index}) (size {size}) (drill {drill}) '
                 f'(layers "*.Cu" "*.Mask") {pad_extra} (net "{net}") (uuid "{U()}"))\n')
    return text + extra + ')\n'


BARE = '(remove_unused_layers yes) (keep_end_layers yes) (zone_layer_connections)'
STROKE = ('(options (clearance outline) (anchor circle)) '
          '(primitives (gr_line (start 0 0) (end 2 0) (width 0.5)))')
COPPER = ['F.Cu', 'In1.Cu', 'In2.Cu', 'In3.Cu', 'In4.Cu', 'B.Cu']
DIELECTRIC = [('prepreg', 0.1), ('core', 0.5), ('prepreg', 0.12), ('core', 0.5), ('prepreg', 0.1)]
TEARDROPS = ('(teardrops (best_length_ratio 0.5) (max_length 1) (best_width_ratio 1) (max_width 2) '
             '(curved_edges no) (filter_ratio 0.9) (enabled yes) (allow_two_segments yes) '
             '(prefer_zone_connections yes))')


def board():
    text = '''(kicad_pcb (version 20260206) (generator "pcbnew") (generator_version "10.0")
(general (thickness 1.53) (legacy_teardrops no)) (paper "A4")
(layers (0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" signal) (8 "In3.Cu" power)
(10 "In4.Cu" power) (2 "B.Cu" signal) (5 "F.SilkS" user "F.Silkscreen")
(7 "B.SilkS" user "B.Silkscreen") (1 "F.Mask" user) (3 "B.Mask" user) (25 "Edge.Cuts" user)
(31 "F.CrtYd" user "F.Courtyard") (29 "B.CrtYd" user "B.Courtyard") (35 "F.Fab" user)
(33 "B.Fab" user))
(setup (stackup
'''
    for index, layer in enumerate(COPPER):
        text += f'(layer "{layer}" (type "copper") (thickness 0.035))\n'
        if index < len(DIELECTRIC):
            kind, thickness = DIELECTRIC[index]
            text += (f'(layer "dielectric {index + 1}" (type "{kind}") (thickness {thickness}) '
                     f'(material "FR4") (epsilon_r 4.5) (loss_tangent 0.02))\n')
    text += '(copper_finish "None") (dielectric_constraints no)) (pad_to_mask_clearance 0))\n'
    text += (f'(gr_rect (start 100 50) (end 160 90) (stroke (width 0.05) (type default)) '
             f'(fill no) (layer "Edge.Cuts") (uuid "{U()}"))\n')

    text += pour('GND', 'In1.Cu', 'left', 101, 51, 129.5, 89)
    text += pour('GND', 'In1.Cu', 'right', 130.5, 51, 159, 89)
    text += pour('GND', 'In3.Cu', 'plane', 101, 51, 159, 89)
    text += pour('+3V3', 'In4.Cu', 'power', 101, 51, 159, 89)
    text += header('J1', 105, 66, ['/USB_P', '/USB_N'])
    text += header('J2', 155, 56, ['GND', '+3V3'])
    for x, y in [(103, 53), (157, 53), (103, 87)]:
        text += via(x, y, 'GND')

    text += seg(110, 60, 150, 60, 'F.Cu', '/CLK')

    text += seg(105, 66, 115, 66, 'F.Cu', '/USB_P')
    text += via(115, 66, '/USB_P')
    text += seg(115, 66, 125, 66, 'In2.Cu', '/USB_P')
    text += seg(105, 68, 115.6, 68, 'F.Cu', '/USB_N')
    text += seg(115.6, 68, 117, 66.6, 'F.Cu', '/USB_N')
    text += via(117, 66.6, '/USB_N')
    text += seg(117, 66.6, 118.4, 68, 'In2.Cu', '/USB_N')
    text += seg(118.4, 68, 125, 68, 'In2.Cu', '/USB_N')

    for x, net in [(124, '/LANE_P'), (124.9, '/LANE_N')]:
        text += via(x, 76, net) + seg(x, 76, x + 2, 78, 'F.Cu', net)

    text += void('wide', 108, 78, 112, 82)
    text += via(110, 80, '/WIDE')
    text += seg(110, 80, 120, 80, 'F.Cu', '/WIDE')

    text += void('slot', 105.2, 72, 106.8, 76)
    text += via(106, 74, '/SLOT') + seg(106, 74, 112, 74, 'F.Cu', '/SLOT')

    text += void('at_via', 115.45, 72, 116.55, 76) + void('at_pad', 121, 72, 123, 76)
    text += via(116, 74, '/BARE', BARE) + seg(116, 74, 122, 74, 'F.Cu', '/BARE')
    text += header('J3', 122, 74, ['/BARE'], BARE)

    text += header('FP1', 130, 73, [], extra=pour('GND', 'In1.Cu', 'patch', 128.5, 71.5, 131.5, 74.5,
                                                extra='(priority 1)'))
    text += seg(126, 73, 134, 73, 'F.Cu', '/BRIDGE')

    text += void('under_arc', 144, 75, 146, 79)
    text += (f'(arc (start 138 84) (mid 145 77) (end 152 84) (width 0.2) (layer "F.Cu") '
             f'(net "/ARC") (uuid "{U()}"))\n')

    text += seg(120, 56, 140, 56, 'In2.Cu', '/STRIP')

    text += void('ring_top', 133, 62, 141, 64) + void('ring_bottom', 133, 68, 141, 70)
    text += void('ring_left', 133, 62, 135, 70) + void('ring_right', 139, 62, 141, 70)
    text += seg(132, 66, 142, 66, 'F.Cu', '/PATCH')

    text += seg(110, 86, 120, 86, 'B.Cu', '/BACK')

    text += (f'(gr_line (start 145 54) (end 150 54) (stroke (width 0.2) (type solid)) (layer "F.Cu") '
             f'(net "+3V3") (uuid "{U()}"))\n')

    text += seg(110, 54, 120, 54, 'In4.Cu', '/AUX')
    text += via(157, 87, 'GND', TEARDROPS) + seg(157, 87, 150, 87, 'B.Cu', 'GND')

    text += seg(142, 72, 150, 72, 'F.Cu', '/GRAZE')

    text += void('at_stroke', 104.1, 84, 108.9, 88) + seg(102, 86, 106.5, 86, 'F.Cu', '/ODD')
    text += header('J4', 106.5, 86, ['/ODD'], STROKE, pad='custom')
    text += void('at_slot', 122.3, 83.7, 125.7, 88.3) + seg(119, 86, 124, 86, 'F.Cu', '/LONG')
    text += header('J5', 124, 86, ['/LONG'], pad='oval', size='1.6 3.6', drill='oval 1 3')
    return text


def project(path):
    """KiCad's own project file, with one class by regular expression and one
    by assignment."""
    clearance = {'USB': 0.35, 'Clock': 0.2}
    path.write_text(json.dumps({'net_settings': {
        'classes': [{'name': 'Default', 'clearance': 0.2}] + [
            {'name': name, 'clearance': value, 'priority': index}
            for index, (name, value) in enumerate(clearance.items())],
        'netclass_patterns': [{'pattern': '/USB_[PN]', 'netclass': 'USB'}],
        'netclass_assignments': {'/CLK': ['Clock']},
    }}))
    settings = pcbnew.GetSettingsManager()
    settings.LoadProject(str(path))
    settings.SaveProject()


def kicad_cli(*arguments):
    subprocess.run(['kicad-cli', 'pcb', *map(str, arguments)], check=True)


def refill(path):
    kicad_cli('drc', '--refill-zones', '--save-board', '--severity-all', '--format', 'json',
              '--output', path.with_suffix('.drc.json'), path)


def fill_footprint_zones(path):
    """Fill the zones inside footprints, which "fill all zones" leaves alone."""
    board = pcbnew.LoadBoard(str(path))
    zones = pcbnew.ZONES()
    for footprint in board.Footprints():
        for zone in footprint.Zones():
            zones.append(zone)
    assert pcbnew.ZONE_FILLER(board).Fill(zones)
    assert pcbnew.SaveBoard(str(path), board, True)


out = pathlib.Path(sys.argv[1]).resolve()
full = out / 'reference_planes_kicad10.kicad_pcb'
stale = out / 'reference_planes_stale_kicad10.kicad_pcb'
project(full.with_suffix('.kicad_pro'))
project(stale.with_suffix('.kicad_pro'))

base = board()
late = via(145, 72.65, '/SLOW') + seg(145, 72.65, 150, 72.65, 'B.Cu', '/SLOW')
full.write_text(base + late + ')\n')
kicad_cli('upgrade', '--force', full)
fill_footprint_zones(full)
refill(full)

# The same board filled before the last via and its track are there, which KiCad
# then saves as they are.
stale.write_text(base + ')\n')
kicad_cli('upgrade', '--force', stale)
fill_footprint_zones(stale)
refill(stale)
filled = stale.read_text()
stale.write_text(filled[:filled.rindex(')')] + late + ')\n')
kicad_cli('upgrade', '--force', stale)
