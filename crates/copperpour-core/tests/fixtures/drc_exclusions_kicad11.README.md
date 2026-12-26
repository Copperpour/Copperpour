# KiCad 11 DRC exclusions fixtures

These fixtures pair a project file containing KiCad 11 DRC exclusions with the JSON report
that `kicad-cli` produced for its board:

- `drc_exclusions_kicad11.kicad_pro` (SHA-256:
  `378b6eec321fd6f749eab07baaa054fd4883fb8934381ef5fd2e2b6bc90c172e`)
- `drc_exclusions_kicad11.drc.json` (SHA-256:
  `6ed0e077626b51a78337b78b9cf853fe9cab955770169a60360e1d424878b8b0`)

## Provenance

The source board is `qa/data/pcbnew/issue17429.kicad_pcb` from KiCad 10.0.8
(GPL-3.0-or-later). It was opened next to an empty `{}` project file so that only fields
written by KiCad 11.0.0-rc1 appear in the saved project. Using `kicad-cli api-server` on
Linux, four findings returned by `StartDrcTask` were stored via `SetBoardDesignRules` and
written out with `SaveDocument` before any subsequent DRC ran. The report was then
generated from the saved board with `kicad-cli` 11.0.0-rc1:

```text
kicad-cli pcb drc --output <report> --format json --schematic-parity \
    --severity-exclusions <board>
```

The board file itself is not committed here; as saved by KiCad 11, its SHA-256 is
`23cf5e5495757efc81ec01ed5f96b025ac352db58e37ee329eb3af02b345ac96`.

## Covered cases

The report contains four excluded findings, matching the four stored exclusions one to
one:

| Check | Exclusions | Stored comment |
|---|---|---|
| `unconnected_items` | 2 | Omitted (KiCad 11 omits empty comments) |
| `annular_width` | 1 | Omitted (same reason) |
| `solder_mask_bridge` | 1 | `"reviewed and accepted"` |

Unlike KiCad 10's string keys, both `unconnected_items` entries list the item UUIDs of
their findings. `solder_mask_bridge` is stored under error type `DRCET_SOLDERMASK_BRIDGE`,
which differs from the check name by more than case.

The unit tests in `crates/copperpour-tools-pcb/src/tools/drc_exclusions.rs` and
`drc_exclusion_edit_tests.rs` feed this report back through a fake `kicad-cli`. The latter
also expect this project file back, byte for byte, once its fourth exclusion is added.
