# CRLF rules fixture

`crlf_rules_kicad10.kicad_dru` is KiCad's own `qa/data/pcbnew/issue16566.kicad_dru`,
copied unmodified from KiCad 10.0.9's source tree (tag `10.0.9`, GPL-3.0-or-later),
SHA-256 `7680c8c84b3818aab94d2b48ce41ad68b1745c28f1a4b2407dcdfd18b931bcc4`. It is the
rules file of KiCad's DRC regression test `issue16566`
(`qa/tests/pcbnew/drc/test_drc_regressions.cpp`), committed in LF, with a `(version 1)`
header and one rule, `oval_clearance`.

The tests in `crates/copperpour-core/src/tools/crlf_table_tests.rs` derive from it the
CRLF file that a text editor or git's `autocrlf` leaves, and a variant opened by a `#`
comment line. They check that `set_custom_rule` and `set_layer_constraints` keep both
CRLF and keep the file's rule.
