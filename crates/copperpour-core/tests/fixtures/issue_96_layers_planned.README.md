# Planned copper of each via type, resaved

`issue_96_layers_planned.kicad_pcb` is `issue_96_layers.kicad_pcb` with five planned items
added as an `apply_copper` dry run with `drc` adds them to the copy it checks, a line each
before the board's closing parenthesis, then resaved by kicad-cli 10.0.8:

```text
kicad-cli pcb upgrade --force issue_96_layers_planned.kicad_pcb
```

The items are those of `pcb_copper_apply`'s unit test
`the_copy_holds_each_planned_item_as_kicad_writes_it`, all on `NET_C`: a 0.2 mm track on
In1.Cu, a blind via from F.Cu to In1.Cu, a buried via from In1.Cu to In2.Cu, a micro via
from F.Cu to In1.Cu, and a through via. KiCad wrote every line of the board back unchanged
and each item back with the same tokens and net, over several lines and among the board's
own tracks and vias; the test compares the board's tracks and vias parsed.
