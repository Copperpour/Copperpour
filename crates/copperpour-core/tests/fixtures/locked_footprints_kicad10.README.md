# Locked footprint mutations (#2168)

`locked_footprints_kicad10.kicad_pcb` is the output of KiCad 10.0.9 on Linux.

Start with a two-layer board containing three front-side mounting holes, each
with one 2.5 mm circular NPTH pad at its anchor. Place MH1, MH2 and MH4 at
(10, 20), (20, 20) and (40, 20) mm respectively. Lock MH2 and MH4. Resave the
board with `kicad-cli pcb upgrade --force locked_footprints_kicad10.kicad_pcb`.

The saved board exercises a mixed batch with the unlocked footprint first.
Its two locked targets must both appear in the refusal.
