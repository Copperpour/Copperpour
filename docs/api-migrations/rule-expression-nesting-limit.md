### Custom rule expressions nested deeper than 256 levels are a rule fault (patch release)

The custom rule tools read every condition and constraint value with their own copy of
KiCad's expression grammar. That reader now stops at an expression nested deeper than 256
levels and reports "the expression is nested deeper than 256 levels" as a fault of that
rule, the way it reports a syntax error: for example, `set_custom_rule` refuses with
`plan_blocked`, and `list_custom_rules` lists it under `faults`. Before, the reader had no
limit: it read an expression a few hundred levels deep, and one some thousands of levels
deep overflowed the stack and ended the server (#1399). So did a long chain such as
`A.Type == 'Via' && A.Type == 'Via' && ...` past about 10,000 terms; it is now read, as
KiCad's parser reads it. kicad-cli 10.0.8 itself drops a rules file whose condition nests
97 parentheses, and stops on a stack overflow at a 10,000-term chain.

A rules file that already holds a rule nested deeper than 256 levels was read before and
now has a fault. The tools check the whole file before they write it, so `set_custom_rule`
refuses to change any other rule in that file until that rule is simplified: drop pairs
of `!`, which cancel out, and parentheses that group nothing. In a file kicad-cli 10.0.8
loads, only a long run of `!` or signs can reach the limit, because it drops a rules file
whose condition nests 97 parentheses.
