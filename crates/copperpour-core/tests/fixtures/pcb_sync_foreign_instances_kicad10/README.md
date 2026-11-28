# PCB sync foreign-instance fixture ([#879](https://github.com/Copperpour/Copperpour/issues/879))

A small hierarchical schematic fixture whose excluded symbols carry foreign `(instances)`
records before or instead of this project's own records.

## Provenance

Seeded from `pcb_sync_root_prefix_kicad10` (`root.kicad_pro`, `root.kicad_sch`,
`stage.kicad_sch`), which was built through Copperpour MCP tools against KiCad's stock
`Device:R` library. `R2`, `R3`, and `R4` were marked `(on_board no)` and given foreign
`(project …)` blocks as described below, then both sheets were parsed and force-resaved
and netlisted with KiCad 10.0.8:

```bash
kicad-cli sch upgrade --force project.kicad_sch
kicad-cli sch upgrade --force sub.kicad_sch
kicad-cli sch export netlist --format kicadsexpr --output project.net project.kicad_sch
```

KiCad 10.0.8 kept the alphabetical `(project …)` ordering, leaving `"foreign"` ahead of
`"project"` on both `R2` and `R4`, and kept `"probe"` as the sole record on `R3`.

## Cases

Root sheet `project.kicad_sch` (UUID `8631f762-28ca-4b46-9a77-580c49a715b8`) places one
child sheet `Sub` (`sub.kicad_sch`, sheet UUID `6fdcbd51-c009-4892-813a-cd643e2b2f7a`).

| Ref | Sheet | `on_board` | `(instances)` order | Role |
| --- | --- | --- | --- | --- |
| `R1` | `/` | `yes` | `project` | ordinary fitted resistor exported to `project.net` |
| `R2` | `/` | `no` | `foreign` (foreign path, `R2`), then `project` (this root, `R2`) | excluded root symbol with two projects, foreign first |
| `R3` | `/` | `no` | `probe` (foreign path, `R3`) only | excluded root symbol with only a foreign project record |
| `R4` | `/Sub/` | `no` | `foreign` (foreign path, `R99`), then `project` (this child path, `R4`) | excluded child-sheet symbol with foreign project and foreign ref first |

## External oracle (`kicad-cli sch export netlist --format kicadsexpr`)

As committed, `project.net` exports only `R1` because `R2`, `R3`, and `R4` have
`(on_board no)`. Flipping `(on_board no)` to `(on_board yes)` on a scratch copy and
exporting with KiCad 10.0.8 resolves all four symbols to this hierarchy's paths and
references:

| Ref | Sheet names | Exported root-relative path | Equivalent root-prefixed path |
| --- | --- | --- | --- |
| `R1` | `/` | `/cb73633d-0588-4c05-8386-c6f9a836d1b8` | `/8631f762-28ca-4b46-9a77-580c49a715b8/cb73633d-0588-4c05-8386-c6f9a836d1b8` |
| `R2` | `/` | `/564f8de9-7101-4413-aa04-9c4146998ec0` | `/8631f762-28ca-4b46-9a77-580c49a715b8/564f8de9-7101-4413-aa04-9c4146998ec0` |
| `R3` | `/` | `/d1a57d40-4f0f-47c4-b115-df592005a20b` | `/8631f762-28ca-4b46-9a77-580c49a715b8/d1a57d40-4f0f-47c4-b115-df592005a20b` |
| `R4` | `/Sub/` | `/6fdcbd51-c009-4892-813a-cd643e2b2f7a/bc8b0001-33da-4719-a210-a76cec91947d` | `/8631f762-28ca-4b46-9a77-580c49a715b8/6fdcbd51-c009-4892-813a-cd643e2b2f7a/bc8b0001-33da-4719-a210-a76cec91947d` |

## SHA-256

| File | SHA-256 |
| --- | --- |
| `project.kicad_pro` | `31e674d04379de6f4c2629de463898fb863ef2bfd93aa61e9056f90c7764b999` |
| `project.kicad_sch` | `fd8a8af0599ef35ddf01a294b74d73408f2584be1eda4459de9afd5a74cdf469` |
| `sub.kicad_sch` | `525db2f2430e1ebd261bf21ebc6c5f5c620dc95588c8ed3b296a805666920d3f` |
| `project.net` | `e7250db4f08b0f3f8df6136235c8a5236dd25c36bbc947a17b83ed217314df9c` |
