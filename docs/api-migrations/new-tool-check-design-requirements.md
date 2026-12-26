### New tool `check_design_requirements` (minor release)

Issue #1969. `check_design_requirements` in `design_review` checks a saved project against
a JSON file of written requirements, such as what its datasheets demand, using KiCad's
netlist of the whole hierarchy:

```json
{
  "rails": [{ "net": "+3V3", "min_v": 3.2, "max_v": 3.4 }],
  "requirements": [
    { "id": "U1-VDD", "kind": "supply_pin", "reference": "U1", "pin": "VDD",
      "net": "+3V3", "min_v": 1.7, "max_v": 3.6, "citation": "datasheet p. 12" },
    { "id": "U1-DEC", "kind": "decoupling", "reference": "U1", "pin": "VDD",
      "ground": "GND", "min_capacitance": "100nF", "count": 2 },
    { "id": "U1-BOOT", "kind": "pin_net", "reference": "U1", "pin": "BOOT0",
      "net": "GND" },
    { "id": "U1-NC", "kind": "pin_unconnected", "reference": "U1", "pin": "7" },
    { "id": "SDA-PU", "kind": "parts_between", "nets": ["/SDA", "+3V3"],
      "prefix": "R", "value": "4k7" },
    { "id": "TERM", "kind": "parts_between", "nets": ["/CLK_P", "/CLK_N"],
      "prefix": "R", "value": "100", "fitted": false }
  ]
}
```

`fitted: false` asks for a position that is drawn and marked Do Not Populate. A part
excluded from the board is never counted. Each requirement is `pass`, `fail` or
`not_checked`, with what was found. `verdict` is `PASS` only when all pass. The `audit_*`
tools and `run_design_review` are unchanged.
