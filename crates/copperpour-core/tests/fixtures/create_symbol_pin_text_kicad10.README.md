# Pin text in `create_symbol`

Call `create_symbol` with a new `PinText.kicad_sym` as `library_path` and
the other arguments below. Both backslashes stand for literal characters
in the pin text, not a newline or a tab.

```json
{
  "name": "PinText",
  "reference_prefix": "U",
  "pins": [
    {"name": "SENSE\"\\n", "number": "A\"\\t", "type": "passive"},
    {"name": "OUT", "number": "2", "type": "passive"}
  ]
}
```

KiCad 10.0.8 on Linux produced the fixture with:

```sh
kicad-cli sym upgrade --force -o create_symbol_pin_text_kicad10.kicad_sym PinText.kicad_sym
```

KiCad wrote `OUT` first and kept both name and number pairs. A second
resave produced identical bytes.

SHA-256 of `create_symbol_pin_text_kicad10.kicad_sym`:
`6097e13e81b2825bb08c91f7e281ac13e529d74f4631e9ef6a69c34a5a997243`.

## Cases

| Pin | Input (JSON) | Expected readback (decoded) |
|---|---|---|
| Escaped | `name`: `"SENSE\"\\n"`, `number`: `"A\"\\t"` | `name`: `SENSE"\n`, `number`: `A"\t` |
| Plain | `name`: `"OUT"`, `number`: `"2"` | `name`: `OUT`, `number`: `2` |
