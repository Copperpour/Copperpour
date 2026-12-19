### New tool `set_board_layer_name` (minor release)

`set_board_layer_name` (toolset `verification`) sets a layer's user name, the name Board
Setup > Board Editor Layers gives it, which KiCad writes in the board's layer table as
`(39 "User.1" user "Fab Drawing")`
([#907](https://github.com/Copperpour/Copperpour/issues/907)). It takes `board`, `layer`,
the layer's KiCad name, and `user_name`. A layer the board lacks is added first with
`add_layer`. `call_tool` runs it only with `call_tool_allow_writes`. The `verification`
toolset's description now names layer names.

It writes the saved board as KiCad writes the entry: the name quoted after the type, and
none when `user_name` is the layer's own name. KiCad shows a technical layer without a
user name under its standard name, `Eco1.User` as `User.Eco1`, so `Eco1.User` named
`Eco1.User` is refused when it has another user name and changes nothing when it has
none. kicad-cli first loads and saves a copy, and nothing is written unless KiCad's save
gives the layer the name; the written board is then read back. The answer gives `layer`,
`user_name` (null for none), `previous_user_name` and `changed`, and after a write
`readback_verified` and a `warning`. A name already in place writes nothing and answers
`changed: false`.

These are refused, and nothing is written:

- a layer not in the board's layer table: `invalid_argument` on `layer`;
- an empty name, or one another layer shows in KiCad's save of the copy, its user name or
  else KiCad's standard name for it, as Board Setup refuses them: `invalid_argument` on
  `user_name`;
- a board that does not exist: `file_not_found`;
- a board KiCad holds open: `conflict`, since KiCad 10's IPC API cannot name a layer; one
  whose KiCad lock file is present while KiCad does not answer: `unsafe_file_fallback`;
- a board saved by something else after it was read: `conflict`, the board left as saved;
- a board with no `(layers …)` table: `malformed_file`;
- a table not written as `(layers`, a kicad-cli that fails, or a name KiCad's save does
  not keep: `plan_blocked`.

A board that does not read back with the name written is `mutation_outcome_uncertain`.

No existing tool's arguments or responses change.
