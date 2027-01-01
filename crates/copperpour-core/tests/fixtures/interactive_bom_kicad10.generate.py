"""Write interactive_bom_kicad10.kicad_pcb.

See interactive_bom_kicad10.README.md. Run with the Python and the kicad-cli of one KiCad 10.

Usage: python3 interactive_bom_kicad10.generate.py OUTDIR
"""
import pathlib
import subprocess
import sys

count = 0


def U():
    global count
    count += 1
    return f'6d000000-0000-4000-8000-{count:012d}'


def prop(name, value, layer, y=0, hide=False):
    mirror = '(justify mirror)' if layer.startswith('B.') else ''
    return (f'(property "{name}" "{value}" (at 0 {y} 0) (layer "{layer}") '
            f'{"(hide yes)" if hide else ""} (uuid "{U()}") '
            f'(effects (font (size 1 1) (thickness 0.15)) {mirror}))\n')


def pad(number, x, side, hole=False):
    if hole:
        return (f'(pad "{number}" thru_hole circle (at {x} 0) (size 1.7 1.7) (drill 1) '
                f'(layers "*.Cu" "*.Mask") (uuid "{U()}"))\n')
    return (f'(pad "{number}" smd rect (at {x} 0) (size 1 1) '
            f'(layers "{side}.Cu" "{side}.Mask") (uuid "{U()}"))\n')


def footprint(name, reference, value, at, side='F', mpn='', attr='smd', hole=False,
              courtyard=True):
    text = (f'(footprint "Test:{name}" (layer "{side}.Cu") (uuid "{U()}") (at {at})\n'
            + prop('Reference', reference, f'{side}.SilkS', -2)
            + prop('Value', value, f'{side}.Fab', 2))
    if mpn:
        text += prop('MPN', mpn, f'{side}.Fab', hide=True)
    if courtyard:
        text += (f'(fp_rect (start -2 -1) (end 2 1) (stroke (width 0.05) (type solid)) '
                 f'(fill no) (layer "{side}.CrtYd") (uuid "{U()}"))\n')
    return (text + f'(attr {attr})\n' + pad('1', -1.27, side, hole) + pad('2', 1.27, side, hole)
            + ')\n')


def board():
    text = '''(kicad_pcb (version 20260206) (generator "pcbnew") (generator_version "10.0")
(general (thickness 1.6) (legacy_teardrops no)) (paper "A4")
(title_block (title "Lamp <driver> & sensor") (rev "B"))
(layers (0 "F.Cu" signal) (2 "B.Cu" signal) (5 "F.SilkS" user "Top/silk")
(7 "B.SilkS" user "B.Silkscreen") (1 "F.Mask" user) (3 "B.Mask" user) (25 "Edge.Cuts" user)
(31 "F.CrtYd" user "F.Courtyard") (29 "B.CrtYd" user "B.Courtyard") (35 "F.Fab" user)
(33 "B.Fab" user))
(setup (pad_to_mask_clearance 0))
'''
    text += (f'(gr_rect (start 100 50) (end 140 80) (stroke (width 0.05) (type default)) '
             f'(fill no) (layer "Edge.Cuts") (uuid "{U()}"))\n')
    text += footprint('R', 'R10', '10k', '106 58', mpn='RES-10K')
    text += footprint('R', 'R2', '10k', '114 58', mpn='RES-10K')
    text += footprint('R', 'R3', '10k', '122 58 30', side='B', mpn='RES-10K')
    text += footprint('R', 'R4', '10k', '130 58', mpn='RES-10K', attr='smd dnp')
    text += footprint('C', 'C1', '</td><script>alert(1)</script>', '106 68', courtyard=False)
    text += footprint('J', 'J1', 'Power', '116 68 90', attr='through_hole', hole=True)
    text += footprint('H', 'H1', 'Hole', '134 74', attr='exclude_from_bom')
    return text + ')\n'


path = pathlib.Path(sys.argv[1]).resolve() / 'interactive_bom_kicad10.kicad_pcb'
path.write_text(board())
subprocess.run(['kicad-cli', 'pcb', 'upgrade', '--force', str(path)], check=True)
