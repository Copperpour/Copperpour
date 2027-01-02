### New tool `audit_reference_planes` (minor release)

Issue #2102. `audit_reference_planes` in `verification` reports where the traces of
named nets, or of the nets of named classes, run over a split or void in the reference
plane beside them.

```json
{
  "board": "board.kicad_pcb",
  "reference_net": "GND",
  "netclasses": ["USB"]
}
```

`findings` gives the net, layer, reference layer, `start`, `end`, `length_mm` and
`track_uuid` of each interruption, the longest 200. `status` is `crossings` with any
finding, `clear` when there is none and everything was measured, and `incomplete`
otherwise; `coverage.not_measured` says what was not and why. The fill measured is a
refill by kicad-cli on a copy, and nothing is written.
