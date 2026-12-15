# CRLF rules fixture

`crlf_rules_kicad10.kicad_dru` was saved by pcbnew 10.0.9 on Windows 11. The rules of
KiCad's own `qa/data/pcbnew/issue16566.kicad_dru` (tag `10.0.9`, GPL-3.0-or-later; the
rules file of KiCad's DRC regression test `issue16566`,
`qa/tests/pcbnew/drc/test_drc_regressions.cpp`) were pasted into Board Setup → Design
Rules → Custom Rules of a copy of KiCad's `ecc83` demo board, which had no rules file,
and Board Setup was closed with OK. pcbnew wrote the editor's text
(`PANEL_SETUP_RULES::TransferDataFromWindow`). The file is LF and ends without a line
break after the closing `)`; SHA-256
`6c4ae01a496db16f43e8f0281de0a4a7a532a5fb0270800b14465dcf50b63097`. It holds a
`(version 1)` header and one rule, `oval_clearance`.

The tests in `crates/copperpour-core/src/tools/crlf_table_tests.rs` derive from it the
CRLF file that git's `autocrlf` checks out, and a variant opened by a `#` comment line.
They check that `set_custom_rule` and `set_layer_constraints` keep both CRLF and keep
the file's rule. Keep the missing final line break when refreshing the file: it makes
the writers append after the closing `)`.
