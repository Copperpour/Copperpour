### `set_layer_constraints` writes `copperpour:*` rule names (minor release)

`set_layer_constraints` now names its generated `.kicad_dru` rules
`copperpour:{layer}:clearance` and `copperpour:{layer}:track_width` instead of
`konnect:{layer}:clearance` and `konnect:{layer}:track_width`.

When a `.kicad_dru` file already contains `konnect:{layer}:clearance` or
`konnect:{layer}:track_width` and does not yet contain the corresponding
`copperpour:{layer}:*` rule, updating that constraint on that layer replaces the legacy
`konnect:` rule in place so existing rule order and KiCad precedence are preserved.
Unrequested constraints and other layers' `konnect:*` rules are left untouched.

If a `.kicad_dru` file already has both `copperpour:{layer}:*` and `konnect:{layer}:*`
for the updated constraint, `set_layer_constraints` updates `copperpour:{layer}:*` in
place and leaves `konnect:{layer}:*` untouched to avoid duplicate rule names.

Arguments and response JSON keys are unchanged. Refusal behavior is unchanged
except that an existing `.kicad_dru` that does not lex (an unclosed quoted
string) or whose parentheses do not balance now returns `malformed_file` and
is left byte-identical, instead of appending a rule to the malformed file.
Repair the quoted string or parentheses in the `.kicad_dru` and retry.
Update any external check or `run_drc` rule filter that matches
`konnect:{layer}:clearance` or `konnect:{layer}:track_width`. Remove a leftover
`konnect:{layer}:{constraint}` rule with `delete_custom_rule` or by editing
the `.kicad_dru` file directly only when the matching
`copperpour:{layer}:{constraint}` rule exists; otherwise run
`set_layer_constraints` for that constraint first, which migrates the rule in
place.
