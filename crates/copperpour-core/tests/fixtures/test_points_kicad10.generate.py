"""Write test_points_kicad10.kicad_pcb and test_points_kicad10.d356.

See test_points_kicad10.README.md. Run with the Python and the kicad-cli of one KiCad 10.

Usage: python3 test_points_kicad10.generate.py OUTDIR
"""
import pathlib
import subprocess
import sys

count = 0


def U():
    global count
    count += 1
    return f'6c000000-0000-4000-8000-{count:012d}'


def prop(name, value, layer, y=0, hide=False):
    return (f'(property "{name}" "{value}" (at 0 {y} 0) (layer "{layer}") '
            f'{"(hide yes)" if hide else ""} (uuid "{U()}") '
            f'(effects (font (size 1 1) (thickness 0.15))))\n')


def pad(number, x, net='', function='', kind='', hole=False, mask=True, side='F', extra=''):
    # As KiCad 10's netlist has a pin: its name, then the number of its pad.
    shape = 'thru_hole circle' if hole else 'smd roundrect'
    size = '(size 1.7 1.7) (drill 1)' if hole else '(size 1 1) (roundrect_rratio 0.25)'
    copper = '"*.Cu"' if hole else f'"{side}.Cu"'
    opening = ('"*.Mask"' if hole else f'"{side}.Mask"') if mask else ''
    return (f'(pad "{number}" {shape} (at {x} 0) {size} {extra} (layers {copper} {opening}) '
            + (f'(net "{net}") ' if net else '')
            + (f'(pinfunction "{function}_{number}") ' if function else '')
            + (f'(pintype "{kind}") ' if kind else '')
            + f'(uuid "{U()}"))\n')


def footprint(library_id, reference, value, x, y, pads, side='F', fields=''):
    return (f'(footprint "{library_id}" (layer "{side}.Cu") (uuid "{U()}") (at {x} {y})\n'
            + prop('Reference', reference, f'{side}.SilkS', -2)
            + prop('Value', value, f'{side}.Fab', 2) + fields + ''.join(pads) + ')\n')


def test_point(reference, x, y, net, side='F', hole=False, mask=True):
    name = 'TestPoint_THTPad_D1.7mm_Drill1.0mm' if hole else 'TestPoint_Pad_1.0x1.0mm'
    return footprint(f'TestPoint:{name}', reference, 'TestPoint', x, y,
                     [pad('1', 0, net, '1', 'passive', hole, mask, side)], side)


MCU = [
    ('+3V3', '', 'power_in'),
    ('Net-(U1-VBAT)', 'VBAT', 'power_in'),
    ('GND', 'VSS', 'power_in'),
    ('/BTN', '~{RESET}', 'input'),
    ('/SWD.SWDIO', 'PA13', 'bidirectional'),
    ('/SWD.SWCLK', 'PA14', 'bidirectional'),
    ('/LED', 'PA5', 'bidirectional'),
    ('/D3', '~{HOLD}/~{RESET}/IO3', 'bidirectional'),
    ('unconnected-(U1-TDO-Pad9)', 'TDO', 'output+no_connect'),
    ('/SWO', 'PB3', 'bidirectional'),
]


def board():
    text = '''(kicad_pcb (version 20260206) (generator "pcbnew") (generator_version "10.0")
(general (thickness 1.6) (legacy_teardrops no)) (paper "A4")
(layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal)
(5 "F.SilkS" user "F.Silkscreen") (7 "B.SilkS" user "B.Silkscreen") (1 "F.Mask" user)
(3 "B.Mask" user) (25 "Edge.Cuts" user) (35 "F.Fab" user) (33 "B.Fab" user))
(setup (pad_to_mask_clearance 0))
'''
    text += (f'(gr_rect (start 100 50) (end 140 80) (stroke (width 0.05) (type default)) '
             f'(fill no) (layer "Edge.Cuts") (uuid "{U()}"))\n')
    text += footprint('Test:MCU', 'U1', 'MCU', 110, 60, [
        pad(index + 1, 2 * index, net, function, kind)
        for index, (net, function, kind) in enumerate(MCU)])
    text += test_point('TP1', 104, 66, '+3V3')
    text += test_point('TP2', 110, 66, '/BTN', side='B')
    text += test_point('TP3', 116, 66, '/SWD.SWDIO', hole=True)
    text += test_point('TP4', 122, 66, '/SWO', mask=False)
    text += test_point('TP5', 128, 66, '')
    text += footprint('Connector_PinHeader_2.54mm:PinHeader_1x02_P2.54mm_Vertical', 'J1',
                      'Debug', 104, 74, [
                          pad('1', 0, '/SWD.SWCLK', 'Pin_1', 'passive', hole=True),
                          pad('2', 2.54, 'GND', 'Pin_2', 'passive', hole=True)])
    text += footprint('Test:Supply', 'J2', 'Supply', 114, 74, [
        pad('1', 0, 'VBUS', 'Pin_1', 'passive', extra='(property pad_prop_testpoint)'),
        pad('1', 0, 'VBUS', 'Pin_1', 'passive', side='B',
            extra='(property pad_prop_testpoint)'),
        pad('2', 2, 'GND', 'Pin_2', 'passive')])
    text += footprint('Test:Land', 'J3', 'Land', 134, 74, [
        pad('1', 0, extra='(property pad_prop_testpoint)')])
    text += footprint('Test:Land', 'X1', 'Land', 124, 74, [
        pad('1', 0, '/LED', '1', 'passive', side='B')], side='B',
        fields=prop('Use', 'Probe here', 'B.Fab', hide=True))
    return text + ')\n'


def kicad_cli(*arguments):
    subprocess.run(['kicad-cli', 'pcb', *map(str, arguments)], check=True)


path = pathlib.Path(sys.argv[1]).resolve() / 'test_points_kicad10.kicad_pcb'
path.write_text(board())
kicad_cli('upgrade', '--force', path)
kicad_cli('export', 'ipcd356', '--output', path.with_suffix('.d356'), path)
