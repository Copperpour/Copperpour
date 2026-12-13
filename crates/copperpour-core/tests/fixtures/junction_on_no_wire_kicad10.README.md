# Junction on no wire fixture

`junction_on_no_wire_kicad10.kicad_sch` carries five junction dots, so
`list_schematic_junctions` and `find_orphan_items` can be checked against
the uuids KiCad saved (#1446).

## Provenance

Built through Copperpour 0.18.0's tools in a project from `create_project`:
`add_wire` from `(101.6, 76.2)` to `(152.4, 76.2)` and from `(127, 76.2)` to
`(127, 101.6)`, the second dotting the T it forms; `add_bus` from
`(101.6, 127)` to `(152.4, 127)` and from `(127, 127)` to `(127, 152.4)`;
`add_junction` at `(127, 127)` and at `(177.8, 76.2)`. The sheet was then
copied out alone and resaved by KiCad 10.0.8.

`add_wire` and `add_bus` take only horizontal and vertical segments, so the
diagonals were added to that output as text: wires from `(190.5, 101.6)` to
`(215.9, 127)` and from `(215.9, 101.6)` to `(203.2, 114.3)`, and buses from
`(190.5, 139.7)` to `(215.9, 165.1)` and from `(215.9, 139.7)` to
`(203.2, 152.4)`. Beside a project from Copperpour 0.19.0's `create_project`,
`add_schematic_net_label` put `AAA` at `(190.5, 101.6)` and `BBB` at
`(215.9, 101.6)`, and `add_junction` dotted `(203.2, 114.3)` and
`(203.2, 152.4)`. The sheet was copied out alone and resaved by KiCad 10.0.8:

```sh
kicad-cli sch upgrade --force junction_on_no_wire_kicad10.kicad_sch
```

The committed bytes are that output, with no later text edits.

## Cases

| Saved dot (mm) | What it is |
|---|---|
| `(127, 76.2)` | A wire T's dot. |
| `(127, 127)` | A bus T's dot. |
| `(177.8, 76.2)` | A dot on no wire or bus. |
| `(203.2, 114.3)` | A diagonal wire's end on another diagonal wire's middle, dotted. |
| `(203.2, 152.4)` | A diagonal bus's end on another diagonal bus's middle, dotted. |

## ERC

`kicad-cli sch erc --severity-all --format json` on a copy of the fixture finds
8 violations. On the horizontal and vertical wires: 1 `wire_dangling` and 3
`unconnected_wire_endpoint`. On the diagonal wires: `label_dangling` for `AAA`
and for `BBB`, 1 `unconnected_wire_endpoint` on the wire from `(190.5, 101.6)`,
and `multiple_net_names` for `AAA` and `BBB`. On a copy without the dot at
`(203.2, 114.3)`, `multiple_net_names` is gone and the wire from
`(215.9, 101.6)` has an `unconnected_wire_endpoint` too: the dot joins the two
diagonal wires. None names a junction, a bus or `(177.8, 76.2)`.
