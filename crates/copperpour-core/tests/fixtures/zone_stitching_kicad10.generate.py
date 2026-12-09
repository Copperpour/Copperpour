"""Write the unfilled source of zone_stitching_kicad10.kicad_pcb (see its README).

Usage: python3 zone_stitching_kicad10.generate.py OUT.kicad_pcb
"""
import uuid, sys
U=lambda: str(uuid.uuid4())
def seg(x1,y1,x2,y2,layer,net,w=0.25):
    return f'\t(segment (start {x1} {y1}) (end {x2} {y2}) (width {w}) (layer "{layer}") (net "{net}") (uuid "{U()}"))\n'
def via(x,y,net,size=0.6,drill=0.3):
    return f'\t(via (at {x} {y}) (size {size}) (drill {drill}) (layers "F.Cu" "B.Cu") (net "{net}") (uuid "{U()}"))\n'
def rect_walls(x1,y1,x2,y2,layer,net):
    return seg(x1,y1,x2,y1,layer,net)+seg(x2,y1,x2,y2,layer,net)+seg(x2,y2,x1,y2,layer,net)+seg(x1,y2,x1,y1,layer,net)
def zone(net,layer,x1,y1,x2,y2,name,priority=0,solid=False):
    cp = '(connect_pads yes (clearance 0.2))' if solid else '(connect_pads (clearance 0.2))'
    pr = f'(priority {priority})' if priority else ''
    return f'''\t(zone (net "{net}") (layer "{layer}") (uuid "{U()}") (name "{name}") {pr} (hatch edge 0.5)
\t\t{cp} (min_thickness 0.25)
\t\t(fill yes (thermal_gap 0.5) (thermal_bridge_width 0.5) (island_removal_mode 0))
\t\t(polygon (pts (xy {x1} {y1}) (xy {x2} {y1}) (xy {x2} {y2}) (xy {x1} {y2})))
\t)
'''
def fp(ref,x,y,side,pads):
    p = side[0]
    mirror = ' (justify mirror)' if p == 'B' else ''
    s=f'''\t(footprint "Stitching:{ref}_Pads" (layer "{side}.Cu") (uuid "{U()}") (at {x} {y})
\t\t(property "Reference" "{ref}" (at 0 2.5 0) (layer "{p}.SilkS") (uuid "{U()}") (effects (font (size 1 1) (thickness 0.15)){mirror}))
\t\t(property "Value" "pads" (at 0 -2.5 0) (layer "{p}.Fab") (uuid "{U()}") (effects (font (size 1 1) (thickness 0.15)){mirror}))
'''
    for num,kind,lx,ly,size,net in pads:
        if kind == 'smd':
            s+=f'\t\t(pad "{num}" smd rect (at {lx} {ly}) (size {size} {size}) (layers "{p}.Cu" "{p}.Paste" "{p}.Mask") (net "{net}") (uuid "{U()}"))\n'
        else:
            s+=f'\t\t(pad "{num}" thru_hole circle (at {lx} {ly}) (size {size} {size}) (drill 1) (layers "*.Cu" "*.Mask") (net "{net}") (uuid "{U()}"))\n'
    return s+'\t)\n'
out='''(kicad_pcb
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
'''
out+=fp("J1",135,70,"F",[("1","thru",0,0,1.7,"GND")])
out+=fp("J2",147,77,"F",[("1","smd",0,0,1.0,"VCC")])
out+=fp("U1",125,62.5,"B",[("1","smd",-0.8,0,0.8,"GND"),("2","smd",0.8,0,0.8,"SIG")])
out+=fp("U2",144,66.5,"B",[("1","smd",0,-1.5,0.6,"GND"),("2","smd",0,1.5,0.6,"SIG")])
out+=f'\t(gr_rect (start 100 50) (end 150 80) (stroke (width 0.05) (type default)) (fill no) (layer "Edge.Cuts") (uuid "{U()}"))\n'
out+=rect_walls(105,55,115,65,"B.Cu","SIG")
out+=rect_walls(120,55,130,65,"B.Cu","SIG")
out+=seg(118,60,132,60,"F.Cu","SIG")
out+=via(110,60,"GND")+via(135,75,"GND")
out+=zone("GND","F.Cu",100,50,150,80,"gnd_front")
out+=zone("GND","B.Cu",100,50,138,80,"gnd_back")
out+=zone("GND","B.Cu",143.5,64.2,144.5,65.8,"gnd_back_small",solid=True)
out+=zone("VCC","F.Cu",140,72,150,80,"vcc_front",priority=1)
out+=')\n'
open(sys.argv[1],"w").write(out)
