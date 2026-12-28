### Schematic layout checks measure nested text scripts as KiCad plots them (minor release)

Schematic page-fit and overlap checks now place a glyph in subscript whenever
any enclosing markup is subscript, including `_{^{text}}`. Previously the
innermost script won, which could shift reported bounds and change findings.
Recheck affected sheets if you rely on earlier bounds or overlap counts.
