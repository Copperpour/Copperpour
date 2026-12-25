"""Write the zero-margin board and have KiCad 10 resave it as each version.

Usage: python3 jlcpcb_profile_zero_margin.generate.py path/to/kicad-cli
"""

import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
NAME = "jlcpcb_profile_zero_margin"
# reference, the footprint's own margin, the pad's own margin
ROWS = [
    ("PAD_ZERO", None, "0"),
    ("FOOTPRINT_ZERO", "0", None),
    ("PAD_ZERO_FOOTPRINT_SET", "0.06", "0"),
    ("PAD_SET_FOOTPRINT_ZERO", "0", "0.06"),
]


def margin(value):
    return f" (solder_mask_margin {value})" if value else ""


def board(version):
    lines = [
        f'(kicad_pcb (version {version}) (generator "pcbnew") (generator_version "8.0")',
        '  (general (thickness 1.6)) (paper "A4")',
        '  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (38 "B.Mask" user)'
        ' (39 "F.Mask" user) (44 "Edge.Cuts" user))',
        "  (setup (pad_to_mask_clearance 0.05))",
    ]
    for i, (reference, footprint, pad) in enumerate(ROWS):
        lines += [
            f'  (footprint "t:R" (layer "F.Cu") (at {50 + 5 * i} 50){margin(footprint)}',
            f'    (property "Reference" "{reference}" (at 0 0 0) (layer "F.Mask") hide)',
            '    (pad "1" smd rect (at 0 0) (size 1 1)'
            f' (layers "F.Cu" "F.Mask"){margin(pad)}))',
        ]
    return "\n".join(lines) + "\n)\n"


(HERE / f"{NAME}.kicad_pcb").write_text(board(20240201))
with tempfile.TemporaryDirectory() as folder:
    for version in (20240201, 20240202):
        path = pathlib.Path(folder) / "board.kicad_pcb"
        path.write_text(board(version))
        subprocess.run([sys.argv[1], "pcb", "upgrade", str(path)], check=True)
        (HERE / f"{NAME}_{version}_kicad10.kicad_pcb").write_bytes(path.read_bytes())
