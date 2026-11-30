# Selected pin function exports

Seed: [`pin_fallback_alternate.kicad_sch`](../pin_fallback_alternate.kicad_sch)
at `6373b209ebf3e7871282770772b3b088575e9a7d`, with SHA-256
`3c35acdace2ef213c139efaa91f274858e6fb8a9ba6d650fd7c919a27cfb3c0e`.
Make the `baseline` edit in a disposable copy of the seed. Before resaving it,
make three separate copies of that edited file and apply one edit to each as
shown below. Name each file `pin_alternate_exports.kicad_sch` and keep it in
its own directory without a `.kicad_pro` file.

| Copy | Edit | Change in both native netlist formats |
| --- | --- | --- |
| `baseline` | On embedded pin 2, add `(alternate "SWDIO" bidirectional line)` immediately after `(alternate "TMS" bidirectional line)`, with the same indentation. Keep the `TMS` selection on U2's placed pin 2. | Reference snapshot |
| `function-only` | On U2's placed pin 2, replace `(alternate "TMS")` with `(alternate "SWDIO")`. | `U2.2` `pinfunction`: `TMS_2` → `SWDIO_2` |
| `type-only` | On embedded pin 2, replace `(alternate "TMS" bidirectional line)` with `(alternate "TMS" input line)`. | `U2.2` `pintype`: `bidirectional` → `input` |
| `unused-alternate` | On embedded pin 6, replace its unselected `(alternate "TDO" input line)` with `(alternate "TDO" output line)`. | None |

From each copy's directory, run the first command to resave it with KiCad
10.0.8. The remaining commands export the netlists and BOM:

```sh
kicad-cli sch upgrade --force pin_alternate_exports.kicad_sch
kicad-cli sch export netlist --format kicadxml -o export.xml pin_alternate_exports.kicad_sch
kicad-cli sch export netlist --format kicadsexpr -o export.net pin_alternate_exports.kicad_sch
fields=Reference,Value,Footprint,Datasheet,Description
kicad-cli sch export bom --fields "$fields" --labels "$fields" --group-by "" \
  -o bom.csv pin_alternate_exports.kicad_sch
```

Independent resaves from the same inputs on 10.0.6 match the 10.0.8 bytes.
Exports on both versions from those bytes have only the listed changes after
ignoring source paths and timestamps. `Net-(U2-AUX)` still contains only
`U2.2` and `U2.6`, and the placed symbol and wire coordinates are unchanged.
The BOM is unchanged and contains only the header; the seed is excluded from
the BOM. The PCB netlist reader carries `pinfunction` and `pintype` from the net
node to the board updater, which sets them on the matching pad. Neither edit
changes `<libparts>` or the component's exported unit pin list.

SHA-256 of `pin_alternate_exports.kicad_sch` in each directory:

```text
6fc3a3567c162a654723a5000c7b219f514f5604e1f86bc088ec09fb419fa5c8  baseline
41b32ad4a08397385936c2ec8f9128a8147047f85b94e0bc949004910457146a  function-only
eef19e03f13bf970c107f3b5d364e6a92e1937980e8d867573ee934571e58a3e  type-only
421db150173c186b98d6beb94682f899e957f53aebc13902876509b0c6773a63  unused-alternate
```
