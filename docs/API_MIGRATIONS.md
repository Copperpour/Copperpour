# Copperpour MCP API migrations

Copperpour's tool names, arguments and responses are public API. This file
records intentional changes to them, newest release first, with the supported
replacement workflow.

Changes not yet released are in [`api-migrations/`](api-migrations/), one file
per change. `cargo xtask collect-api-migrations <version>` moves them here when
a release is cut and archives releases older than the two most recent minor
series under [`api-migrations/archive/`](api-migrations/archive/).

## Archived releases

- [`v0.20.0`](api-migrations/archive/v0.20.0.md)
- [`v0.19.0`](api-migrations/archive/v0.19.0.md)
- [`v0.18.0`](api-migrations/archive/v0.18.0.md)
- [`v0.17.0`](api-migrations/archive/v0.17.0.md)
- [`v0.16.1`](api-migrations/archive/v0.16.1.md)
- [`v0.16.0`](api-migrations/archive/v0.16.0.md)
- [`v0.15.0`](api-migrations/archive/v0.15.0.md)
- [`v0.14.0`](api-migrations/archive/v0.14.0.md)

Changes from Konnect, up to its last release, v0.13.0, are in
[Konnect's copy of this file](https://github.com/mixelpixx/Konnect/blob/v0.13.0/docs/API_MIGRATIONS.md).

## v0.22.0

### Tools lay out the schematic items they add as KiCad does (patch release)

Issue #1981. Some tools wrote the items they add in a layout of their own, mostly with
spaces, and the next save in KiCad rewrote those lines. It concerned buses, bus entries,
hierarchical sheets and text notes, the net labels of `connect_passthrough` and
`connect_pins_to_bus` and those `batch_connect_to_net` places without a stub, and the
wires and junction dots of tools that route, split, move, place or delete. They are now
written as KiCad 10 saves them, with tabs and one list to a line. So are the
`sheet_instances` and `embedded_fonts` records a root sheet gets when it has none.

Those net labels no longer carry `fields_autoplaced`, which KiCad drops when it saves. A
note says `(exclude_from_sim no)` and every new junction dot `(color 0 0 0 0)`, which
KiCad adds, and a sheet's fill ends in `0`, not `0.0`. The items, their positions and
their connections are the same. A caller that compares a schematic's text, not its items,
sees the new layout. Items already in a file keep theirs.

### `apply_copper` refuses copper that would touch another net (minor release)

Issue #1699. The `apply_copper` dry run and apply now test every planned track and via
against the copper on the live board, with the outline test of the placement tools' copper
check: a track or via that would touch a pad (KiCad's own outline), via, track or arc of
another net is a conflict. The dry run still succeeds and lists the conflicts in a new
`copper_check` object (`status`, `conflict_count`, `conflicts`, `coverage`), which the
conflict refusal and the applied answer carry too.

An apply with any conflict is now refused as `plan_blocked` before anything is sent to
KiCad, with one reason per conflict. Pass `allow_copper_conflicts: true` to apply anyway,
for a caller that removes that copper next; the answer then carries a `warning`. An item
KiCad stores on another net still removes the whole batch, as before. A check that cannot
complete is `plan_blocked` on the dry run and the apply, whatever `allow_copper_conflicts`
says; a busy or not-ready KiCad keeps its retry guidance.

Only contact with those is tested, not clearance, holes, zones, copper graphic shapes or
text, or rule areas, and the items of one batch are not tested against each other:
`run_drc` checks those after a save. Before this
change such a batch was committed, and removed and refused only when KiCad stored an item
on the other net.

### `apply_copper`'s dry run can check the plan with KiCad's DRC (minor release)

Issue #1718. A dry run with `drc: true` also runs kicad-cli's DRC on a copy of the board
KiCad holds with the planned tracks and vias added, under the net classes and custom rules
in the project's saved files, with the zones refilled and without the schematic parity
test. Its answer gains a `drc` object: `findings`, each DRC finding that names a planned
item, worst first, as `run_drc` lists it, each planned item named by its label (`planned`)
in place of the UUID it has on the copy alone, at most 50 (`finding_count`, `shown`,
`truncated`); `rules_at_kicad_limit`, the rules whose count reached KiCad's limit, of
which a finding naming a planned item may be missing (a finding the project excludes
counts here, as it does towards KiCad's limit); and `zones_refilled`,
`project_rules_applied` and `creepage_skipped`. `skip_creepage: true` leaves the project's
creepage constraints out, as in `run_drc`. Findings are reported, not refused; a DRC that
cannot run fails the call, as it fails `run_drc`.

`drc.open_nets` lists each net of the plan that would still be missing connections, with
their `unconnected_count`. A gap between two items already on the board names no planned
item, so it is counted here and not in `findings`. The list is whole only when
`open_nets_complete` is true. When it is false, `open_nets_diagnostic` says why, and a net
that is not listed can still be open: the project ignores `unconnected_items`, kicad-cli
did not report that check or which checks are ignored, KiCad stopped recording it at its
limit, the net of a missing connection could not be read, or KiCad shows two nets of the
board by one name, as `/a/b` for `/a/b` and `/a{slash}b`, and a connection of one is
missing. A connection the project's DRC exclusions exclude is still missing, so it is
counted here, though `findings` leaves it out as `run_drc` does.

When KiCad loads the copy it can move a planned item onto the net of the copper it
touches, as it does on apply, and checks it on that net: `copper_check` reports that
contact. `open_nets` counts a gap on the net KiCad finds its copper on. Pads keep their
net, so a gap between two pads is always counted. Where two planned items on different
nets touch, which `copper_check` does not test, a via or track that reaches no pad can
move to the other net and its gap goes with it; the apply finds the move and removes the
batch.

`drc: true` with `dry_run: false`, and `skip_creepage: true` without `drc`, are
`invalid_argument`. Without `drc`, nothing changes.

### `audit_connections` finds a global net's pull-up on any sheet (minor release)

`audit_connections` with `schematic_scope: "hierarchy"` and `run_design_review` judged
each sheet alone, so an I2C or reset pin was reported without a pull-up when its resistor
was on another sheet. They now leave out that finding when the net is named by a global
label or a global power symbol and any audited sheet pulls it up. What counts as a pull-up
is unchanged.

A net that crosses sheets by hierarchical labels is still judged per sheet, so it can
still be reported although a resistor on another sheet pulls it up. The file scope reports
the same findings as before, and so does each entry of `sheet_results`.

New keys:

- each `audit_connections` finding, in `run_design_review` too, names its `net` and says
  in `global_net` whether that net is global;
- the file result, and each entry of `sheet_results`, lists in `pulled_up_global_nets` the
  global nets the sheet counts as pulled up: every global net on a resistor with a pin on
  a power net (ground is one), that power net included.

Callers that filtered out these findings on global nets can stop. Nothing was renamed or
removed.

### `audit_connections` finds a rail by its supply pins (minor release)

Issue #1978. `audit_connections`, and `run_design_review` through it, counted a resistor
as a pull-up only when it reached a net with a usual rail name, and counted ground as such
a net. Now:

- a net with a part's supply pin on it is a rail, whatever its name (`IOVDD`), beside the
  names that counted before. A power symbol's own pin does not count;
- ground is not a rail: an I2C pin whose only resistor goes to ground is reported. A net
  is ground by its name (`GND`, `VSS`, `EARTH`) or by a part's `power_in` pin of such a
  name (`VSS` on a net called `0V`);
- a reset pin tied to ground by a resistor is not reported. That held for `GND`, `DGND`
  and `AGND`, and now holds for every net that is ground by the rule above.

`pulled_up_global_nets` therefore no longer lists nets tied only to ground.

New keys:

- each finding says in `check` which check it is from, `i2c_pull_up` or `reset_pull_up`;
- the file result, and each entry of `sheet_results`, lists in `pulled_down_global_nets`
  the global nets a resistor ties to ground, that ground included.

The tool's description no longer names checks for LED resistors, floating inputs and
shorted outputs: it never ran them. Use `run_erc` for undriven inputs and shorted outputs.

### `audit_manufacturing` measures the board against JLCPCB's 2-layer limits with `profile` (minor release)

`audit_manufacturing` takes an optional `profile`. With `profile: "jlcpcb_2layer"`
it also reads the saved board's holes, pads, outline and silkscreen and measures
them against JLCPCB's 2-layer, 1 oz limits. It reports overlapping holes,
hole-to-hole webs under 0.45 mm (0.2 mm between two vias), hole-to-edge webs under
0.275 mm (derived from two published tolerances; the page has no such limit),
solder-mask bridges under 0.10 mm (0.13 mm for black or white masks), and
silkscreen lines, text strokes and text heights under JLCPCB's minima.

The response gains a `profile` object with `id`, `source` (the capabilities page by
name, the date it was read and the document that links to it), `complete`,
`violation_count` and one `checks` entry per check. Each entry has its `status`
(`ran`, `partial` or `unavailable`), limit, `limit_source`, what it measured, and in
`not_measured` what it could not. `complete` is true only when every check `ran`;
`summary` says so when it is not. `sources` gains `custom_rules`, the `.kicad_dru`
read for rules that set the mask expansion. The profile's findings are appended to
`findings` with `category: "fab_profile"`, a `check` id and a `detail` object. The
bridge limit follows the mask colours in the board's stackup, or green when it names
none. `solder_mask_color` overrides the stackup on both sides, so `"Green"` on a
black board applies the 0.10 mm limit, not 0.13 mm. Leave it out only when the
stackup names the colour you will order. Pass that colour when the stackup's is
missing or wrong, or is a custom one such as `#000000FF`, which is otherwise taken
as green. A board without exactly two copper layers is refused as
`invalid_argument`, and so are a `fab_house` other than `jlcpcb` with `profile`, and
`solder_mask_color` without it. Without `profile`, the response is unchanged. See
[the profile's limits and sources](JLCPCB_2_LAYER_PROFILE.md).

### `autoplace_fields` tries body-hugging justification on left and right sides (patch release)

Field autoplacement (`autoplace_schematic_fields` and `autoplace_fields: true` in
component placement tools) previously only generated centred (`justify: []`) stacks
sized to the widest moving field on a side. A shorter field such as `Reference` then
floated half the `Value`'s width away from its own body, which could trigger
`would_label_neighbour` near a close neighbouring part and leave the fields on top of
their own body (`field_own_body_overlap`).

When a centred stack on the left or right side does not clear, the planner now also
tries a body-hugging justified candidate (`justify right` on the left side, `justify
left` on the right side, accounting for symbol orientation) and `move_field` writes the
requested `(justify …)` clause. Callers need no input changes.

### `autoplace_schematic_fields` offers moves for colliding hand-placed text (minor release)

`autoplace_schematic_fields` previously reported any Reference or Value neither at its
library default nor marked `fields_autoplaced` as `positioned`, offering no move even
with a wire through the text.

- Such a field now gets an entry with `evidence: "hand_placed"` when it touches a wire,
  label, other text, another symbol's body, pin, drawn pin number, pin name outside its
  symbol's body, or no-connect mark. The same `evidence` is set when no clear position is
  found, using the existing reasons (`clear_position`, `no_clear_side`,
  `would_label_neighbour`, `move_power_to_pin`). `hand_placed` covers any field off its
  default without the marker, including one placed earlier with `autoplace_fields: true`.
- A hand-placed field touching none of those stays `positioned` with no `evidence`. Lying
  over its own symbol's body does not count, since many chips carry their value inside it
  on purpose. `do_not_autoplace` fields are still never offered.
- Because a symbol's two fields are placed together, an offer for one can change when its
  hand-placed partner is now offered too. After an approved write clears the symbol's
  marker, a partner field that still collides and has a clear position stays on offer as
  `hand_placed` instead of appearing in `withdrawn_offers`.

Nothing moves without that field's own `approval`. Callers that approve every offer will
now move colliding hand-placed text; to leave it alone, skip entries with
`evidence: "hand_placed"`. `autoplace_fields: true` on `add_schematic_component`,
`batch_place_components`, and `rotate_schematic_component` does not change (a turn still
protects hand-placed text). No arguments or names change.

### `batch_place_components` takes `anchor_pin` and `repeat` (minor release)

Each entry accepts two new optional arguments:

- `anchor_pin`: a pin number on the entry's unit. `x` and `y` are then where that pin's
  tip goes, snapped to the 1.27 mm grid, instead of the symbol origin. Entries with the
  same `y` put those pins in one row, and entries with the same `x` in one column. The
  placed entry reports `anchor_pin` with `pin_number`, `x` and `y` read from the saved
  file. The symbol origin itself can be off the grid if the library pin is.
- `repeat`: `{count, dx, dy}` places `count` copies, from 2 to 100, each `dx` and `dy` mm
  from the one before. The step is snapped once, so the pitch is even. A numbered
  `reference` counts up; any other is used for every copy as given.

A pin number the unit does not have, or a step that snaps to 0 on both axes, refuses the
entry with `invalid_argument`. A pin number at several positions refuses it with
`ambiguous_target`, and pins that cannot be read refuse it with `plan_blocked`. If one
copy of a repeated entry is refused, none of its copies is placed.

`outcome.requested`, `completed` and `failed` count symbols, so a repeated entry counts
once per copy. `outcome.retry.item_indexes` still names entries. Calls without the new
arguments behave as before.

### `get_board_stackup` names colors on KiCad 11 (minor release)

On KiCad 11 and later, a layer of `get_board_stackup` has a `color`: the name the board
gives it, such as `Green`, or the `#RRGGBBAA` text of a custom color. Solder mask,
silkscreen and dielectric layers can have one; a dielectric's is its first sub-layer's.
It is the value `set_board_stackup` reports, so a color written to a closed board can be
checked once KiCad has opened it.

A layer with no specified color has no `color` key. On KiCad 10 no layer has one, as
before: its API sends only an RGBA value, which does not say which color the board
names. No other response field changes.

### `check_schematic_overlaps` reports free-text notes (minor release)

`check_schematic_overlaps` and `check_placement` used to leave a sheet's free-text notes
out, so a note drawn over a label, a part or another note reported clean. Both now
compare each top-level note's ink, measured as `get_schematic_layout` measures it with
`include_notes`:

- A note over another note, a label's or a visible field's text, or a symbol's body is a
  `text_overlap`. The note is the side `{"kind": "note", "uuid", "text"}`; `uuid` is the
  one `edit_schematic_text` takes.
- A wire through a note is a `wire_note_overlap`: `a` names the wire, `b` the note, and
  `bounds_b` gives the note's box in millimetres.
- A note of several lines is compared line by line, so an item in the blank beside a short
  line is not an overlap. The bounds are those of the lines that overlap.
- `notes_unresolved` lists each note that could not be measured, and every text box, as
  `{uuid, kind, reason}`, with `kind` `text` or `text_box` and the reasons
  `get_schematic_layout` gives. Such a note is not known to be clear.

Both tools count the new entries in `overlap_count`, so a sheet that reported zero can now
report findings. A caller that counts only symbol, label and field collisions can skip
entries with a side whose `kind` is `note`.

Arguments and other entries do not change. `compare_schematic_layout`, field placement and
the clearance reports of the authoring tools do not count notes. Notes over pins and their
names and numbers, buses, sheet symbols, graphic shapes and tables are not checked.

### Closed-file flips mirror a footprint's reference points (patch release)

When no KiCad had the board open, `flip_component` turned a footprint over but
left its reference points (`(point …)`) as they were, and reported success.
`place_component` with `layer: "B.Cu"` did the same. Both now mirror a point
about the footprint's position, as KiCad does. On a KiCad 10 board the point
also moves to the other side's layer. On a board saved by KiCad 11 or its 10.99
development builds (file version 20260616 or later) it keeps its layer, as in
KiCad's development source.

A footprint with a point whose position cannot be read as numbers or, on a
KiCad 10 board, whose layer has no counterpart on the other side, is now
refused, and the board is not changed. Arguments and response fields do not
change.

A footprint flipped or placed on the back by an earlier release still has the
wrong points. Open the board in KiCad and run `update_footprints_from_library`
on it to put them right.

### Closed-file moves and placements keep a footprint's rule areas and points with it (patch release)

A KiCad 10 board file holds the outline of a zone a footprint owns, and a
footprint's reference points (`(point …)`), in board coordinates. When no KiCad
had the board open, Copperpour changed the footprint's placement, left them
where they were and reported success. Now, on a board that is not open in KiCad:

- `move_component`, `rotate_component`, `set_component_placements`,
  `repeat_layout`, `place_decoupling_caps` and
  `refine_placement_force_directed` move and turn them with the footprint, and
  a zone's fill too.
- `place_component` puts them at the placed footprint. They were written at the
  library's own coordinates, near the board's origin.

On a board saved by KiCad 11 or its 10.99 development builds (file version
20260616 or later) the outlines and points are relative to the footprint and
stay as they are.

A move, turn or placement that would have to change a zone's or point's
coordinate it cannot read as a number is now refused, and the board is not
changed. Arguments and response fields do not change.

A board changed this way by an earlier release still has the misplaced items.
Open it in KiCad and run `update_footprints_from_library` on its footprints to
put the library's rule areas and points back.

### `get_schematic_component` adds `field_placements` with `verbose` (minor release)

With the new optional `verbose: true`, each entry of `units` in
`get_schematic_component`'s response holds `field_placements`, keyed by field name, with
the keys `edit_schematic_component` already reports: `x`, `y`, `rotation`,
`drawn_orientation`, `hide`, `size`, `width`, `justify`, `bold` and `italic`. A caller can
read where a field's text sits without calling an edit tool first. All of these but
`drawn_orientation` can be passed back in `field_placements`. Without `verbose` the
response is as before.

In every schematic component response that holds `field_placements`, `hide` is now true
for a field hidden by `hide` or `(hide)` in its `(effects …)`, as older files have it; it
was reported as shown. `edit_schematic_component` and `batch_edit_schematic_components` do
not remove that form, so `hide: false` on such a field now refuses the whole call with
`stale_target` and writes nothing, where the field was reported shown and stayed hidden.
Save the sheet in KiCad 10 first.

### `create_netclass` sets a class in the project KiCad holds (minor release)

Issue #1826. While KiCad holds the board, `create_netclass` no longer refuses: it sets
the class in the project KiCad holds with `SetNetClasses`, reads it back, and answers
with `source` `ipc` and `saved` false. KiCad writes the class to the `.kicad_pro` when it
saves the board or the PCB Editor closes. The class it sets, its creation defaults and
its refusals are those of the file write, which now answers with `source` `file`,
`saved` true and `fallback_reason`, why KiCad did not take the class
(`transport_unreachable` or `board_not_open`).

The `Default` class is still refused while KiCad holds the board, as `conflict`: the
file write completes a `Default` left incomplete, and KiCad 10 reads neither its
microvia sizes nor its line style from its API. Close the board, or change it in Board
Setup.

A KiCad that answers but serves no PCB Editor is now refused as `editor_unavailable`,
and one that rejects the call or is busy refuses too, as other live writes do; before,
the file was written unless the project was locked. Open the board in the PCB Editor,
or close KiCad, and retry.

`get_netclasses` reads the project file, so it shows a class set this way once KiCad
has saved it. `assign_net_to_class` still needs the board closed.

### `create_schematic` refuses an unusable `path` with specific error kinds (minor release)

Issue #1778. These expected failures of `create_schematic` used to return a reportable
`handler_error`, and some returned a `conflict` that blamed KiCad's editor lock. They now
return a specific `error.kind` with the cause and what to do, write nothing, and are not
captured as issue reports:

| Cause | `error.kind` |
|---|---|
| A file already exists at `path` | `conflict`, with the path in `paths` |
| `path` is a folder, is empty, or ends with a path separator, `.` or `..` | `invalid_argument`, field `path` |
| The folder of `path` does not exist or is not a folder | `invalid_argument`, field `path` |
| The system does not allow the file name or a path that long, the name leaves no room for KiCad's lock file, or the folder cannot be written | `invalid_argument`, field `path` |

A `path` that ended with a separator could create the file and still report an uncertain
outcome; it is now refused first. When the file was created but could not be read back,
the result is `mutation_outcome_uncertain`. A failure that none of these explain is still
a `handler_error`. Callers that matched `handler_error` for these causes should branch on
`error.kind`.

### `create_symbol` places Reference and Value over every unit (patch release)

In a multi-unit symbol, and in a glyph symbol whose power pins move to their own
unit, `create_symbol` placed Reference 2.54 mm above and Value 2.54 mm below unit
1's body alone. Those fields are shared, so on a taller unit they overlapped
the body. They now sit 2.54 mm beyond the tallest extent of all the unit bodies,
power unit included. Single-unit symbols are unchanged. Symbols already in a
library keep their positions; move them with `set_symbol_properties`'
`field_placements`.

### `search_symbols` and `get_symbol_info` read SQLite database libraries (minor release)

Issue #139 (part 1, read-only). `get_symbol_info` now resolves `lib_id` values from SQLite
database libraries (`.kicad_dbl`, type `Database`), such as `Parts:Resistors/RES-001`, and
returns the symbol KiCad builds from the row instead of `malformed_file`. Those responses
omit `revision` because no `.kicad_sym` file holds the symbol for `set_symbol_graphics`.

`search_symbols` now searches database library rows by shown name and mapped columns
(symbol, description, keywords, fields), ignoring case. Unreadable database libraries are
listed with their reason in a new `warnings` array (omitted when empty); other libraries'
matches are still returned. `search_symbols` skips libraries marked `(hidden)` and hidden
nested tables; `get_symbol_info` still reads hidden libraries by `lib_id`.

`list_symbol_libraries` and `list_footprint_libraries` rows now include `hidden` beside
`disabled`. Supported sources are read-only SQLite files via `connection_string` (SQLite
`Driver` and `Database`), an ODBC data source (`dsn`), or KiCad 11's `"type": "sqlite"`
with `path`; `dblib_sources` in the server configuration can name the file instead. No
refusal, warning, or log line quotes `source` except a data source name without `=`, `;`,
or `@`; messages name the library and its `.kicad_dbl` file instead.

The database file is never written, and no file is created unless a writing program closes
in the brief window between the check and the first read, in which case SQLite can leave
an empty `-wal` file and its `-shm` index file without losing any row. When another
program has a write-ahead-log database open, SQLite notes readers in the `-shm` file that
program made and rows still in `-wal` are read; without `-shm`, an unmerged `-wal` is
refused.

When a database in write-ahead-log mode has an empty or absent `-wal` file, it is opened
as immutable and the size and modified time of the database file (and of `-wal` if not
empty; an empty `-wal` appearing is ignored) are rechecked after each read; a concurrent
change discards the read and is refused (`plan_blocked` in `get_symbol_info`, a warning in
`search_symbols`).

Refusal kinds in `get_symbol_info`: `file_not_found` for a missing or unreadable
`.kicad_dbl`, or a missing database file (with `error.path` naming the `.kicad_dbl` file
so the database path is never shown); `malformed_file` for an invalid `.kicad_dbl`;
`plan_blocked` for an unreadable database file, an unusable ODBC data source, other
drivers, missing table/column/base symbol, `;`-separated KiCad 11 multi-symbol rows,
unmerged `-wal` without `-shm`, a concurrent change during an immutable read, or builds
without `dblib`; `invalid_argument` for a missing key.

Limits: other databases and builds without the default `dblib` feature are not supported
yet; KiCad 11 pin-map columns are ignored.

Callers should treat `revision` in `get_symbol_info` as optional, check `warnings` in
`search_symbols` when present, and call `get_symbol_info` by `lib_id` for hidden
libraries.

### SQLite database libraries can name an ODBC data source (minor release)

Issue #139 (part 3). A `.kicad_dbl` with an empty `connection_string` and a `dsn` naming
an ODBC data source now works in `search_symbols`, `get_symbol_info`,
`add_schematic_component`, `batch_place_components`, `replace_component`, and
`update_symbols_from_library` when that data source uses a SQLite driver. No tool,
argument, setting, or response key changes.

Lookup order (user before system): on Windows, `HKEY_CURRENT_USER\Software\ODBC\ODBC.INI`
then 64-bit `HKEY_LOCAL_MACHINE\Software\ODBC\ODBC.INI`; on Linux and macOS, `$ODBCINI`
(or `.odbc.ini` in the account's home folder), then `odbc.ini` in `$ODBCSYSINI` (or `/etc`
or `/etc/unixODBC` on Linux, `/opt/homebrew/etc` on Apple-chip Macs, `/usr/local/etc` on
Intel Macs). Only `Driver` (containing `sqlite`, case-insensitive) and `Database` (a whole
path, without `%` on Windows) are read. The driver, database path, user name, and password
are never shown or logged; the `dsn` is shown unless it has `=`, `;`, `@`, or U+FFFD.

Refusals about a found entry say whether it is the user or system one. `get_symbol_info`,
`add_schematic_component`, and `replace_component` return refusals directly
(`file_not_found` with the `.kicad_dbl` in `error.path` for a missing database file;
`plan_blocked` below); `batch_place_components` puts them on the entry in `failures`
(returning `plan_blocked` when every entry is refused); `search_symbols` gives them as
text in `warnings`; `update_symbols_from_library` gives them as text in `errors`.

`plan_blocked` covers: name not found (listing where it looked, or a 32-bit-only system
entry on Windows); on Linux and macOS, `ODBCSEARCH` set to `ODBC_USER_DSN` or
`ODBC_SYSTEM_DSN` (unixODBC then reads only the user's or system's list; unset it, or name
`Driver` and `Database` in `connection_string`; other values are ignored, as unixODBC
does); a Linux system entry when both `/etc/odbc.ini` and `/etc/unixODBC/odbc.ini` exist,
even if only one holds the name (KiCad reads only one and Copperpour cannot tell which;
remove the file KiCad does not read, or name `Driver` and `Database` in
`connection_string`); a data source name containing U+FFFD (non-UTF-8 bytes in `odbc.ini`
would read the same); missing `Driver` or `Database`; another driver; a non-whole path (or
`%` on Windows); a `Database` path that is not valid Unicode text, or (for any
`.kicad_dbl` source) a database in write-ahead-log mode with an empty or absent `-wal`
file whose real file name, such as behind a symbolic link, is not valid Unicode text; an
unreadable `odbc.ini` (names the file and reason without falling through from the user
file); a line over 999 bytes in `odbc.ini` (unixODBC reads the rest as a new line; shorten
it; checked on the user file, and the system file when the user file has no entry); a
read-only user file (KiCad's ODBC manager ignores `Database` there; make it writable, or
use `connection_string`); or indented lines in a system `odbc.ini` that change the entry
(KiCad's unixODBC reads those only when the user file is not writable; remove leading
spaces or tabs). Indented lines in the user file are read as KiCad does, except when the
first section header of an `odbc.ini` is indented: KiCad's unixODBC and Copperpour both
skip that whole file (remove the spaces or tabs before it).

Limits: `DSN=` or `FILEDSN=` in `connection_string` (it must hold both `Driver` and
`Database` itself), a driver alias without `sqlite` in its name, other databases,
`ODBCINI`/`ODBCSYSINI`/`ODBCSEARCH` set for only one of KiCad or Copperpour, and system
files inside KiCad's Flatpak are not supported. On Linux, when only one of `/etc/odbc.ini`
and `/etc/unixODBC/odbc.ini` exists, Copperpour reads it even if KiCad's unixODBC was
built for the other path (KiCad then finds no data source, never another database).

### The `dblib_sources` setting names a database library's SQLite file (minor release)

Issue #139 (part 4). Server configuration (`copperpour.toml` or `settings.json`) now
accepts an optional `dblib_sources` table mapping a KiCad symbol-library nickname (exact
case) to its SQLite file path or SQLite ODBC connection string. All six database-library
tools (`search_symbols`, `get_symbol_info`, `add_schematic_component`,
`batch_place_components`, `replace_component`, `update_symbols_from_library`) read that
file instead of the `.kicad_dbl`'s `source`, without falling back; `.kicad_dbl` is still
read for tables, keys, fields, and number format. See
[Database library SQLite files](CONFIGURATION.md#database-library-sqlite-files).

For an invalid `dblib_sources` entry (naming `dblib_sources` as the fault),
`get_symbol_info`, `add_schematic_component`, and `replace_component` return
`plan_blocked` (relative path, non-SQLite driver, missing `Driver` or `Database`, or a
missing file behind `${KIPRJMOD}` or a KiCad path variable) or `file_not_found` (missing
file, naming `.kicad_dbl` in `error.path`); `batch_place_components` reports it on the
entry in `failures` (`plan_blocked` when every entry is refused); `search_symbols` reports
it as text in `warnings` while returning other libraries' matches;
`update_symbols_from_library` reports it as text in `errors`. Without an entry, refusals
about finding a database append a hint naming `dblib_sources` for that library. A
non-table or non-string `dblib_sources` prevents startup without quoting its value. TOML
configuration parse errors now report the line number and reason without printing the
faulty line, because any line can hold a password.

Callers parsing startup TOML errors should no longer expect the offending source line in
the message. Users who set `dblib_sources` must restart the server after changes and
verify the path matches what KiCad opens, since Copperpour does not compare the two.

### Schematic placement tools place SQLite database-library symbols (minor release)

Issue #139 (part 2). `add_schematic_component`, `batch_place_components`,
`replace_component`, and `update_symbols_from_library` now accept a SQLite
database-library row's `lib_id` (such as `Parts:Resistors/RES-001`) and embed the
flattened symbol KiCad builds from the row: value, footprint, fields, keywords, footprint
filters, and exclude-from settings. Mapped fields follow `visible_on_add` and `show_name`,
and `inherit_properties` keeps how an existing field is shown on the library symbol.
Multi-unit symbols work as for ordinary libraries: each unit is placed with `unit`, all
units of a row share one embedded symbol, and a missing unit is refused.

`update_symbols_from_library` reads the database row again and refreshes the embedded
symbol without changing placed symbols' own field text. For every library, not only
database libraries, placed symbols now also show a field's name when the library symbol
sets `(show_name yes)`, matching KiCad.

When a database library or row cannot be used, the refusal carries the same reason as
`get_symbol_info` instead of reporting only that the symbol could not be resolved:
`file_not_found` (missing or unreadable `.kicad_dbl`, or missing database file),
`malformed_file`, or `plan_blocked` (all other database refusals, a row naming another
database-library symbol, a key no row has where `get_symbol_info` returns
`invalid_argument`, or a `lib_id` spelling a key with a character a KiCad name cannot
hold, such as `TP:002` instead of `TP_002`, which `get_symbol_info` accepts; the refusal
names the `lib_id` to use). `add_schematic_component` and `replace_component` leave the
sheet unchanged; `batch_place_components` reports the refusal on that entry while still
placing valid entries (writing nothing when every entry is refused); and
`update_symbols_from_library` lists it in `errors` while refreshing other symbols and
keeping the refused symbol's embedded definition.

When the sheet already embeds `lib_id`, `add_schematic_component`,
`batch_place_components`, and `replace_component` reuse that embedded copy without reading
the database, as for ordinary libraries (the first two still refuse a disabled library).
They therefore still place it even when the database is unavailable or the row changed;
call `update_symbols_from_library` to read the row again.

Limits: if a table maps `footprint_filters` and a row's cell is empty, the symbol is
placed, but KiCad 10.0.9 and 11.0.0-rc1 ERC reports `lib_symbol_mismatch` because KiCad
keeps an empty filter entry a saved sheet cannot hold; fill the cell or leave the column
unmapped to avoid it. Other databases, `copy_symbol` and `add_power_symbol` with a
database `lib_id`, and builds without `dblib` remain unsupported.

Callers inspecting placement failures should handle `file_not_found`, `malformed_file`,
and `plan_blocked` for database-library `lib_id` values: `add_schematic_component` and
`replace_component` return those kinds directly; `batch_place_components` reports them per
entry in `failures` (and returns `plan_blocked` for the whole call when every entry is
refused, or `invalid_argument` when every entry is `invalid_argument`); and
`update_symbols_from_library` reports only the reason string in `errors`.

### `delete_component` types its refusals (minor release)

Issue #1779. `delete_component` returned `handler_error` for most failures. It now says
why the footprint was not deleted and whether the board changed:

| Cause | Before | Now |
|---|---|---|
| No footprint, or more than one, has `reference` | `handler_error` | `invalid_argument` (`error.field: "reference"`) |
| The board's footprints cannot be read in full before the delete | `handler_error` | `plan_blocked` |
| KiCad answers that it no longer holds the footprint (`IDS_NONEXISTENT`) | `handler_error` | `stale_target` |
| KiCad refuses the delete: `IDS_IMMUTABLE`, `IRS_DOCUMENT_NOT_FOUND`, `AS_BAD_REQUEST`, `AS_UNHANDLED`, `AS_UNIMPLEMENTED` or `AS_TOKEN_MISMATCH` | `handler_error` | `plan_blocked` |
| KiCad accepts the delete, but its reply does not say what happened to the footprint | `handler_error` | `ipc_outcome_unknown` |

`error.operation` is `delete_component` for these `plan_blocked` answers. For every row
but the last, `recovery.mutation_outcome` is `"none"`: correct the request or reload the
footprint list, then retry. After `ipc_outcome_unknown`, inspect the live board first.
None of these answers captures an issue report any more.

A busy or not-ready KiCad is unchanged: `plan_blocked` with `error.operation`
`live_board_request`. Callers that matched `handler_error` for a missing footprint
should match `invalid_argument`.

### `add_drc_exclusion` and `remove_drc_exclusion` edit the exclusions of a KiCad 11 board (minor release)

Two new tools in the `verification` toolset add or remove one DRC exclusion of a saved
board ([#33](https://github.com/Copperpour/Copperpour/issues/33)):

- `add_drc_exclusion` takes a finding's `rule`, `description` and item `uuid`s as
  `run_drc` returns them, and a `comment` with the reason it is accepted. Ask the user
  for that reason. When several findings that are not excluded yet agree in all three, the
  call is refused as `ambiguous_target`: pass one of the `candidates` as `candidate`.
- `remove_drc_exclusion` takes an `exclusion` as `list_drc_exclusions` returns it.

KiCad writes an added exclusion itself. Its headless API server runs the DRC on a private
copy of the project and saves the finding there as an exclusion, and that entry goes into
the project's `.kicad_pro` unchanged. A kicad-cli DRC of the board follows either edit. It
has to report the added exclusion's finding as newly excluded, and after a removal it must
exclude no finding that only the removed exclusion explains. Otherwise the answer is
`mutation_outcome_uncertain`: the project file has changed, so check it with
`list_drc_exclusions` before retrying.

Both tools need KiCad 11's kicad-cli (an older one is `unsupported_capability`), a board
that KiCad 11 has saved, and its project closed in KiCad. An open board is refused,
because in 11.0.0-rc1 its next DRC drops exclusions added over the API and restores
removed ones.

These findings are refused: one without items, such as `missing_footprint`; several that
KiCad cannot tell apart; and one whose exclusion KiCad cannot read back from its project,
because it has more than four items or is on the board itself or its drawing sheet.
One that depends on the project's path or git state, such as one on a text that shows
them, can be refused as `stale_target`, because KiCad checks a copy.

### `edit_footprint_pad` sets a pad's clearance and thermal relief (minor release)

`edit_footprint_pad` accepts `clearance`, `thermal_bridge_width` and
`thermal_gap` (mm) and `thermal_bridge_angle` (degrees), the last pad controls
of [#26](https://github.com/Copperpour/Copperpour/issues/26). With `match_all`
they apply to every matching pad. Calls without them work as before.

- **Lengths:** a number writes the pad's own override, and `0` is an override
  like any other value. `"inherited"` removes it, so the footprint's value or
  the board's rules (clearance) or the zone's value (width and gap) apply.
  Setting the width also replaces a legacy `thermal_width`.
- **Angle:** a number from 0 to 360, rounded to 0.0001. It is never inherited.
  KiCad's default is 45 for a circle pad, or a custom pad with a circle
  anchor, and 90 for any other; in a file of format 20211014 (KiCad 6) or
  older, it is 90 for every custom pad. As KiCad does, the file leaves out an angle
  equal to that default, judged by the shape the call leaves the pad with.
- **Refused** as `invalid_argument` on the argument, with nothing written: a
  negative length, one beyond the largest KiCad keeps, an angle outside the
  range, any other type, and a `clearance` of `0` in a file of format 20240201
  or older, where KiCad reads it as inherited.
- **Answer:** each setting given is reported as
  `{"previous": …, "current": …}`, read as KiCad reads the pad; pads that
  disagree give a list of the distinct pairs.

A pad stack's per-layer settings are unchanged. `create_footprint` does not take
these arguments: create the footprint, then edit its pads.

### `mutate_editor_selection` says when a change could not be read back (minor release)

Issue #1913. Once KiCad has the change, a failure to prove its result is no longer
reported like a refusal:

| Cause | Before | Now |
|---|---|---|
| The selection cannot be read back after the change | the read's own error, such as `unsupported_capability` or `stale_target` | `mutation_outcome_uncertain` |
| KiCad's answer to the change is lost or unusable | `stale_target` | `mutation_outcome_uncertain` |
| `clear` while an item Copperpour cannot decode is selected | `unsupported_capability` or `stale_target`, nothing cleared | the selection is cleared |

The error's `path` is the `document_path` of the call and its `reason` keeps the cause.
No file is changed. Read the selection with `get_editor_selection` before retrying; if
an item in it cannot be decoded, `clear` it. Like every `mutation_outcome_uncertain`,
the answer is captured as an issue report when capture is enabled.

After such a `clear`, `mutation.before` is `null`, because the earlier selection could
not be decoded. It is an object in every other successful answer.

`get_editor_selection`, `add` and `remove` still refuse a selection holding an item
Copperpour cannot decode, and `readback_mismatch` still means the selection was read
back and is not the one requested.

### `add_layer` and `set_board_stackup` accept KiCad 10's empty new-project board (patch release)

When KiCad 10 creates a new project, it writes a minimal `.kicad_pcb` stub containing
only `(kicad_pcb (version 20260206) (generator "pcbnew") (generator_version "10.0"))`
with no `(layers)`, `(general)`, or `(setup)` blocks until first save. Previously,
`add_layer` failed with `malformed_file` (`"No (layers) section found"`) and
`set_board_stackup` failed with `plan_blocked` (empty copper stack / missing `(setup)`
and `(general)` blocks).

Both tools now treat a missing `(layers)` section on a valid `(kicad_pcb ...)` file as
KiCad 10's default 24-layer (2-copper) table and write the default block on save;
`set_board_stackup` also creates missing `(general (thickness ...))` and `(setup ...)`
blocks. Boards that have a `(general)` block missing `(thickness)` or are not valid
`(kicad_pcb)` files remain refused. Callers need no changes.

### An empty `reference` no longer picks a footprint to change (minor release)

Issue #1926. A board can hold footprints whose own reference is empty, such as logos and
mounting holes. `move_component`, `rotate_component`, `flip_component`,
`align_components` and `duplicate_component` took an empty string as the name of one, on
a live board and, for the first three, in a closed board file. They now refuse it as
`invalid_argument`, with nothing written, as `delete_component` already did. `error.field`
is `reference`, or `references[i]` for `align_components`. `dry_run` calls are refused
too. `plan_bga_fanout`, which pooled the pads of every such footprint, refuses it the
same way. So do `place_decoupling_caps`, for `ic_reference` and each entry of
`capacitor_references` (`capacitor_references[i]`), and `refine_placement_force_directed`,
for each entry of `references` (`references[i]`).

To flip such a footprint, pass its `kiid` with `reference: ""`. To move, rotate, align or
duplicate one, give it a reference in KiCad first. `find_component` still finds it by an
empty reference and reports its KIID.

### `export_gerber` and `export_manufacturing_package` can clear silkscreen from pads with `subtract_soldermask` (minor release)

Both tools take an optional `subtract_soldermask`, `false` by default. With `true`,
the silkscreen is cleared wherever the solder mask is open, as KiCad's "Subtract
soldermask from silkscreen" plot option does. Only the silkscreen files change, and
the mask layers don't have to be among the exported ones.

The setting saved in the board by KiCad's Plot dialog is not used, as before:
`kicad-cli` ignores it for these exports. Pass `subtract_soldermask: true` for a
board that relies on it.

`export_gerber`'s response and the `gerber` entry in
`export_manufacturing_package`'s `files_generated` gain `subtract_soldermask`.
Without the argument, the exported files are unchanged.

### `export_manufacturing_package` refuses assembly without its input files and names the failed steps (minor release)

Issue #1571. `include_assembly` defaults to true, and an assembly package needs a
BOM. Without `schematic`, `export_manufacturing_package` used to export the other
files and then return a reportable `handler_error` for an incomplete package. It now
returns `invalid_argument` with `error.field` `schematic`. When the file that
`schematic` or `jlcpcb_cpl_corrections_path` names does not exist, an assembly
package now returns `file_not_found` with that path (`error.path`). None of these
refusals exports or writes anything or is reported as an issue.
`generate_jlcpcb_order_link` builds the same package, so an assembly order with a
missing input file returns the same `file_not_found` instead of `plan_blocked`.

A package left incomplete by a failed export still returns `handler_error` with its
files and warnings. Its `message` and `error.reason` now name the steps that failed,
for example `the package is incomplete (failed: drill_export): resolve its warnings
and export again`. The steps are `gerber_export`, `drill_export`, `position_export`,
`orientation_evidence`, `bom_export`, `hand_fitted_bom`, `bom_validation` and
`bom_cpl_mismatch`. Successful responses are unchanged.

Callers that want only Gerbers and drill files pass `include_assembly: false`; for
positions without a BOM, call `export_position_file`. Callers that compared
`message` with its earlier fixed text should branch on `complete` and `error.kind`.

### `export_pdf` and `export_svg` refuse bad input with specific error kinds (minor release)

Issue #1776. These expected failures of `export_pdf` and `export_svg` used to return a
reportable `handler_error`. They now return a specific `error.kind`, keep KiCad's text in
the message, and are not captured as issue reports:

| Cause | `error.kind` |
|---|---|
| `board` does not exist | `file_not_found` |
| `board` is empty, a directory or not a valid path | `invalid_argument`, field `board` |
| `board` is malformed, or `kicad-cli` cannot load it | `malformed_file` |
| `board` cannot be read for lack of permission, or `kicad-cli` is not installed | `plan_blocked` |
| `layers` has a name KiCad does not know or a layer the board does not have | `invalid_argument`, field `layers` |
| `output` names a directory or cannot be written, or another program holds the file | `invalid_argument`, field `output` |

A `kicad-cli` failure that none of these explain is still a `handler_error`.

`export_svg` now writes to a temporary folder beside `output` and moves the finished file
into place, as `export_pdf` already did. A failed export leaves the previous SVG unchanged,
and a run in which `kicad-cli` reports success but writes no SVG is an error.

Without `layers`, `export_pdf`, `export_svg` and `export_gerber` now also accept the board
KiCad writes for a new project, which has no `(layers)` table, and use KiCad's default
layers. `export_gerber` returns the same `board` refusals, except when only `kicad-cli`
finds the fault. `export_schematic_pdf` also returns `invalid_argument` for `output` when another
program holds the previous PDF, and for a `schematic` or `output` file name the system
does not allow. Callers that matched `handler_error` for these causes
should branch on `error.kind`.

### Exports refuse unknown layers and layers the board does not have (minor release)

Issue #1831. `export_pdf`, `export_svg`, `export_gerber` and `export_dxf` now refuse the
whole call when `layers` contains a name KiCad does not know, or a layer the board does not
have. The refusal is `invalid_argument` on `layers`, names every such layer, lists the
board's layer table, and nothing is written.

| `layers` on a two-layer board | Before | Now |
|---|---|---|
| `["F.Cu", "F.Silk"]` (mistyped) or `["F.Cu", "In20.Cu"]` with `export_pdf`, `export_svg` | success; the file had only `F.Cu`, the response listed both | `invalid_argument` |
| the same with `export_gerber` | `handler_error` | `invalid_argument` |
| the same with `export_dxf` | success; `files` had only the `F.Cu` file | `invalid_argument` |
| `["F.Cu", "User.9"]`, a layer the board does not enable, with `export_pdf`, `export_svg`, `export_dxf` | success; plotted | `invalid_argument` |

A caller that passes one fixed layer list for every board has to leave out the layers a
board does not have. The refusal's message lists the ones in its layer table. Omitting
`layers` still selects from the board's own layers, except in `export_dxf`, which requires
the argument and now also refuses an empty list.

The check accepts every kind of name `kicad-cli` does: canonical names, the board's own
names, the names KiCad shows (`F.Silkscreen`) and groups such as `*.Cu`. A group needs at
least one of its layers on the board.

With `layers` given, a board Copperpour cannot read is now `malformed_file` in all four
tools before `kicad-cli` runs. `export_dxf` also returns the typed `board` refusals the
others have, except when only `kicad-cli` finds the fault, and a `handler_error` when
`kicad-cli` writes no file for layers the board has.

Boards from before KiCad 6 mark a hidden layer with a bare `hide`. Tools that return a
layer's `user_name` no longer report that flag as its name.

### Footprint graphics tools read ellipses and curves (minor release)

Issue #1948. `get_footprint_info` with `include_graphics` left KiCad 11's ellipses and
elliptical arcs (`fp_ellipse`, `fp_ellipse_arc`) and Bézier curves (`fp_curve`) out of
`graphics`, and `set_footprint_graphics` kept them on a layer it reported as replaced or
cleared. Neither said so. Now:

- `get_footprint_info` lists them, and `graphic_count` counts them. Their own keys are:
  - `ellipse`: `center`, `major_radius_mm`, `minor_radius_mm`, `rotation_degrees` (the
    major axis' angle from +x towards +y) and `fill`.
  - `ellipse_arc`: the same without `fill`, and `start_angle_degrees` and
    `end_angle_degrees`. As in KiCad's file, these two are angles of the ellipse's
    parameter, not directions from its center.
  - `curve`: `points`, which are its start, two control points and end.
- `fill` can also be `hatch`, `reverse_hatch` or `cross_hatch`. A hatched rectangle,
  circle or polygon used to refuse the whole listing. `graphics` items still take only
  `none` and `solid`, so replacing a hatched shape drops its hatch.
- `set_footprint_graphics` selects ellipses, elliptical arcs and curves by `layer` and by
  `item_id`, and `matched_count` counts them. A `replace` or `delete` by `layer` now
  removes them. As for the others, it is refused when one is in a group, and replacing one
  that opens the solder mask needs `solder_mask` on each new shape.

No `graphics` item writes an ellipse or a curve. To keep one while changing the rest of
its layer, replace or delete the layer's other graphics by `item_id`, which needs them to
have an ID.

### Footprint 3D model comparison treats `-0` as `0` (patch release)

`update_footprints_from_library` planned a `models` change for footprints whose library
3D model contained `-0` in its vectors, such as the stock
`Connector_Coaxial:U.FL_Hirose_U.FL-R-SMT-1_Vertical` with `(rotate (xyz -0 -0 -0))`
([#1812](https://github.com/Copperpour/Copperpour/issues/1812)).

- **3D model comparison:** `Footprint3DModel` items are now decoded and re-encoded before
  comparing, so `-0` and `0` in offset, scale, and rotation are treated as equal. Any
  actual change to offset, scale, or rotation is still planned.
- **Plan revision:** the planner tag goes from `footprint-refresh-plan-v7` to
  `footprint-refresh-plan-v8`. A dry-run `plan_revision` from an earlier build is refused
  as `stale_plan_revision` (`status: "conflict"`) before any write; rerun the dry run
  before applying.

What is sent to KiCad, tool arguments, and response fields do not change.

### Footprint pads and rule areas match after KiCad rounding (patch release)

`update_footprints_from_library` planned false `pads` and `rule_areas` changes for
footprints placed at angles that are not multiples of 90 degrees
([#1811](https://github.com/Copperpour/Copperpour/issues/1811)). On KiCad 11, applying
a false `pads` change could also end as `mutation_outcome_uncertain` because KiCad holds
the pad 1 nm from the position sent.

- **Pads:** KiCad stores pad positions in whole nanometres in the footprint's frame when
  saving (KiCad 10 and 11) and in memory on KiCad 11. Both planning and post-apply
  readback now accept a footprint's pads where the library puts them or where up to 10
  of KiCad's own roundings leave them. Saving and reopening a board is one rounding on
  KiCad 10 and two on KiCad 11, each of at most 1 nm per axis.
- **Rule areas (KiCad 11):** when KiCad 11 loads a KiCad 10 board, it converts rule-area
  corners into the footprint's frame with the same rounding. Planning now compares
  KiCad 11 rule areas after that rounding, while post-apply readback stays exact.
- **Limits:** a pad that KiCad has moved more than 10 nm from its library place, by many
  saves near a right angle, is planned again. False changes can also still be planned for
  a footprint turned more than once in KiCad 10 through angles that are not multiples of
  90 degrees.
- **Plan revision:** the planner tag changes from `footprint-refresh-plan-v8` to
  `footprint-refresh-plan-v9`. A dry-run `plan_revision` from an earlier build is refused
  as `stale_plan_revision` (`status: "conflict"`) before any write; rerun the dry run
  before applying.

What is sent to KiCad, tool arguments, and response fields do not change.

### `duplicate_component` and the footprint graphic tools type their refusals (minor release)

Issue #1794. `duplicate_component`, `list_board_footprint_graphics` and
`edit_board_footprint_graphic` returned `handler_error` for a request Copperpour itself
refused on the live board. They now say what was wrong with it:

| Cause | Before | Now |
|---|---|---|
| No footprint has `reference` | `handler_error` | `invalid_argument` (`error.field: "reference"`) |
| `duplicate_component`: a footprint already has `new_reference` | `handler_error` | `invalid_argument` (`error.field: "new_reference"`) |
| `edit_board_footprint_graphic`: the footprint has no graphic `uuid`, or the graphic cannot take the new outline | `handler_error` | `plan_blocked` |

Messages and `recovery` are unchanged: `recovery.mutation_outcome` is `"none"`, so
correct the request and send it again. These answers no longer capture an issue report.

Failures KiCad reports, a busy or not-ready KiCad and unknown outcomes are unchanged.
Callers that matched `handler_error` for a missing footprint should match
`invalid_argument`.

### Four more tools that move footprints type KiCad's refusal (minor release)

Issue #1922. When KiCad refused the live update of `move_component`, `rotate_component`,
`align_components` or `repeat_layout`, the answer was `handler_error` with
`recovery.mutation_outcome: "unknown"`, although nothing was applied. It is now
`plan_blocked` with `mutation_outcome: "none"`, as `set_component_placements` answers. The
refusals are `AS_BAD_REQUEST`, `AS_UNHANDLED`, `AS_UNIMPLEMENTED`, `AS_TOKEN_MISMATCH`, a
request status such as `IRS_DOCUMENT_NOT_FOUND`, and an item status such as
`ISC_IMMUTABLE` or `ISC_INVALID_DATA`.

Address KiCad's reason in `error.reasons`, then retry. No issue report is captured. The
message text is unchanged, except that `align_components` now words it as the other three
do: "KiCAD rejected the alignment over IPC: …. The board file was not modified …".

These stay `handler_error`: an answer that does not explain itself (`AS_TIMEOUT`,
`ISC_UNKNOWN`), a read KiCad refuses before the write, outside the copper check, a commit
it does not open, and routing copies or removals it refuses item by item in
`repeat_layout`. A refused read of the copper check is still `plan_blocked`. An
unconfirmed drop, and a refused read-back of the footprints, are still
`ipc_outcome_unknown`. A busy or not-ready KiCad is unchanged.

### `get_board_info` reports the open board's page on KiCad 11 (minor release)

`get_board_info` read `paper` and `paper_size_mm` from the saved file even when
KiCad had the board open, so an unsaved change in Page Settings was missing. On
KiCad 11 they now come from the open board, and `sources.paper` is `ipc`. The
names and units are the same as before.

KiCad 10's API has no page settings. There the values still come from the saved
file, with `sources.paper` as `saved_board`, or `unavailable` and null values
when that file cannot be read. If KiCad fails to answer for another reason, the
call returns the error, as it does for the title block, layers and nets.

The new `portrait` field gives the page's orientation from the same source, as
`set_board_page` reports it. A custom (`User`) page is portrait when it is
taller than it is wide.

### `get_footprint_info` lists a footprint's attributes (minor release)

`get_footprint_info` now always returns `attributes`, the words of the file's `(attr …)`
block as written, such as `["smd", "exclude_from_bom"]`, or an empty array when it has
none. `set_footprint_metadata`'s `attributes` replaces the whole list, so to add or remove
one attribute, read the list here, change it and pass it back.

A footprint saved by KiCad 11 can list `exclude_from_sim`, which `set_footprint_metadata`
does not accept: passed back, it is refused as `invalid_argument`; left out, it is dropped
with a warning.

### `get_installation_info` recognises KiCad PCM `python` manifests (patch release)

`get_installation_info` previously classified a KiCad Plugin and Content Manager (PCM)
install as `"kicad_pcm"` only when the sibling `plugin.json` declared
`"runtime": {"type": "exec"}`. Because Copperpour's shipped KiCad 10 `plugin.json`
declares `"runtime": {"type": "python"}` for `settings_launcher.py`, PCM installations
were reported as `"unknown"`.

`get_installation_info` now accepts both `"python"` and `"exec"` for `runtime.type`
when verifying the sibling `plugin.json` manifest. Callers checking
`installation.source` now receive `"kicad_pcm"` on current PCM installs; no input
changes are required.

### Homebrew installs register the stable `bin/copperpour` path (patch release)

On Linux, `current_exe()` resolves the Homebrew `bin/copperpour` symlink to the
versioned keg path (`<prefix>/Cellar/copperpour/<version>/bin/copperpour`). The
Settings page "Install Copperpour MCP" button and `copperpour init` registered
that versioned path, so `brew upgrade` (which removes the old keg) left
registrations and hooks pointing at a missing file.

`registered_executable()` now maps a Homebrew Cellar path back to the stable
`<prefix>/bin/copperpour` symlink. New registrations and hooks name the stable
path, which Homebrew keeps updated across upgrades. A keg that `bin/copperpour`
does not point to, because it is unlinked or another version is linked, keeps its
Cellar path. `copperpour uninstall` removes hooks written with either path.

If you registered Copperpour MCP before this fix, your MCP client configuration
still names the old versioned keg path. Replace the `command` in your MCP client
config (for example `.mcp.json` or `~/.claude.json`) with
`<prefix>/bin/copperpour` (for example `~/.linuxbrew/bin/copperpour` on Linux or
`/opt/homebrew/bin/copperpour` on macOS ARM). Then rerun `copperpour init` to
refresh the hooks; `init` updates hooks only, not the MCP client registration.

### `audit_manufacturing` and `validate_for_manufacturing` use JLCPCB's published minimum track widths (minor release)

For `fab_house: "jlcpcb"`, the default, both tools compared the project's minimum
track width with 0.127 mm on every board, so they reported an error for boards JLCPCB
builds. They now use the 1 oz minimums on JLCPCB's capabilities page
(<https://jlcpcb.com/capabilities/pcb-capabilities>, read on 2026-12-25):

| Copper layers | Before | Now |
|---|---|---|
| 1 or 2 | 0.127 mm | 0.10 mm |
| more | 0.127 mm | 0.09 mm |

A board whose minimum track width is between the two no longer gets an error from
either tool, so `validate_for_manufacturing` can return `READY` for it. The tools
don't read the copper weight: JLCPCB needs wider tracks in 2 oz copper and heavier.
To keep a stricter limit, set it as the board's minimum track width in KiCad and run
DRC. The other fab houses' limits are unchanged.

### Child-sheet exports and renders on KiCad 11 (minor release)

KiCad 11's `kicad-cli` refuses a schematic that is a sheet of a larger project. On KiCad
10 nothing changes: no tool takes this path unless `kicad-cli` refused the sheet.

- `export_schematic_svg`, `export_schematic_pdf`, `render_schematic_png`,
  `get_schematic_view`, `set_visual_baseline`, `compare_visual_baseline` and
  `snapshot_project` plot a refused sheet from its project's root, as does the schematic
  viewer. SVG and PDF hold the sheet and the sheets below it (PDF with
  `all_sheets: false`: only the sheet's page), with KiCad 10 SVG file names, and use the
  project's references, page number and title block. A sheet placed more than once is
  plotted at its first placement in page order. The response adds `plotted_from_root`
  (`root`, `page`, `other_pages`); the key is absent when `kicad-cli` took the sheet.
- `export_bom`, `generate_netlist` and `export_netlist` return `invalid_argument` naming
  the project's root and write nothing: from the root they cover the whole project.
- Plots return `invalid_argument` when no project places the sheet, its project has
  several top-level sheets, or a needed page number is missing or repeated, and
  `conflict` naming candidate roots when ownership is ambiguous. Previously these failed
  on KiCad 11 with `malformed_file` or `handler_error`; a sheet KiCad cannot load still
  gives `malformed_file` from the tools that did so before.

Pass the root schematic to `export_bom` (with `${SHEETPATH}` in `fields` for one sheet's
parts), `generate_netlist` and `export_netlist`. After upgrading from KiCad 10 to 11,
set child-sheet visual baselines again: the title block and possibly references change.

### Footprint files saved by KiCad 11 are read and edited (patch release)

KiCad 11 saves a library footprint as `(kicad_footprint_lib (version …) …
(footprint "NAME" …))`. Copperpour refused such a file, or read no pads, fields
or models from it. These tools now take it:

- `set_footprint_metadata`, `set_footprint_graphics`, `set_footprint_models`,
  `set_footprint_rule_areas`, `edit_footprint_pad` and `rename_footprint` edit
  the footprint inside and keep the form the file has. KiCad 10 cannot load the
  new form, so a file in the older form is not converted.
- `get_footprint_info` and `create_3d_model` read it.
- `place_component`, `place_component_array`, `duplicate_component`,
  `add_mounting_hole`, `update_footprints_from_library`,
  `repair_corrupted_footprints` and `update_pcb_from_schematic` place, refresh
  or repair from it. A pre-6.0 `(module …)` footprint can be placed when
  `kicad-cli` is KiCad 11's.
- `upgrade_library` with KiCad 11's `kicad-cli` can compare and replace the
  footprints of a `.pretty` library, which KiCad 10 then cannot load.

Arguments and response fields do not change.

### Footprints that match their library plan no change on KiCad 11 (patch release)

`update_footprints_from_library` planned `graphics` or `metadata` changes on
KiCad 11 for footprints that already had their library's
([#1755](https://github.com/Copperpour/Copperpour/issues/1755)).

- **Rectangles:** KiCad 11 reports the corners of an upright footprint rectangle
  sorted, whatever the footprint's side and angle. The refresh now compares a
  rectangle whichever way its corners are given, as KiCad's library check does.
- **Texts and custom fields:** KiCad 11 rounds the position of a footprint's text
  when it loads a KiCad 10 board, by up to 3 nm at angles other than 0°, 90°, 180°
  and 270°. The refresh now takes a text within 3 nm of its place, on each axis,
  as being there.
- **Plan revision:** the planner tag goes from `footprint-refresh-plan-v6` to
  `footprint-refresh-plan-v7`. A dry-run `plan_revision` from an earlier build is
  refused as `stale_plan_revision` (`status: "conflict"`) before any write; rerun
  the dry run before applying.

A rectangle that differs in size or place, or a text moved further than that, is
planned as before. Arguments and response fields do not change.

### Footprint rule areas stay in place on KiCad 11 (patch release)

KiCad 11 sends and takes the outline of a zone a footprint owns in the
footprint's frame. Copperpour treated it as board coordinates, as KiCad 10 has
it, and reported success while the rule area landed elsewhere. On KiCad 11 and
its 10.99 development builds:

- `move_component`, `rotate_component`, `set_component_placements`,
  `align_components`, `repeat_layout` and `transform_pcb_items` leave a
  footprint's rule areas where they are on the footprint.
- `update_footprints_from_library`, `place_component`,
  `place_component_array`, `duplicate_component` and
  `update_pcb_from_schematic` write them in the footprint's frame.
  `update_footprints_from_library` no longer plans `rule_areas` for every
  footprint that has one.
- `plan_zone_stitching` and `plan_edge_stitching` read them where they are on
  the live board.

Arguments, response fields and results on KiCad 10 do not change. For a
footprint that owns a zone, these tools now ask KiCad its version before they
send that footprint; if KiCad does not answer, the call fails.

A board changed this way by an earlier release still has the misplaced rule
areas. Run `update_footprints_from_library` on its footprints to put the
library's rule areas back.

### `rename_schematic_net_label` joins nets as the running KiCad does (minor release)

A wire can carry several names, of which KiCad chooses one. KiCad 10 can join wires by a
name one of them carries but did not choose, and KiCad 11 no longer does in two cases:

- a global label on one sheet does not reach a local label of its name on another sheet;
- a sheet pin does not join a label of its name on its own sheet unless a wire connects
  them.

When the server's `kicad-cli` is KiCad 11 (or a 10.99 nightly), the merge and split check
now follows these rules. A rename that merges or splits nets only on KiCad 10 is no longer
refused with `plan_blocked`, nor listed in `merged` or `split`. A rename that joins two
nets KiCad 10 had already joined this way is now a merge, refused unless `allow_merge`. On
KiCad 10, or when the version is unknown, the check is unchanged.

Arguments and response keys are unchanged. When a project is also opened in KiCad 10,
check the rename against a server that runs KiCad 10, where the same labels can still
join nets.

### Live queries list KiCad 11 ellipses, and `transform_pcb_items` refuses them (patch release)

Copperpour's KiCad 10 protocol cannot read the geometry of an ellipse or elliptical arc on
a board open in KiCad 11 ([#1900](https://github.com/Copperpour/Copperpour/issues/1900)).

- `query_pcb_items` failed with `handler_error` wherever on the board the ellipse was,
  unless `kinds` or another filter left it out. It now lists the ellipse in `graphics`
  with `shape: null` and no points, and the other items as before. The ellipse is held
  against the region by KiCad's box of it, so with `match: "intersecting"` a region in a
  corner of that box, or inside an unfilled ellipse, lists it too. `geometry: true` adds
  the box.
- `transform_pcb_items` answered ok with `unchanged: true` and left the ellipse in place.
  It now answers `plan_blocked` in the dry run already, and so does a selection or a group
  that holds one. Leave the ellipse out of the selection, or make the move in KiCad.

Boards without such graphics are not affected.

### Project-scope connectivity names symbol pins under KiCad 11 pin maps (minor release)

KiCad 11's netlist names the footprint pad, not the symbol pin, when a symbol has a
pin-to-pad map. `get_pin_connections`, `get_pin_net_name`, `get_component_nets`,
`get_net_connections`, `get_net_components` and `find_single_pin_nets` with
`scope: "project"` used to report that pad as `pin`, or refuse with `plan_blocked`
when the pads were not the symbol's pin numbers. Sheet scope and KiCad 10 projects are
unchanged.

- `pin` is now always the symbol pin, so `pin_number` queries take the same numbers as
  sheet scope. A row whose pad differs adds `pad`, the footprint pad from KiCad's
  netlist.
- Copperpour resolves each placed symbol's `pin_map_override` (named map, identity, the
  library map for its Footprint, delegation to unit 1, per-pin edits) as eeschema does
  for the default variant. The pads must still match the export exactly, otherwise the
  call returns `plan_blocked` saying the netlist pad coverage differs.
- An unknown pin map mode or a malformed edit or entry returns `malformed_file`. A
  Footprint field with a text variable on a symbol whose library maps pins per footprint
  returns `plan_blocked`, because its map cannot be known without KiCad.
- Several symbol pins mapped to one pad each get a row on that pad's net. If those pins
  are on different nets, the pad is shorted and every project-scope query on the
  schematic returns `plan_blocked` naming the repeated pad.
- `find_single_pin_nets` still counts exported pads, and its `pin_count` counts rows, so
  a net whose only pad serves two symbol pins is listed with `pin_count` 2.

### `get_editor_selection` and `mutate_editor_selection` read KiCad 11 schematic items (patch release)

On KiCad 11, both tools answered `unsupported_capability` when anything but a label was
selected in the schematic editor. `mutate_editor_selection` could answer so after KiCad
had already changed the selection, when the change itself selected such an item. They
now report every selected item that has a KIID, with these `object_type` values:

- `schematic_line` for a wire, bus or graphic line, as before the KiCad 11 rename
- `schematic_symbol`, `schematic_pin`, `schematic_sheet`, `schematic_sheet_pin`
- `schematic_junction`, `schematic_no_connect`, `schematic_bus_entry`
- `schematic_text`, `schematic_text_box`, `schematic_table`, `schematic_table_cell`
- `schematic_shape`, `schematic_image`, `schematic_rule_area`, `schematic_group`

A selected field (a symbol's reference or value, for example) or ERC marker still fails
the whole call with `unsupported_capability`, because KiCad sends it without a KIID of its
own. For a field, select the symbol, sheet or label that owns it instead; deselect an ERC
marker in the editor. Callers need no change. KiCad 10 is unaffected.

### Sheet moves and splits accept KiCad 11 pins that share a pad (patch release)

When a KiCad 11 pin map puts several pins of a symbol on one pad of the same net, KiCad
writes that pad into the netlist once per pin. `move_schematic_objects_between_sheets`
and `apply_schematic_split` returned `plan_blocked` ("Repeated pin in KiCad netlist")
for every change in such a project, even when that symbol was not part of it.

They now accept the repeated pad and require KiCad to list it as many times after the
change as before. A change that disconnects one of those pins is still refused, and so
is any change in a project where one pad is on two nets. Arguments and responses are
unchanged. Callers can retry a change that was refused for this reason.

### Silkscreen text thickness settings follow KiCad 11's names (patch release)

KiCad 11 renamed `min_text_thickness` to `min_silk_line_width`, the `text_thickness` DRC
check to `line_width` (extending both to silkscreen graphics), and the `.kicad_dru`
`text_thickness` constraint to `line_width` while still reading `text_thickness`. Before
this change, `get_design_rules` returned `null` for `min_text_thickness` in a KiCad 11
project, and `set_design_rules` and `set_drc_severity` reported success while KiCad 11's
DRC ignored the value. Any value set that way on a KiCad 11 project must be set again.
KiCad 10 projects keep their keys.

- `get_design_rules` and `set_design_rules`: `min_text_thickness` reads and writes
  `min_silk_line_width` when `board.design_settings.meta.version` >= 4 (`changed` reports
  `min_silk_line_width = ...`). Setting it in a section without `meta` records
  `meta.version` 2 (listed as `meta.version = 2`) even if the value is already there, so
  KiCad 11 migrates it; a repeat writes nothing. Keep passing `min_text_thickness`.
- `set_drc_severity`: accepts `text_thickness` or `line_width` (even when a KiCad 11 file
  does not list `line_width`), writing the key the project's schema reads (`line_width`
  for version >= 4, `text_thickness` otherwise). In a section without `meta`, writing
  `text_thickness` records `meta.version` 2 (`changed: true`) even if the severity is
  already there; a repeat writes nothing. Naming both in one call is refused with
  `invalid_argument`. A reply entry adds `key` only when it differs from the name passed.
- `set_custom_rule`, `list_custom_rules`, `delete_custom_rule`, `set_layer_constraints`,
  and Specctra export/routing: `set_custom_rule` accepts `line_width` and writes
  `text_thickness`, which KiCad 10 and 11 both read. A `.kicad_dru` containing
  `line_width` is no longer a parser fault.
- `run_drc`: `rules` still filters by exact name; pass `line_width` on KiCad 11.

### Custom pads from KiCad 6 and older footprints keep KiCad's 90° spoke angle (patch release)

In a footprint file of format 20211014 (KiCad 6) or older, KiCad gives a custom
pad without a `thermal_bridge_angle` a thermal spoke angle of 90°, whatever its
anchor. The tools that build a footprint from its library over KiCad's API sent
45° for such a pad with a circle anchor or no `options`, which turned its spokes
in a zone. They now send 90°, and placement into a closed board file
(`place_component`) now states 90° on such pads too by writing
`(thermal_bridge_angle 90)` when the board's format is newer than 20211014
([#1764](https://github.com/Copperpour/Copperpour/issues/1764),
[#1790](https://github.com/Copperpour/Copperpour/issues/1790)).

- **Changed:** live placement (`place_component`, `place_component_array`),
  closed-board placement (`place_component`, and `add_mounting_hole` though
  stock mounting holes have no custom pads) into boards newer than format
  20211014, footprints `update_pcb_from_schematic` adds or replaces,
  `update_footprints_from_library` and `repair_corrupted_footprints`.
- **Closed boards:** `(thermal_bridge_angle 90)` is written only when the board's
  format is newer than 20211014 (including on older rect-anchored custom pads
  without an angle, whose effective angle stays 90°); older boards are left
  without it because KiCad already gives 90° there and KiCad 6 cannot read the
  token. Boards already written keep what they have.
- **Refresh:** `update_footprints_from_library` compares with 90° too, so it
  plans a pad change for a footprint placed with 45° and none for one that
  already has 90°. It still skips a footprint file with a `tedit`, which KiCad 6
  itself always writes, as does a replacement by `update_pcb_from_schematic`.
- **Unchanged:** pads that state an angle, other pad shapes, the effective 90°
  angle of custom pads with a rect anchor, and files of format 20211015 or
  later.
- **Plan revision:** `update_footprints_from_library` bumps its planner tag
  from `footprint-refresh-plan-v5` to `footprint-refresh-plan-v6`. A dry-run
  `plan_revision` from an earlier build is refused as `stale_plan_revision`
  (`status: "conflict"`) before any write; rerun the dry run before applying.

Any pending `update_footprints_from_library` dry-run plan from an earlier build
must be rerun; no other call needs to change.

### Global library tools use the running KiCad's settings folder (patch release)

Tools that read or write KiCad's global library tables, path variables or library
overrides use the settings folder of the version `kicad_cli` reports: `10.0` for
10.0.8. They took the newest `MAJOR.MINOR` folder before, so a `10.99` folder left
by a removed nightly hid the stable KiCad's global libraries, and placing a
`Device` symbol was refused with `plan_blocked`. The newest folder is still used
when `kicad_cli` reports no version, including a blank `kicad_cli`, which
disables the CLI.

If the matching folder does not exist, the global tables are empty until KiCad or
a global `register_*_library` call creates it. Other versions' folders are not read.

With both a stable KiCad and a nightly installed, set `kicad_cli` to the one you
work in. Libraries that an earlier release registered in the newer folder are not
moved: register them again.

### KiCad version checks no longer block first-run settings import (patch release)

Version-only `kicad-cli` checks (at server startup, in `get_installation_info`, during
settings-folder lookup, and in `add_drc_exclusion` / `remove_drc_exclusion`) now point
`KICAD_CONFIG_HOME` at a temporary folder that is removed afterward. They no longer write
a default `kicad_common.json` that skips KiCad's first-run settings-import offer.

Callers need to do nothing. Work commands such as ERC, DRC, and exports still use the
user's KiCad settings folder for library tables and path variables, so running one before
opening a new KiCad still loses the offer.

### 19 library tools move to `symbol_editing` and `footprint_editing` (minor release)

Two new toolsets hold the tools that author symbols and footprints. Tool names, arguments
and behavior are unchanged, and every existing toolset name stays.

| Tools | Old toolset | New toolset |
|---|---|---|
| `create_symbol`, `delete_symbol`, `set_symbol_properties`, `edit_symbol_pin` | `library` | `symbol_editing` (new) |
| `rename_symbol`, `edit_symbol_pins`, `delete_symbol_pin`, `add_symbol_pin`, `derive_symbol`, `copy_symbol`, `set_symbol_graphics` | `library_maintenance` | `symbol_editing` (new) |
| `create_footprint`, `edit_footprint_pad`, `set_footprint_graphics`, `set_footprint_metadata`, `set_footprint_models` | `library` | `footprint_editing` (new) |
| `rename_footprint`, `delete_footprint`, `set_footprint_rule_areas` | `library_maintenance` | `footprint_editing` (new) |

`library` keeps search, listing, inspection and registration. `library_maintenance` keeps
`upgrade_library`, `unregister_symbol_library` and `unregister_footprint_library`.

Load the new toolset before calling a moved tool by name. A client that loads only the
old one gets `toolset_not_loaded`, which names the new toolset. `call_tool`,
`auto_load_toolsets` and `eager_toolsets` need no change.

### Library footprint tools read KiCad 11's ellipses (patch release)

KiCad 11 can draw ellipses and elliptical arcs in a footprint (`fp_ellipse`,
`fp_ellipse_arc`). Three tools that read a library `.kicad_mod` left them out without
saying so. No argument or response key changes, but the answers for such footprints do:

- `get_footprint_info` reports `has_courtyard: true` when the courtyard is drawn with
  them. It reported `false`.
- `create_3d_model` with `body.footprint_path` refuses an outline that has one with
  `invalid_argument`, as it does circles and arcs, and writes no file. It sized the body
  from the other shapes on F.Fab, or from the courtyard when there were none. Pass
  `width_mm` and `length_mm` for these footprints.
- `upgrade_library` counts them when it compares a footprint with its upgraded copy. An
  upgrade that loses one, or moves it to another layer, is now reported in `differences`
  and refused with `plan_blocked`.

### `list_drc_exclusions` supports KiCad 11 exclusions (minor release)

`list_drc_exclusions` previously refused projects with KiCad 11 DRC exclusions as
`malformed_file` ([#33](https://github.com/Copperpour/Copperpour/issues/33)). It now
parses the `{"marker": {...}, "comment": "..."}` entries KiCad 11 saves under
`board.design_settings.drc_exclusions` in `.kicad_pro`.

For KiCad 11 entries:

- `exclusion` holds the stored `marker` object directly, from which KiCad 11 can omit
  `error_type`. KiCad 10 entries still return the key string, so callers reading
  `exclusion` should handle both objects and strings.
- `comment` holds the stored comment string, or `""` when KiCad omitted an empty comment.
- `finding_indexes` for an `unconnected_items` exclusion lists only findings with matching
  items, reflecting KiCad 11's matching rules. KiCad 10 keys keep their existing matching
  until KiCad 11 has saved the board, and are then matched on their items too.

Tool arguments, and responses for a board that KiCad 10 saved, are unchanged.

The tool remains read-only. `add_drc_exclusion` and `remove_drc_exclusion` edit the
exclusions of a board that KiCad 11 has saved; KiCad 10 provides no supported API for it.

### `list_net_lengths` reads decimal commas and refuses with specific error kinds (minor release)

Issue #1774. With KiCad set to a language that writes a decimal comma, such as German or
French, `list_net_lengths` could not read the lengths and failed with a reportable
`handler_error`. It now returns them.

These expected failures also returned `handler_error`. They now return a specific
`error.kind` with the cause and what to do, and are not captured as issue reports:

| Cause | `error.kind` |
|---|---|
| `kicad-cli` cannot load `board`, for example one saved by a newer KiCad; its text is in the message | `malformed_file` |
| `kicad-cli` is not installed | `plan_blocked` |
| `board` leads through a file, as in `notes.txt/board.kicad_pcb` | `file_not_found` |
| `board` is empty, a folder, or not a name the system allows | `invalid_argument`, field `board` |

A `kicad-cli` failure that none of these explain is still a `handler_error`. Callers that
matched `handler_error` for these causes should branch on `error.kind`.

### Live footprint edits refuse a footprint that owns a locked zone (patch release)

KiCad's API never sets or reads a zone's lock, so a footprint a tool updates over the API
comes back with every zone it owns unlocked: a locked rule area inside a footprint lost
its lock while the tool reported success. On a board open in KiCad, these tools, which
refuse a footprint that owns groups, now refuse it in the same cases, before anything is
written, when it owns a locked zone:

- `move_component`, `rotate_component`, `set_component_placements`, `repeat_layout` and
  `align_components`;
- `edit_component`, `set_footprint_field`, `edit_footprint_field` and
  `set_footprint_field_style`;
- `edit_board_footprint_graphic`, `set_pad_net` and `set_placed_footprint_models`.

The refusal is `plan_blocked`, with a reason per footprint naming it, how many locked
zones it owns, and the KiCad PCB editor action that keeps them locked.
`repair_corrupted_footprints` reports such a footprint with a
`footprint_children_not_carried` diagnostic, so its plan is a `conflict`. Make such edits
in KiCad's PCB editor, or unlock the zone first. Arguments and response fields do not
change. `update_footprints_from_library`, `transform_pcb_items` and
`set_teardrop_settings` are unchanged; `update_pcb_from_schematic` has a note of its own.

### Live moves accept footprints with an extruded 3D body (patch release)

KiCad 11 can give a footprint a 3D body extruded from its outline. On a board open in
KiCad, tools that move or turn a footprint, such as `move_component`, `rotate_component`,
`set_component_placements` and `transform_pcb_items`, refused such a footprint with
`unsupported_capability` or `plan_blocked`
([#1903](https://github.com/Copperpour/Copperpour/issues/1903)). They now move it and send
the body back unchanged, because KiCad keeps its offset and rotation relative to the
footprint. Arguments and response fields do not change.

### Live PCB edits keep data only a newer KiCad has, or refuse (patch release)

A live edit sends the whole item back to KiCad. Copperpour dropped the fields its KiCad
10.0.8 protocol does not know, so on KiCad 11 a moved or edited item lost its custom
properties, copper thieving settings and `fp_ellipse` graphics
([#1899](https://github.com/Copperpour/Copperpour/issues/1899)). Every tool that updates
board items in a running PCB Editor now does one of two things:

- Custom properties, copper thieving settings, text box borders, line endings, simulation
  settings and footprint heights go back unchanged.
- Any other data it cannot read, such as an ellipse in a footprint being moved, refuses
  the edit: the `UpdateItems` request is not sent. Most tools answer `plan_blocked`. The
  message names the item and the protocol field. Make that edit in KiCad.

A commit that created or staged something before the refusal, as a schematic sync can, is
dropped. If KiCad does not confirm the drop, the tool answers
`mutation_outcome_uncertain`: inspect the board before retrying.

An update that would remove or replace a footprint graphic, pad or text holding such data
is refused too. `flip_component` is not affected, because KiCad does the flip itself.
Arguments and response fields do not change, and neither do edits on KiCad 10.

### MCP `2026-07-28` support and `startup_tools` (minor release)

Copperpour now speaks MCP `2026-07-28` alongside `2025-06-18` over both stdio and
Streamable HTTP. No server setting turns it on; the client chooses. Requests carrying
the `2026-07-28` `_meta` fields are served statelessly, while `initialize` starts a
`2025-06-18` session exactly as before.

#### What changed for `2026-07-28` callers

- **Fixed startup tool list:** `tools/list` is fixed when the server starts. With
  nothing configured, a `2026-07-28` client receives the full catalogue and can call
  every tool directly by name, each with its own approval prompt in the client.
  `load_toolset`, `unload_toolset`, and `get_active_toolsets` are not listed,
  `tools.listChanged` is `false`, and `subscriptions/listen` is not served.
  `server/discover`, the lists, and `resources/read` carry `ttlMs: 60000` and
  `cacheScope: "private"`. `auto_load_toolsets`, `eager_toolsets`, and the automatic
  full list for Claude Desktop (`claude-ai`, `local-agent-mode-`) apply to
  `2025-06-18` only.
- **Shortening the list (`startup_tools`):** The full list is about 534 KB (roughly
  134,000 tokens) for a client that loads every tool definition up front; clients that
  defer tool definitions do not pay that cost. Set `startup_tools` in the server
  configuration to serve a shorter list on `2026-07-28` (`startup_tools = []` for only
  the starter kit `project` and `config` plus the meta-tools;
  `startup_tools = ["sch_components", "sch_wiring", "route_trace"]` in TOML or
  `"startup_tools": ["sch_components"]` in `settings.json` for the starter kit plus
  those tools or toolsets). An unknown name stops the server at startup with an error
  naming it. `startup_tools` has no effect on `2025-06-18` clients. Changes require a
  server restart.
- **Discovery and dispatch:** With a short list, use `find_tools` and `call_tool` for
  unlisted tools. `find_tools` matches return `listed` and `call_tool` instead of
  `loaded`; matches that only `call_tool` can run include `input_schema` by default
  (`include_schema: true` adds it to every match and `false` to none). `list_toolboxes`
  reports `listed_count` per toolset and `total_listed` instead of `loaded` and
  `loaded_count`. `call_tool` runs only read-only tools by default; unlisted write
  tools require adding them to `startup_tools` (recommended), removing `startup_tools`,
  or setting `call_tool_allow_writes = true` (one approval of `call_tool` then covers
  every tool).
- **Refusals:** A direct `tools/call` for an unlisted tool returns JSON-RPC error
  `-32602` (not a tool result) saying how to reach it. Calling `load_toolset`,
  `unload_toolset`, or `get_active_toolsets` through `call_tool` is refused with
  `tool_not_permitted` and `reason: "legacy_protocol_only"`, even when
  `call_tool_allow_writes = true`.
- **Streamable HTTP:** `2026-07-28` requests must repeat their version, method, and
  target in the `MCP-Protocol-Version`, `Mcp-Method`, and `Mcp-Name` headers matching
  the body, or the server returns HTTP 400 with JSON-RPC `-32020`. An unknown version
  returns HTTP 400 with `-32022` and the supported versions. An unknown method returns
  HTTP 404 with `-32601`. The `GET` stream is for `2025-06-18` only.

#### What Claude Code users will notice

Claude Code requests `2026-07-28` by default in its v2 MCP runtime (default from
v2.1.232, or v2.1.274 in sessions that do not fetch feature flags; see
<https://code.claude.com/docs/en/mcp#mcp-client-runtimes>). With default Copperpour
settings, those sessions receive the full tool catalogue directly and need no
`load_toolset` calls. To shorten the list, set `startup_tools`. To keep Claude Code on
`2025-06-18` with `load_toolset` as before, set `MCP_PROTOCOL_NEGOTIATION=legacy` in
Claude Code's environment.

### `copperpour mcp-config` and Manual setup in Settings (minor release)

`copperpour mcp-config [--client <client>]` prints the settings entry that connects a
client to this copy of Copperpour. Supported `--client` values are `codex`, `claude`,
`claude_desktop`, `cursor`, and `antigravity` (alias `agy`).

With `--client`, stdout holds only the entry and stderr names the settings file. Without
`--client`, stdout holds a labeled entry and file path for every supported client. An
unknown client or any other argument exits with code 1 and prints an error on stderr.
The command changes no files and does not read the client's own settings file.

In Copperpour Settings, each client's dialog includes **Manual setup** with the settings
file path, the same entry, and a copy button, backed by a new `manual` object on each
client in the `client-setup` response. Claude Desktop omits **Manual setup** when Settings
reports the Copperpour extension, because an entry beside it would start a second copy.

Existing commands and existing `client-setup` response fields are unchanged. No action is
needed from callers.

### `move_connected` moves a symbol with its connections (minor release)

`move_connected` no longer refuses every call with `unsupported_capability`. It takes
`schematic`, `reference`, `x` and `y`, and moves every placed unit of the symbol by the
same offset, as `move_schematic_component` does without `unit`. It has no `unit` of its
own. What is connected to the symbol's pins follows in one of three ways:

- A wire between two of the symbol's pins travels with it. So does a wire island on its
  pins that reaches nothing that stays, with the labels, junctions, directive labels and
  no-connects on it. `items_moved` counts the wires, labels, junctions and directive
  labels by kind, as `move_region` does, and `no_connects_moved` lists the no-connects.
- A horizontal or vertical wire that goes on to something that stays keeps its line, and
  its end on a moved pin slides along it (`wires_stretched`).
- Any other contact of a moved pin stays where it is: another symbol's pin, a sheet pin,
  a bus entry, a second such wire end, a diagonal wire.

A new wire then joins each pin to what it left (`wires_added`). It is
`add_schematic_connection`'s route, straight or by one elbow, with one more rule: it
never lies along a wire already there. A no-connect flag on a moved pin travels with it,
as it does for `move_schematic_component`, and junction dots are added or removed where
the wires now need them (`junctions_added_count`, `junctions_pruned_count`). A junction
removed on the way counts there, not in `items_moved`.

A symbol already at the target, after the snap to the 1.27 mm grid, moves nothing:
`moved_units` is 0 and the file is not written.

Nothing is written unless every pin keeps its net, every named net its name, and every
pin, label, junction, directive label and no-connect the wires it touches. A move is
refused with `plan_blocked`, and its `reasons`, when:

- a pin's net or a named net would change;
- a pin, label, junction, directive label or no-connect would be left off its wire, or
  come under a wire of other pins;
- a placed symbol's pins cannot be resolved;
- a sliding wire would be left with no length;
- a moved wire would lie along another wire;
- a new wire cannot be routed, as `add_schematic_connection` could not route it or
  because every route lies along a wire.

A no-connect whose pin cannot be followed refuses the move as it refuses
`move_schematic_component`. The tool does not judge the drawing otherwise;
`check_schematic_overlaps` does.

A caller that caught `unsupported_capability` and fell back to
`move_schematic_component` and re-routing can call `move_connected` first, and keep the
fallback for a refusal.

### New schematics are written in KiCad 10's format, `20260306` (patch release)

`create_project`, `create_schematic` and `add_hierarchical_sheet` wrote a new sheet
in format `20250610`, a number from KiCad 10's development. The KiCad 10 releases
write `20260306`, so KiCad said the file came from an older version and would be
converted when saved. New sheets now state `20260306`.

- **Moving parts with variants:** KiCad reads a variant's `in_bom` inverted below
  `20260306`. `move_schematic_objects_between_sheets` therefore refused, as
  `plan_blocked`, to move a part excluded from a variant's BOM from a sheet KiCad had
  saved into a new child sheet. It now moves it.
- **De Morgan symbols from older libraries:** in a sheet of format `20250827` or
  later, KiCad takes a symbol's second body only from `(body_styles …)`. Libraries
  saved by KiCad 9 and older do not have it, and KiCad 10.0.6 and later drop an
  undeclared body when they save the sheet. The tools that embed a library symbol now
  write `(body_styles demorgan)` for such a symbol, as KiCad does, and so do
  `move_schematic_objects_between_sheets` and `apply_schematic_split` for one from a
  sheet of an older format. This also covers sheets KiCad 10 has saved, where the
  second body was lost before. Sheets of an older format do not get it: KiCad infers
  the body there, and KiCad 9 cannot read the token.
- **A copy embedded without it** stays as it is, and KiCad reads one body in it. Moving
  the same symbol from an older sheet into a sheet with such a copy is refused, as two
  different definitions are. `update_symbols_from_library` on that sheet first settles
  it.
- **Existing sheets** keep the format they have until KiCad saves them.

No other call needs to change.

### New tool `expand_copper_layers` (minor release)

Issue #80. Adds `expand_copper_layers` to `pcb_copper` to add inner copper layers to the
board open in KiCad through `SetBoardEnabledLayers`, up to an even total of 32. It is
live-only with no file fallback; use `add_layer` (`pcb_board`) for a saved board KiCad
does not hold open.

Arguments: `board`, `copper_layer_count` (even, 4 to 32, above expected),
`expected_copper_layer_count` (even, 2 to 30, matching `get_layer_list`), and `dry_run`
(default `true`). A dry run returns `previous_copper_layer_count`, `copper_layer_count`,
`changed_count`, `added_layers`, and `source: "ipc_plan"`. Applying sends every enabled
layer back to KiCad (KiCad deletes items on omitted layers), reads the layer set back,
and returns those fields plus `enabled_layers`, `source: "ipc_readback"`, `saved: false`
and a reminder `note`.

Refusals change nothing:

- `invalid_argument`: target not above expected, or a count that is odd or out of range.
- `stale_target`: open board's copper count differs from `expected_copper_layer_count`.
- `wrong_document`: requested board differs from the one open in KiCad.
- `unsupported_capability`: running KiCad does not support `SetBoardEnabledLayers`.

Overlapping applies through one server process are serialized, so the later call reads
the new count and returns `stale_target`. Do not change layers in KiCad while an apply
runs, because `SetBoardEnabledLayers` cannot refuse a stale layer list.

A failed or mismatched readback returns `mutation_outcome_uncertain`; a lost reply
returns `ipc_outcome_unknown`. Inspect the board with `get_layer_list` before retrying.

KiCad records no undo step, and KiCad 10 does not mark the board as modified, so it can
close without asking to save: the caller must save. The tool does not save the board and
does not edit the physical stackup (it still omits the new inner layers; set it in Board
Setup before fabrication).

### `copperpour status --check-update` and an update check in Settings (minor release)

`copperpour status` accepts `--check-update`. After the usual status it asks GitHub for
the latest Copperpour release and prints whether this build is current, with the release
notes link and upgrade steps for this installation. It exits with code 1 if the check
fails. Copperpour Settings has the same check behind **Check for updates**.

Without the flag or the button, Copperpour never makes this request, and no tool or
server behavior changes. Callers don't need to do anything. Builds with
`--no-default-features` report that they have no update check; the new Cargo feature is
`update-check`.

### `find_orphan_items` no longer lists a label on a sheet pin as floating (patch release)

Issue #1958. `find_orphan_items` listed every label drawn directly on a hierarchical sheet
pin, with no wire between them, as a `floating_label`. KiCad joins the two, so the label
is connected, and deleting it cuts the net into the sheet. Such a label is no longer
listed, and it no longer counts in `orphan_count` or in the `floating_label` term of
`compare_schematic_layout`.

Arguments and response keys are unchanged. If you deleted labels that this tool listed,
run ERC: a sheet pin that lost its label is reported as `pin_not_connected`.

### `get_editor_selection` and `mutate_editor_selection` read barcodes, reference images, reference points and tables (patch release)

Both tools answered `unsupported_capability` when the PCB selection held a barcode, a
reference image, a reference point, a table or a table cell, even beside items they could
read. `mutate_editor_selection` could answer so after KiCad had already changed the
selection. They now report these items with new `object_type` values: `pcb_barcode`,
`pcb_reference_image`, `pcb_reference_point`, `pcb_table` and `pcb_table_cell`.

An item type Copperpour cannot read still fails the whole call. Callers need no change.

### Pin-route `detour` and `batch_add_no_connect` `pins` (minor release)

`connect_pins` and `batch_connect_pins` accept an optional `detour` boolean, defaulting
to `false`. Replies add `wires` and `junctions_added` on `connect_pins`, and `routes`
when at least one route is drawn and `hint` on `batch_connect_pins`. When a route is
refused without `detour`, the refusal `reasons` are unchanged, and `connect_pins`
appends a sentence noting that `detour: true` exists and none was tried. On a sheet with
a near-axis diagonal wire no route can be checked, so detours are not tried and the
refusal does not mention `detour`.

`batch_add_no_connect` accepts an optional `pins` array of `{reference, pin_number?}`
entries, and `positions` is now optional when `pins` is given. Replies to `pins` calls
include `already_present` and `skipped` in addition to `added_count`, `added`, and
`errors`. Calls with `pins` place flags where KiCad reads the pin, ignoring the fraction
of a symbol's saved angle. They are refused as `plan_blocked`, with nothing written, when
a placed symbol has an angle KiCad cannot load or more than one saved position. Calls
using only `positions` behave as before.

Existing callers need no change unless they compare full reply objects or refusal message
strings for exact equality.

### `connect_pins`, `batch_connect_pins` and `add_schematic_connection` draw clearer routes (minor release)

`connect_pins`, `batch_connect_pins`, and `add_schematic_connection` now rank candidate
routes by symbols crossed, then label and field text runs crossed, then wires crossed,
then new wire length, with horizontal-first breaking ties. With `detour: true` on
`connect_pins` and `batch_connect_pins`, three-leg routes (middle leg within 10.16 mm of
either pin) are ranked alongside the elbows instead of only after both elbows are
refused, and entering a symbol's pin area counts as a crossing; a straight wire is still
kept unless it is refused or runs through a symbol. All three tools now start a route
where it leaves a wire physically connected to its near pin and stop where it meets a
wire physically connected to its far pin, falling back to the full route if the
shortened one is refused. Arguments, refusal kinds, and refusal reasons are unchanged,
and no other net is ever joined.

Each drawn route now includes `symbols_crossed`, a sorted list of symbol references
whose bodies the route still runs through (or `[]` when none); `already_connected`
replies (verified pin-tip contact, nothing drawn) are unchanged and omit it. It appears
at the top level of `connect_pins` and `add_schematic_connection` replies and on each
entry of `routes` in `batch_connect_pins`. Because shortened routes only draw the new
wire, `path` and `wires` now describe only that new segment and `path` can begin or end
on an existing wire rather than a pin; `connected` still reports the two requested pins
or points.

`preview_block_placement`, `preview_block_order`, and `move_connected` share only the
updated elbow order: when two elbows cross the same number of symbols and text runs,
they now try the one with fewer wire crossings first. Their routes do not stop at
existing wires. `plan_schematic_cleanup` keeps its own score and uses this order only to
break a tie.

No changes are needed for most callers. Update callers only if they assert exact drawn
paths or full reply payloads, or if they assume `path` starts and ends at the requested
pins; read `connected` when you need the requested pins or points.

### Field autoplacement avoids pin numbers, and overlap checks report text on them (minor release)

`autoplace_schematic_fields`, along with `autoplace_fields: true` in
`add_schematic_component`, `batch_place_components`, and `rotate_schematic_component`,
could move Reference or Value text onto a chip's pin numbers and no-connect marks while
`check_schematic_overlaps` reported nothing there.

- Drawn pin numbers, pin names drawn outside their symbol's body, and no-connect marks
  are now obstacles for proposed positions. A field already on one is no longer
  `already_clear`: if the tool may move it, it gets a proposal, `no_clear_side`, or
  `would_label_neighbour`.
- When no side of the symbol is clear, the tool also tries the corners above and below
  the body: aligned with the body's left or right edge, or further out where pins leave
  that side. Those proposals set `justify`. A field that got `no_clear_side` or
  `would_label_neighbour` can now get a proposal. Since the tool places a symbol's two
  fields together, an already-clear proposal can also change when the other field's does.
- `check_schematic_overlaps` and `check_placement` return `pin_text_overlap` when a label
  or visible field overlaps a drawn pin number or a pin name drawn outside its symbol's
  body. `a` is the label or field, `b` is the pin text (as in `wire_pin_text_overlap`),
  and `bounds_a` and `bounds_b` give both boxes in millimetres. Text over a pin name
  inside a body is still reported by the entry for that body.
- `check_placement` now also returns `wire_pin_text_overlap` and `pin_text_unresolved`,
  matching `check_schematic_overlaps`.

`overlap_count` includes the new entries, so a sheet that reported zero can now report
findings. Pin text listed in `pin_text_unresolved` is neither checked nor treated as an
obstacle. No finding reports text on a no-connect mark. A `rotate_schematic_component`
turn with `autoplace_fields: true` does not refuse when an unapproved field lands on pin
text. Arguments, the clearance reports of the authoring tools, and
`compare_schematic_layout` do not change.

### `place_component` reports reads that fail after a live placement (minor release)

Issue #1925. On a live board, `place_component` reads the board again after KiCad has
created the footprint. When one of those reads failed, the tool could answer that the
placement was not written, although the footprint was on the board.

- **3D models could not be read:** the call now succeeds, since the placement was already
  confirmed. `models` is `null` instead of a list, and `warning` says why. An empty list
  still means that the footprint has no models. To read them later, call
  `set_placed_footprint_models` with `mode: "inspect"`. That call looks the footprint up
  by reference, which another footprint may carry by then, so compare the `kiid` it
  returns with the one `place_component` returned.
- **New field:** a live placement returns the footprint's `kiid`.
- **Footprint gone by that read:** the answer is `mutation_outcome_uncertain`.
- **Another footprint with the same reference:** the model read, the flip and the removal
  after a failed flip go by the new footprint's KIID, so they never read or change the
  other one.
- **`layer: "B.Cu"`, footprint not confirmed on B.Cu after KiCad's flip:** the answer is
  always `mutation_outcome_uncertain` with `operation: "place_component"`. Depending on
  the read it was a refusal, `ipc_outcome_unknown`, or `operation: "flip_component"`.
- **`layer: "B.Cu"`, flip failed and the new footprint could not be removed again:** the
  answer is `mutation_outcome_uncertain`, with both causes in `error.reason`, instead of a
  refusal or `ipc_outcome_unknown`. A flip that fails with a confirmed removal is still
  a refusal.
- **`layer: "B.Cu"`, new footprint renamed or gone before the flip:** the answer is
  `stale_target`. The message says whether the footprint was removed again or was no
  longer on the board.

On `mutation_outcome_uncertain`, `error.path` names the footprint and its KIID. Inspect the
board in KiCad before placing the part again.

### `set_component_placements` types its refusals (minor release)

Issue #1882. On a live board, two failures of `set_component_placements` came back as
`handler_error` with `recovery.mutation_outcome: "unknown"`, so a caller could not tell
whether the batch was applied:

| Cause | Before | Now |
|---|---|---|
| KiCad refuses the batch and confirms dropping it: `AS_BAD_REQUEST`, `AS_UNHANDLED`, `AS_UNIMPLEMENTED`, `AS_TOKEN_MISMATCH`, `IRS_DOCUMENT_NOT_FOUND`, `IRS_FIELD_MASK_INVALID`, or an item status such as `ISC_IMMUTABLE` or `ISC_INVALID_DATA` | `handler_error` | `plan_blocked`, `mutation_outcome: "none"` |
| KiCad applies the batch, but reading it back fails | `handler_error` | `ipc_outcome_unknown` |

After `plan_blocked`, address KiCad's reason in `error.reasons`; the message text is
unchanged, and no issue report is captured. After `ipc_outcome_unknown`, inspect the live
board before retrying, because the footprints have probably moved. `repeat_layout` returns
the same `ipc_outcome_unknown` when its readback of the moved footprints fails.

An unconfirmed drop is `ipc_outcome_unknown`, as before. Before the batch is published,
a KiCad answer that does not explain itself (`AS_TIMEOUT`, `ISC_UNKNOWN`), and a read
KiCad refuses, stay `handler_error`. A busy or not-ready KiCad is unchanged:
`plan_blocked` before the batch is applied.

### Placement tools report what a new part joined in `joined_pins` and `merged_nets` (minor release)

`add_schematic_component` and `batch_place_components` now say which pins of a new part
landed on something already on the sheet. A pin that lands on a wire, a label, a sheet
pin or another symbol's pin is listed in `joined_pins` with the net it is now on, in the
shape `get_component_nets` uses, for example:

```json
[{"pin": "1", "name": "", "x": 124.46, "y": 81.28, "net": "LED"}]
```

`net` is `null` where `get_component_nets` has no name for it. A pin of type
`no_connect` is not listed, as KiCad joins it to nothing. `add_schematic_component` puts
the array at the top level, and `batch_place_components` puts one in each `placed` entry.

Both tools also report `merged_nets`, as `add_power_symbol` does, when the placed symbols
join nets that labels or power symbols name differently.

Each key is omitted when there is nothing to report. Existing callers that do not inspect
them need no changes.

### `plan_routed_board_import` imports a board routed elsewhere (minor release)

The `autorouting` toolset gains `plan_routed_board_import`. It takes the `.kicad_pcb` a
script or another router wrote (`routed_board_path`), finds the straight tracks and vias
it has and the board KiCad holds (`board`) lacks, and grades them. It changes nothing. A
file that differs from the board in any other copper, a footprint's place or pads, a zone
or rule area, the outline or the copper layers is refused as `plan_blocked` with each
difference. So is a via that turns off a protection, such as tenting, that the board's
setup gives every via. When the file is in another KiCad version's format the refusal says
so: save the board in KiCad first and route a copy of that file.

The new copper is tested against the board's copper as `apply_copper` tests it, and
against itself. kicad-cli's DRC then runs on a copy of the board without it and a copy
with it, under the board's saved project and custom rules, with the zones refilled. A new
DRC error is `plan_blocked` with `drc.new_findings`, and so is a net with more missing
connections between items the board already had, as when a new track cuts through its
zone. New warnings are reported.

`success` is true only when every net with new copper is connected and none of it is below
its net class sizes, and `unproven` is empty. That lists each check new copper can fail
that the project ignores, that reached KiCad's limit or that found something the project
makes a warning, but for dangling ends, which are only in `drc.new_findings`;
`skip_creepage` when it left a constraint out, and a fault in the custom rules file, for
which KiCad leaves out every rule without saying so. `drc.project_rules_applied` is then
`false`: the custom rules are not known to have been applied. A text variable in that file
counts as such a fault, as KiCad expands it and Copperpour does not. `unproven` also names
two nets KiCad shows alike, as `/a/b` for `/a/b` and `/a{slash}b`, when a connection of
one is missing: the one with new copper then has the status `unknown`. When neither has
new copper, `nets_open_without_new_copper` lists the name they share, marked
`shown_for_two_nets`. With `success` false the plan can still be applied; `nets` says
which net is open, and under `narrowed` which copper is below its class: `class_size_mm`,
the `smallest_mm` there is, how many items and their length. A pair can be as narrow as
its class's pair width, and a microvia has the class's microvia sizes.

A net that has a copper zone and gets new tracks is named in `warnings`, as the tracks may
stand in for the zone. That leaves `success` as it is, so look at that net's new tracks
before applying the plan.

Apply the returned `plan_revision` with `apply_copper`: `dry_run: false`, the revision as
`expected_plan_revision`, and no `tracks` or `vias`. Such a plan is bound to the whole
board, KiCad's net classes and the rules and text variables in the project's saved files,
so a change of any makes it `stale_target`, where `apply_copper`'s own plans hold until
something they use changes. Save other Board Setup changes, such as constraints and
severities, before planning: KiCad's API does not give them, so neither the DRC nor
`stale_target` knows of them until then. The apply's answer counts the items and does not
list them, as a routed board has thousands. The board and an identical request of
`apply_copper` are otherwise treated as before.

### Power-symbol and net-label writers report newly shorted nets in `merged_nets` (minor release)

`add_power_symbol`, `batch_add_power_symbol`, `add_schematic_net_label`, and
`batch_add_schematic_net_label` now compare the schematic's shorted net groups before
and after writing. When a call creates a new short between differently named nets or
adds another net name to an existing shorted group, the response includes a top-level
`merged_nets` array of sorted net-name lists (for example `[["GND", "SIG_A", "SIG_B"]]`).

When a write introduces no new merge — including when unrelated pre-existing shorts
already exist on the sheet — `merged_nets` is omitted. Existing callers that do not
inspect `merged_nets` need no changes.

### `add_power_symbol` reports coordinate overlaps and guides wired rails (minor release)

`add_power_symbol` and `batch_add_power_symbol` add overlap reporting for coordinate
placement and clearer guidance when a power stub is blocked:

- `add_power_symbol` called with `x` and `y` now returns `text_overlaps` (the overlaps
  the placed symbol adds) and `bounds_unresolved` (parts whose drawing could not be
  measured), matching placement by pin. The symbol is still placed when it overlaps
  something.
- When `add_power_symbol` by `x` and `y` writes the sheet and the saved symbol cannot be
  found or does not match on readback, it now returns `mutation_outcome_uncertain`
  (matching placement by pin) instead of an ordinary refusal such as `stale_target`.
- When a stub is refused with `plan_blocked`, the message from `add_power_symbol`, and
  from `batch_add_power_symbol` when nothing was drawn, now ends: "If the net already has
  a wire, call add_power_symbol with x and y at a free point on that wire."
- When `batch_add_power_symbol` draws some stubs and refuses others, the reply now also
  includes a `message` with that sentence. Per-pin `errors` do not change.

Tool arguments, stub-refusal `error.kind` (`plan_blocked`), `reasons` and existing
response keys do not change. Callers that compare the full error message text should check
`error.kind` or `reasons` instead.

### New custom fields cannot have a name wrapped in double quotes (patch release)

Issue #1780. `edit_schematic_component`, `batch_edit_schematic_components` and
`batch_place_components` wrote a `fields` key such as `"\"LCSC Part\""` as it was, so the
quotes became part of the field's name and `kicad-cli sch export bom --fields "LCSC Part"`
did not find it. A new field with such a name is now `invalid_argument`, and the message
gives the name without the quotes if that is a custom field's name. `add_schematic_component`
does the same. `batch_edit_schematic_components` creates fields, and so refuses this, only
with `create_missing: true`.

The two edit tools refuse the whole call and write nothing. `batch_place_components` refuses
that entry. A field that already has such a name, on the placed symbol or in the library
symbol being placed, can still be set, and `remove_fields` still removes it.

### `refill_zones` and synchronized DRC say why KiCad could not be confirmed ready (patch release)

Issue #1879. After a zone refill or a save, `refill_zones`, `run_drc` and
`get_drc_violations` wait until KiCad accepts reads again. When that wait failed,
`error.reason` and the message said only `board readiness could not be established`.
They now add the cause: that KiCad was still busy when the 60s limit ran out, or the
error KiCad or the connection gave. `save_project` and `set_teardrop_settings` use the
same wait and already gave KiCad's error; they now name the limit too.

Other `mutation_outcome_uncertain` errors of `run_drc` and `get_drc_violations`, such as a
`kicad-cli` failure after a synchronized save, keep their full cause in the same way.

The error kind, the recovery advice and the length of the wait are unchanged. The kind is
the same for both causes: read `error.reason` to see which one it was, and do not compare
its whole text.

### Writes through a file transaction resolve a relative path as reads do (patch release)

`edit_schematic_text`, `delete_schematic_text`, `add_schematic_shapes`,
`set_schematic_title_block`, `add_hierarchical_sheet`, `duplicate_sheet`,
`renumber_sheet_pages`, `create_project`, `rename_project` and any other tool that hands
a file transaction the path as given now resolve a relative one against the server's
working directory, as reads already did. The transaction used to resolve it against the
directory that holds its journal, the project's own, so a relative path with a directory
part (`boards/demo/demo.kicad_sch`) was looked for in `boards/demo/boards/demo/`:

- Without such a directory, the call failed with "IO error: No such file or directory".
- With one, `create_project` made its files there and reported them at the requested path,
  and a sheet there with the same content was written in place of the one named.

Absolute paths, and the plain name of a file in the working directory, are unaffected.
Callers need no change.

### `render_schematic_png` can draw one region of a sheet (minor release)

Issue #1815. The new optional `region`, `{x_min, y_min, x_max, y_max}` in the sheet's
millimetres, draws that rectangle at `width_px` in place of the whole sheet, so its small
text can be read. The part of a region that is off the sheet is left out, and the region
grows to hold whole any text at least half inside it, as text the edge cuts would read as
a shorter word. Other text is still cut at the edge. The response's `region` is the
rectangle drawn.

A region under 1 mm wide or tall, one that is entirely off the sheet, and one that would
be over 8192 px tall at `width_px` are `invalid_argument`, and no PNG is written. Without
`region`, nothing changes.

### `repair_corrupted_footprints` asks KiCad what each footprint's KIID resolves to (patch release)

The repair still counts each footprint's KIID in the saved board, and now also
asks KiCad what the KIID resolves to (`GetItemsById`), as the update itself
will. It refuses with `ambiguous_footprint_kiid` unless the KIID resolves to
that footprint, which catches an empty group or a teardrop zone that a
hand-edited board can load with the footprint's KIID, though the saved board
leaves their KIIDs out. It also refuses a KIID that an item inside another
footprint the same repair sends carries, as KiCad takes that item for the
footprint once it is sent. A text's cross-reference to another footprint's
field, which KiCad stores with that footprint's KIID, does not count.

The message now names the item the KIID resolves to and what to do. Run Tools >
Repair Board in KiCad, which keeps each footprint's KIID and gives the other
items new ones, then retry. It does not renew a footprint field other than
Reference and Value, a point inside a footprint or a table cell: delete such an
item and add it again. KiCad does not let the Datasheet or Description field be
deleted: duplicate the footprint that holds it, which gives the copy's items new
KIIDs, and delete the original.

The diagnostic keeps its code, `reference` and `kiid`; only its message and the
cases it covers change.

### `repeat_layout` names what each footprint was matched to (minor release)

Each entry of `placements` in `repeat_layout`'s reply, applied or `dry_run`, on a live or
a closed board, gains two keys. `counterpart_reference` is the footprint on the anchor's
placement whose pose it takes, and `target_reference` is the anchor of its own placement,
as in `routing.targets`. The reply did not say which footprints it had matched, so a
caller had to work that out from their symbol instance paths.

No existing key changes.

### `set_visual_baseline` and `compare_visual_baseline` report renderer `resvg-0.51.0` (minor release)

The `resvg` and `usvg` dependency bump from 0.48.1 to 0.51.0 changes the
`RENDERER_ID` constant from `"resvg-0.48.1"` to `"resvg-0.51.0"`. This constant
is exposed to callers through two MCP tools:

- `set_visual_baseline` returns `"renderer": "resvg-0.51.0"` in its response
  and stores it in the baseline metadata file.
- `compare_visual_baseline` compares the stored baseline's `renderer` field
  against the current `RENDERER_ID`. Baselines set before this change (with
  `"resvg-0.48.1"`) now produce a `baseline_stale_renderer` warning:
  `baseline was rendered by resvg-0.48.1 but this binary renders with
  resvg-0.51.0 — pixel drift may be renderer drift; re-set the baseline to
  clear`.

Callers who rely on the renderer identity in responses or who have stored
baselines should expect the new renderer ID string and the stale-renderer
warning until they re-set their baselines with `set_visual_baseline`.

### `route_pad_to_pad` refuses a track that would touch another net (minor release)

Issue #1711. `route_pad_to_pad` now tests its track against the copper on the live board
before it writes, with `apply_copper`'s copper check: a track that would touch a pad
(KiCad's own outline), via, track or arc of another net, or a pad with no net, is a
conflict. Before that, both end pads must be on `net_name`: a route to a pad on another
net or with no net is refused as `plan_blocked`, on any layer, naming each such pad.

When the pads do not line up, the L drawn horizontal first is tried, then the L drawn
vertical first; the first clear one is written. The answer gains `path` (`straight`,
`horizontal_first` or `vertical_first`) and `copper_check` in `apply_copper`'s form. If
every path has a conflict, nothing is written and the call is refused as `plan_blocked`,
with one reason per conflict of the first path and its `copper_check`; draw a path you
choose with `route_trace`. A check that cannot complete is `plan_blocked` too; a busy or
not-ready KiCad keeps its retry guidance.

Only contact is tested, not clearance, holes, zones, copper graphic shapes or text, or
rule areas: `run_drc` checks those after a save. Before this change the track was
written whatever it crossed and reported as routed.

### `route_specctra_dsn` tells a job in its fanout from one that is routing (patch release)

Issue #1852. `last_activity` and the progress messages of `route_specctra_dsn` read only
the lines Freerouting logs at the end of a routing pass and in the optimizer. Until the
first pass ended, `last_activity` was `null`, whether the job was still fanning out pins
or already routing. It now also takes these values:

- `fanout started, 2307 to fan out`
- `fanout pass 1: 354 fanned out, 8 not routed`
- `routing started`

Freerouting's fallback attempts log these lines again, so they can come after routing
passes; `unrouted_connections` then still holds the last count. A routing pass with
exactly one violation was skipped and is now read, as `pass 1: 9 unrouted, 1 violation`.

- While the log gives no activity, a progress message now gives the job's stage and pass.
  It looked for the pass before and never found it in Freerouting's answer. The stage is
  `ROUTING` in the fanout too; the pass is 0 until the first routing pass starts.
- At the overall timeout, when the log gave an activity but no unrouted count, `message`
  says that it showed no finished routing pass and quotes `last_activity`;
  `unrouted_connections` is still `null`.
- When no board was held at the overall timeout, the `plan_blocked` reason also gives the
  job as the last answered poll saw it, if there was one: its state, then its activity, or
  its stage and pass.

Callers that took a `null` `last_activity` to mean that no pass had ended should read
`unrouted_connections` instead.

### `connect_pins`, `batch_connect_pins` and `add_schematic_connection` avoid near-miss joins (patch release)

`connect_pins`, `batch_connect_pins`, and `add_schematic_connection` now skip or refuse
candidate routes that would join another net in KiCad 11 through an undotted pin or wire
end on a wire (including within 0.0001 mm, on diagonal wires, or through a bare wire),
and no longer place junction dots on a T-junction of other wires lying beside the route.
When every candidate is blocked by such a KiCad 11 join, the `plan_blocked` refusal
includes a reason of the form `the <candidate> route would join <items> in KiCad 11,
which needs no junction dot`.

Existing callers need no change unless they compare drawn paths, junction lists, or
refusal messages for exact equality.

### Moving a rule area no longer reports its unused settings as damage (patch release)

KiCad's API does not carry the copper zone settings of a rule area (its pad
connection and clearance, minimum thickness and fill settings), so KiCad resets
them to its defaults in every rule area an update sends back. A rule area does not
use them. Where they were not the defaults, two tools made the requested change and
then returned `mutation_outcome_uncertain`, naming `min_thickness`, `thermal_gap` or
`thermal_bridge_width`:

- `transform_pcb_items`, for a rule area of the board and for a footprint that owns
  one, such as many stock oscillators, antennas and connectors.
- `set_teardrop_settings`, for the pads of a footprint that owns one.

Both now report success. KiCad still resets the settings, which matters only if you
later turn the rule area into a copper zone. Any other change to a rule area, such as
its keepouts or its lock, is still `mutation_outcome_uncertain`. Arguments and
response fields do not change.

### `run_drc` refuses a bad board or report path with specific error kinds (minor release)

Issue #1777. These expected failures of `run_drc` and `get_drc_violations` used to return a
reportable `handler_error`. They now return a specific `error.kind` with the cause and what
to do, and are not captured as issue reports:

| Cause | `error.kind` |
|---|---|
| `kicad-cli` cannot load `board`; its text is in the message | `malformed_file` |
| `board` cannot be read for lack of permission, or `kicad-cli` is not installed | `plan_blocked` |
| `board` is not a name the system allows | `invalid_argument`, field `board` |
| `output` cannot be reached or written, or another program holds the file | `invalid_argument`, field `output` |

When DRC ran and only its report could not be written, the result still has the partial
`outcome` and `source_evidence` it had before, and says whether the live board was
synchronized. After a live synchronization, a failed `kicad-cli` run is still
`mutation_outcome_uncertain`. A `kicad-cli` failure that none of these explain is still a
`handler_error`.

A `board` that cannot be opened is now the reported fault also when `output` is given.
`list_drc_exclusions` returns the same `kicad-cli` refusals. Callers that matched
`handler_error` for these causes should branch on `error.kind`.

### Tools read KiCad 11's ellipses on saved boards (patch release)

KiCad 11 can draw ellipses and elliptical arcs (`gr_ellipse`, `gr_ellipse_arc`, and
`fp_ellipse`, `fp_ellipse_arc` in footprints). Tools that read a saved board skipped
them, most without saying so. No argument or response key changes, but the answers for
such boards do:

- `get_board_extents` and `check_board_page_fit` measure them.
- `score_placement`, the other placement tools, `estimate_cost` and
  `generate_jlcpcb_order_link` take them as outline edges. An outline with an ellipse is
  `unproven`, as one with an arc is. Placement tools also read elliptical courtyards.
- `plan_edge_stitching` and `plan_zone_stitching` follow them instead of listing them in
  `skipped_items`, and count an ellipse in a custom pad as its copper.
- `replace_board_outline` deletes the board's own ellipses on Edge.Cuts with the rest of
  the outline, and counts footprints' in `footprint_edge_cuts_count`. It left the board's
  under the new outline.
- `delete_graphics` matches them on a saved board, as the kind `shape`, which they
  already had on an open board. A call that filters by `layer` alone now deletes them.
- `export_specctra_dsn` with `native_bridge_mode: "disable"` refuses an outline that has
  one with `plan_blocked`. An elliptical cut-out was left out of the DSN.

`flip_component` on a closed board still refuses a footprint with an item it cannot
mirror (an ellipse, a Bézier curve, a text box, a rule area, a custom, trapezoid,
chamfered or offset pad, a padstack, or a 3D model a flip would move) and leaves the file
unchanged. The error is now `plan_blocked` instead of `malformed_file`, as the file is
valid. Callers that match on `malformed_file` for this case should match on
`plan_blocked`; flipping the footprint in KiCad works.

### Schematic layout checks add pin overlaps, hazard locations and UUIDs (minor release)

Four schematic tools now return extra location and identity fields so callers can go
straight from a layout check to the wire, pin or symbol to fix:

- `check_schematic_overlaps` and `check_placement` return a new overlap type,
  `wire_pin_overlap`, when a wire touches a visible pin's lead without reaching its tip
  (so KiCad does not connect it). `a` is the wire (`kind`, `uuid`, `x1`, `y1`, `x2`,
  `y2`), `b` is `{kind: "pin", reference, unit, symbol_uuid, pin_number, tip_x, tip_y}`,
  and `bounds_b` is the lead from tip to body in mm. One entry is returned per wire and
  pin. A wire passing over a pin's tip mid-run without a junction dot is not reported
  (KiCad 10 requires a junction there to connect).
- `compare_schematic_layout` adds `wire_hazard_locations` for the sheet being scored (not
  the baseline): `undotted_wire_crossings` lists `{x, y, wires}`, `wire_symbol_clearance`
  lists `{wire, symbol: {reference, unit, symbol_uuid}}` (or `null` when
  `score.wire_symbol_clearance` is `null` because `bounds_unresolved` is not empty), each
  list holds at most 50 entries, and `truncated` is `true` when either counted list is
  longer (or crossings alone when clearances are `null`). The counts, score, delta and
  verdict do not change, and wires over pins are not scored.
- `list_schematic_components` adds `uuid` to each returned component.

`wire_pin_overlap` entries count in `overlap_count`, so a sheet that reported zero can now
report findings. A caller that wants the old set of overlaps can skip entries of this
type.

No tool arguments or existing response keys change.

### `check_schematic_overlaps` and `check_placement` follow the project's text ratios (minor release)

Both checks placed labels and pin text at KiCad's default spacing. They now use the
owning project's `text_offset_ratio` and `label_size_ratio` (Schematic Setup >
Formatting). In a project that changes them, overlaps involving labels, pin names or pin
numbers can appear or disappear, and their reported bounds move.

The new `text_ratios` object gives the `text_offset_ratio` and `label_size_ratio` used and
their `source`:

- `project`: read from the file named in `project`.
- `kicad_defaults`: the sheet has no project.
- `assumed_defaults`: the project could not be determined or read; `reason` is
  `unresolved_project_owner` or `unreadable_project`. Fix the project and run the check
  again before relying on overlaps of labels or pin text.

Arguments are unchanged. Text is still measured at KiCad's default line thickness, and
`compare_schematic_layout` and the tools that place or route items still use
the default ratios.

### `check_schematic_page_fit` measures the X over DNP symbols (minor release)

The check now measures the X that KiCad draws over a symbol marked do-not-populate.
Previously every such symbol was reported as `dnp_marker_not_measured`, so one
unpopulated part left `fits` at `null` for a sheet with no known conflict.

If this was the only gap, `fits` changes from `null` to `true` or `false`. Check
`findings` for overflows and title-block intrusions from the X, which can reach past
the symbol's body.

Keep checking `unmeasured`: `dnp_marker_not_measured` remains for hierarchical sheets
marked do-not-populate, and for symbols with a visible decorated pin, with text or a
Bézier curve in the body, or whose unit differs between placements of the sheet. The
arguments and response keys are unchanged.

### `check_schematic_page_fit` follows the project's label ratios (minor release)

The check now places labels and sheet pins with the project's `text_offset_ratio` and
`label_size_ratio`, including projects saved before KiCad split the two settings.
Previously, a ratio other than KiCad's default (0.15 and 0.375) reported the affected
labels as `project_label_ratios_not_measured`, so `fits` stayed `null` for a sheet with
no known conflict. A ratio outside 0 to 2 counts as the default, as in KiCad.

If this was the only gap, `fits` changes from `null` to `true` or `false`. Check
`findings` for labels that cross the frame or enter the title block. The check no longer
returns `project_label_ratios_not_measured`; the arguments and response keys are
unchanged.

### `check_schematic_page_fit` and `check_schematic_overlaps` measure library-symbol graphic text (minor release)

Single-line quarter-turn `(text …)` items inside library symbols (for example the
vertical `"PSRAM"` annotation inside KiCad's `RF_Module:ESP32-S3-WROOM-1` symbol,
whose angle is stored in tenths of a degree) are now measured by
`check_schematic_page_fit` (at the default text pen) and by `check_schematic_overlaps`'s
own-field body check.

Sheets whose only previously unmeasured symbol item was ordinary library-symbol graphic
text now return `fits: true` or `fits: false` instead of `fits: null` with
`library_symbol_graphic_text_not_measured`, and no longer report
`unmeasured_symbol_geometry` in `field_own_overlap_unresolved`. Library `text_box` items,
non-quarter-turn angles, multiline text, markup, and non-default styles remain
unmeasured. Callers need no input changes.

### `check_schematic_page_fit` measures selected pin alternates (minor release)

Placed symbols selecting a library pin's `(alternate "<name>" <electrical_type>
<graphic_style>)` previously returned `fits: null` with `pin_alternate_not_measured`,
blocking page-fit checks on STM32 and other MCU schematics using pin alternates.

`check_schematic_page_fit` now resolves each selected pin alternate against the library
pin's definition and measures both its shown name (via `PinNameChoice::Alternate`) and
its alternate electrical type and graphic style (at the default 25 mil pin symbol size
and 6 mil line width). Undefined, ambiguous, or malformed alternates remain unmeasured
(`undefined_pin_alternate`, `ambiguous_pin_alternate`, `pin_alternate_not_measured`),
and decorated alternates with custom pin symbol sizes or line widths still report
`pin_decoration_not_measured`. Callers need no input changes.

### `check_schematic_page_fit` measures every pin graphic style (minor release)

At the default pin symbol size (25 mil) and line width (6 mil), the check now
measures the `clock`, `inverted_clock`, `input_low`, `clock_low`, `output_low`,
`edge_clock_high` and `non_logic` pin styles, and the X that KiCad draws at the
tip of a visible pin of electrical type `no_connect`. Previously only `inverted`
was measured and the rest were reported as `pin_decoration_not_measured`.

If this was the only gap, `fits` changes from `null` to `true` or `false`. Check
`findings` for overflows and title-block intrusions from these strokes.

Keep checking `unmeasured`: `pin_decoration_not_measured` remains for decorated or
no-connect pins with a different pin symbol size or line width. The arguments and
response keys are unchanged.

### `check_schematic_page_fit` ignores drawing sizes KiCad rejects (patch release)

KiCad uses its default when a project's `default_line_thickness` is outside 5 to 1000 mil
or its `pin_symbol_size` is outside 0 to 1000 mil. `check_schematic_page_fit` used the
saved number, so such a sheet could get `fits: null` with `project_text_pen_not_measured`
or `pin_decoration_not_measured`. It now measures with the default too and can return a
verdict. Arguments and response keys are unchanged, and callers need no change.

### Schematic page-fit and overlap tools measure stacked pin numbers (minor release)

`check_schematic_page_fit`, `check_schematic_overlaps`, `check_placement`,
`compare_schematic_layout`, `autoplace_schematic_fields` and `preview_block_order` now
measure KiCad 10 stacked pin numbers, including both inline ranges and comma-separated
lists that KiCad wraps into multiple lines with braces when the text is wider than both
the pin and 1.27 mm (50 mil). Previously every bracketed pin number was reported as
`unsupported_stacked_pin_number`, leaving `fits` at `null` in `check_schematic_page_fit`
unless another finding already made it `false`, and flagging the symbol in
`pin_text_unresolved` for overlap and layout-score checks.

If this was the only gap, `fits` changes from `null` to `true` or `false`,
`pin_text_unresolved` clears, wire crossings or text overlaps through stacked pin numbers
are now reported, and `autoplace_schematic_fields` avoids placing fields over them. Check
`findings` for frame overflows and title-block intrusions from stacked pin lines and
braces, which can reach past the pin tip.

Keep checking `unmeasured` and `pin_text_unresolved`: `unsupported_stacked_pin_number`
remains for bracketed numbers with empty comma items, spaces, or a `~{`, `_{`, `^{` or
`}` without its partner, including markup around a comma in a list that wraps
(`[~{1,2}]`). In `check_schematic_page_fit` and `preview_block_order`, a number with `~{`
is reported as `project_overbar_offset_not_measured` instead when the project's overbar
offset is not KiCad's default, and `project_text_pen_not_measured` applies when its line
thickness is not the default 6 mil. The other four tools measure stacked pin numbers as
they do all pin text, at the default thickness whatever the project sets, so with a
thicker line check a KiCad plot before relying on a narrow clearance. The arguments and
response keys are unchanged.

### Small pin names and numbers are measured at KiCad's pen width (patch release)

KiCad plots pin names and numbers at the project's line thickness, however small the
text. `check_schematic_page_fit`, `check_schematic_overlaps`, `check_placement`,
`compare_schematic_layout`, `autoplace_schematic_fields` and `preview_block_order`
assumed a thinner pen when the text was under four times that thickness (0.61 mm at the
default 6 mil). At 0.3 mm the measured ink was about 0.04 mm short on each edge.

`fits` can change from `true` to `false`, and overlaps and wire crossings can appear, for
small pin text that only just reaches the frame, the title block or another item. The
arguments and response keys are unchanged.

### `score_placement` checks closed courtyard polygons instead of only bounding boxes (patch release)

`score_placement` previously tested same-side `courtyard_overlap` hard failures using
only axis-aligned courtyard bounding boxes. Non-rectangular L- or T-shaped courtyards
(such as KiCad's stock `RF_Module:ESP32-S3-WROOM-1`, whose 8-line `F.CrtYd` forms a T
with open notches beside the module body) therefore triggered false `courtyard_overlap`
hard failures for parts placed cleanly in the notch, even when KiCad DRC found no
overlaps.

`FootprintCourtyard` now preserves closed polygonal courtyard outlines (`fp_rect`,
`fp_poly`, and chained closed `fp_line` loops) in board coordinates, and
`score_placement` confirms exact polygon-interior intersection after the AABB prefilter
(falling back conservatively to `bbox` for open lines, curved shapes, or pad-fallback
courtyards). Callers need no input changes.

### `set_routing_lock` lists at most `limit` changed UUIDs (minor release)

Issue #1816. `changed_uuids` holds the first `limit` changed items, 50 by default;
`changed_count` and `changed` still count all of them, and `changed_shown` and
`changed_truncated` say how many are listed. `limit` bounds only the list: the plan
revision covers every selected item and the commit every changed one, so an apply may pass
another `limit` than its dry run. A `mutation_outcome_uncertain` answer still names every
UUID to inspect.

A caller that reads `changed_uuids` past 50 items passes a `limit` of at least
`changed_count`.

### `set_routing_net` and `delete_routing` list at most `limit` UUIDs (minor release)

Issue #1844. `set_routing_net`'s `changed_uuids` and `delete_routing`'s `deleted_uuids`
hold the first `limit` items, 50 by default; `changed_count` still counts all of them, and
`changed_shown` and `changed_truncated` say how many are listed, as in `set_routing_lock`.
`delete_routing`'s `not_restorable` holds the first `limit` items too, with
`not_restorable_count`, `not_restorable_shown` and `not_restorable_truncated` beside it.

`limit` bounds only these lists. `restore_plan` still holds every deleted track and via
`apply_copper` can recreate, the plan revision covers every selected item, and the commit
takes every item it changes or deletes, so an apply may pass another `limit` than its dry
run. A `mutation_outcome_uncertain` answer still names every UUID to inspect.

A caller that reads these lists past 50 items passes a `limit` of at least
`changed_count`, or `not_restorable_count`.

### Settings can register Cursor and Claude Desktop (minor release)

**AI clients** in Copperpour Settings also covers Cursor (`~/.cursor/mcp.json`) and
Claude Desktop (`claude_desktop_config.json`). On Windows it uses the packaged app's
private folder under `%LOCALAPPDATA%\Packages` when there is one. Status checks write
nothing, and connecting keeps the file's other settings and servers.

If the Copperpour `.mcpb` extension is installed in Claude Desktop, Settings reports it
and refuses to add a second registration. An enabled extension beside a settings file
entry is a conflict: keep one of them.

A conflict caused by an entry for another executable shows that entry's command and
this copy's path, for every client. Replace or remove the existing entry.

**Update skills** also refreshes Cursor's skills. `copperpour init` and
`copperpour uninstall` for `~/.cursor/skills` now take the same lock as Settings, so
one started while another runs is refused: retry it when the other finishes.

Gemini CLI is not offered: for individual and free users, Google replaced it with
Antigravity CLI, which Settings already covers. Enterprise customers who keep Gemini
CLI can register Copperpour by hand, and `copperpour init --client gemini` still works.

### Copperpour Settings has a new layout and new labels (minor release)

Copperpour Settings replaces **End settings session** with a footer button labeled
**Close** (or **Cancel** while there are unsaved changes). **AI client setup** is now
**AI clients** and shows the clients that have Copperpour; **Connect a client** lists the
others. **Install Copperpour MCP** is now **Connect**, and **Update guidance** is now
**Update skills**.

When a newer release exists, Settings and `copperpour status --check-update` give
numbered steps for this installation instead of one paragraph. For the KiCad plugin,
these steps and `restart_guidance` in `get_installation_info` now say to close the AI
client and Copperpour Settings before the update.

Setting names, Copperpour's settings file, and existing commands are unchanged. No action
is needed from callers.

### Specctra export places back footprints at KiCad's full angle (patch release)

`export_specctra_dsn` rounded the `(place ...)` angle of a footprint on the back to six
significant digits, while KiCad writes ten. With `native_bridge_mode: "require"` it
refused KiCad's own DSN of a board with such a footprint at, for example, 12.3456789
degrees ("native DSN changed placement or pins for component '…'"), and with `"prefer"`
it fell back to the Rust writer. It now adopts that DSN. The Rust writer's DSN and the
manifest's `rotation_degrees` carry the same angle, `192.3456789` where they had
`192.346`.

`plan_specctra_ses_import` and `apply_specctra_ses` now accept a session's placement
angle within 0.0005 degrees of the manifest's, where the limit was 1e-9. Freerouting
before 2.6.0 rounds session angles to three decimals, so a session was refused with "SES
changes placement of component '…'" for a front footprint at a finer angle, or a back
one placed at a finer angle under 100 degrees. A larger turn is still refused. Manifests
and sessions made before this change still import.

### `export_specctra_dsn` exports footprint rule-area keep-out zones (minor release)

`export_specctra_dsn` previously refused every board containing a `(zone …)` inside a
footprint (`plan_blocked: "unsupported routing profile: footprint <ref> contains a
zone"`), which blocked autorouting boards using KiCad's stock
`RF_Module:ESP32-S3-WROOM-1` and other footprints carrying antenna keep-out zones.

Footprint rule-area zones (`keepout` / `placement`) are now exported into the Specctra
DSN `(structure (keepout …))` section and recorded in the manifest's `rule_areas`
inventory for SES route validation, across both KiCad 10 board-coordinate boards
(`version < 20260616`) and KiCad 10.99/11 footprint-frame boards (`version >=
20260616`). Canonical copper layers listed on a footprint rule area (such as the 32
copper layers on `ESP32-S3-WROOM-1`) are intersected with the board's enabled copper
stack, while non-copper layers, footprint copper zones, nets, placement rooms, arcs,
cutouts, and off-grid vertices remain refused. Callers need no input changes.

Footprint keep-outs export through the Rust writer (`native_bridge_mode: "disable"` or
`"prefer"` fallback); KiCad's native DSN writes them in the component `library` image
rather than `structure`, so native adoption fails closed (`plan_blocked` under
`require`, fallback to the Rust writer under `prefer`).

### `export_specctra_dsn` reports the SES import and Freerouting routing as available (patch release)

Issue #1813. `capabilities.ses_import_available` and
`capabilities.freerouting_bridge_available` in the `export_specctra_dsn` response were
always `false`, also in builds that serve the tools for both. They now follow the build:

- `ses_import_available` is `true`: every build serves `plan_specctra_ses_import` and
  `apply_specctra_ses`.
- `freerouting_bridge_available` is `true` when the build serves `route_specctra_dsn`, as
  release builds do, and `false` in one without the `freerouting` feature.

Neither says that a Freerouting JAR or Java is installed: `check_freerouting` does.
Callers that stopped after the export because of these values can go on to
`route_specctra_dsn` or `plan_specctra_ses_import`.

### `export_specctra_dsn` keeps fractional micrometres in pad sizes (patch release)

Issue #1916. Pad sizes were rounded to whole micrometres, so KiCad's own DSN of a board
with a rectangular, oval or circular pad of, say, 0.9004 x 0.9506 mm was refused with
`native DSN changed pad geometry ...` or `DSN circle diameter is not a supported integer`,
as was one with two pads whose sizes round to the same micrometre
(`native DSN maps one pad geometry to inconsistent padstacks`). Sizes are now kept to the
nanometre:

- `native_bridge_mode: "require"` exports such a board instead of refusing it as
  `plan_blocked`, and `"prefer"` uses KiCad's DSN instead of falling back to the Rust
  writer.
- The Rust writer's DSN has the exact sizes, to six figures as KiCad 10 prints them. Pads
  whose sizes differ by less than a micrometre get separate padstacks, so
  `copperpour_pad_*` numbers can shift. Whole-micrometre pads are written as before.
- A plated pad's drill is compared with its copper to the nanometre, and a refusal names
  the exact size, for example `drill 1200.4 um`. A pad up to a micrometre wider than its
  drill, refused before when both rounded to one size, is accepted; one whose hole only
  rounding kept inside its copper is refused.

- A native DSN that lists a via of fractional size which no net's class uses is still
  refused, now with `native DSN via '<name>' is not a round through via`.

The manifest's `size_x_um` and `size_y_um` are still rounded to whole micrometres and its
schema is unchanged. No change to calls is needed; sessions of earlier exports still
import with their own manifests, unless the board now has a pad refused as above.

### `export_specctra_dsn` keeps fractional roundrect radii (patch release)

Issue #1936. Two equal-sized pads with corner radii of 250.2 and 250.7 µm used
to share a key because both radii were truncated to 250 µm. KiCad wrote two
padstacks, so native adoption refused the DSN with
`native DSN maps one pad geometry to inconsistent padstacks`.

The exporter now compares radii in nanometres. With `native_bridge_mode: "require"`
the example exports successfully, and `"prefer"` can use the native DSN. The Rust
writer also keeps the radii distinct, so `copperpour_pad_*` numbers can shift.
The copper check for a drilled pad now uses the same precision.

No call changes are needed. The manifest still records whole micrometres in
`corner_radius_um`. Use the padstack names to distinguish the two pads.

### `export_specctra_dsn` keeps fractional micrometres in via sizes (patch release)

Issue #1935. A net class's via diameter and drill were rounded to whole micrometres, so
KiCad's own DSN of a class with a 0.6004 mm via was refused with
`native DSN changed via geometry for class '<class>'`, and the Rust writer's DSN and the
session import used a 0.6 mm via instead of the class's. Via sizes are now kept to the
nanometre:

- `native_bridge_mode: "require"` exports such a board instead of refusing it as
  `plan_blocked`, and `"prefer"` uses KiCad's DSN instead of falling back to the Rust
  writer. A listed via of fractional size that no net's class uses is recorded as unused
  instead of refused with `native DSN via '<name>' is not a round through via`.
- The Rust writer's via padstacks have the class's diameter, to six figures as KiCad 10
  prints it. A locked via is compared with its class's via to the nanometre, so one that
  differs by less than a micrometre gets a `copperpour_locked_via_*` padstack of its own.
- The routing manifest moves to schema 13. A via padstack keeps the rounded `size_x_um`,
  `size_y_um` and `drill_um`, and adds `size_nm` and, for a used via, `drill_nm`.
- `plan_specctra_ses_import` and `apply_specctra_ses` place each via at the exact size and
  drill of the padstack the session names for it. They accept the via diameter Freerouting
  writes, twice the radius rounded to a step of the session's resolution: `8006` at
  resolution 10 for a 0.8005 mm via. KiCad's own import places such a via at the session's
  0.8006 mm. Manifests of earlier schemas import as before; one with `size_nm` or
  `drill_nm`, or a schema 13 one whose values no via can have, is refused.

Freerouting 2.5.0 shortens a via name such as `Via[0-1]_800.4:400.2_um` to
`Via[0-1]_800:400_um`, so its session of KiCad's DSN is refused as naming an unknown via
padstack; Freerouting 2.6.0 keeps the name. No change to calls is needed.

### Native Specctra export uses KiCad 11 IPC (minor release)

`export_specctra_dsn` with `native_bridge_mode` set to `prefer` or `require` now first
asks the connected KiCad 11 PCB Editor to run its own Specctra exporter over IPC
(`RunBoardJobExportSpecctraDsn`). The PCB Editor exports the open board, including
unsaved edits, with no plugin or setting. On a KiCad without that command (KiCad 10),
the opt-in ActionPlugin bridge runs as before. `disable` (Copperpour's Rust writer)
remains the default.

What callers see:

- A KiCad 11 IPC export succeeds with `method: "kicad11_native_ipc"`,
  `native_bridge_pid: null`, and `native_bridge_protocol_version: null`. KiCad writes to
  a temporary directory, normally beside the board, which Copperpour removes after
  reading the DSN and setting its name line to the requested output path.
- Under `require`, a failed KiCad 11 job, a KiCad without the PCB Editor
  (`kicad-cli api-server`), an unreadable DSN, or a DSN mismatch returns `plan_blocked`;
  a failed IPC call returns `handler_error` (lost or unreadable reply), `plan_blocked`
  naming KiCad's status (busy or not ready), or `editor_unavailable` (unreachable), with
  no DSN or manifest published. Under `prefer`, all of these fall back to the Rust writer
  with the reason in `native_bridge_diagnostics`.
- The board revision is read again only after KiCad's export succeeds (a change then
  returns `conflict` in both modes); after a failed export, `prefer` writes the Rust DSN
  from the first capture, and import refuses a session if the board has changed.
- Native DSN validation accepts both KiCad 10 and KiCad 11 formats: KiCad 11's copper
  zones as `(wire (polygon ...) (type protect))` with windows for fill-forbidding rule
  areas (each polygon must match a board zone and each window a rule area), board-edge
  keep-outs, rounded pad corners drawn outside the arc at the pad's nominal size, and
  fill-only rule areas without keep-outs (`native_keepouts_dropped` is `0`). Observed on
  KiCad 11.0.0-rc1, KiCad writes a window for a fill-forbidding rule area into every
  copper zone, even on layers where the rule area does not apply. Copperpour passes these
  windows on, so the router can see a hole in a zone that KiCad fills, while importing
  the result creates only tracks, arcs and vias and never changes the board's zones.
- When Freerouting repeats those zone polygons in its session, `plan_specctra_ses_import`
  and `apply_specctra_ses` accept a polygon when the board has a zone on that net and
  layer (adding no copper) and refuse any other as `malformed_file`. Earlier Copperpour
  versions refuse sessions that repeat KiCad 11 zone polygons in both tools without
  changing the board.

What to do:

- Accept `"kicad11_native_ipc"` in `export_specctra_dsn`'s `method` field alongside
  `"kicad10_native_actionplugin"` and `"kicad_ipc_snapshot"`, and treat
  `native_bridge_pid` and `native_bridge_protocol_version` as nullable.
- On KiCad 11, open the board in PCB Editor (not a headless `kicad-cli api-server`) and
  pass `native_bridge_mode: "prefer"` or `"require"`; no ActionPlugin configuration is
  needed. Update Copperpour before importing sessions from KiCad 11 zone DSNs, or pass
  `native_bridge_mode: "disable"` to keep using only the Rust writer.

### `export_specctra_dsn` keeps the fraction of locked track and via positions (patch release)

Issue #1998. The Rust writer rounded a locked track's end points and a locked via's
position to whole micrometres, so the router saw that copper up to 0.5 um per axis off the
board's. It now writes micrometres to six figures, as KiCad 10 does: 95.1236 mm is
`95123.6`. Coordinates of 1000 mm and over, once written to the micrometre, have six
figures too. A locked track is refused as zero length when both its ends are written as
the same point. Some tracks shorter than 1 um that were refused are now exported, and a
track of a few um at 1000 mm or beyond, or of about 1 um beyond 100 mm, can now be
refused. KiCad's native DSN and the manifest are unchanged. No change to calls is needed.

### `export_specctra_dsn` keeps the fraction of a locked track's width (patch release)

Issue #1996. The Rust writer rounded a locked track's width to whole micrometres, so a
6 mil (0.1524 mm) track became fixed copper 152 um wide. It now writes `152.4`, the
track's width to six figures, as KiCad 10 writes it. Whole-micrometre widths, KiCad's
native DSN and the manifest are unchanged. No change to calls is needed.

### Native Specctra export accepts net classes with equal rules (patch release)

`export_specctra_dsn` with `native_bridge_mode` set to `prefer` or `require` refused
KiCad's DSN (`require` returned `plan_blocked`; `prefer` fell back to the Rust writer) in
these cases, which it now accepts:

- Two or more net classes have the same track width, clearance and via. KiCad writes one
  DSN class for each, and the reason was
  `native DSN changed the routing-class count`.
- Every net is in a net class other than Default. KiCad still writes an empty
  `kicad_default` class, and the reason was
  `DSN contains an invalid or duplicate class 'kicad_default'`. This includes boards on
  which no other class uses the Default class's via, which KiCad lists all the same.
- A footprint on the back is saved at -90 degrees. The reason was
  `native DSN changed pin rotation for component ...`.

For an adopted native DSN, `routing_class_count` now counts the classes KiCad wrote that
hold a net, and each net's `class_name` in the manifest is its own KiCad class. The Rust
writer still groups nets by their rules, so the two modes can report different counts.

A DSN class whose width, clearance or via differs from the board's rules is still
refused; that reason now names KiCad's class and the net. Callers have nothing to
change.

### Specctra export adopts KiCad's DSN when a pin's turn differs by rounding (patch release)

`export_specctra_dsn` with `native_bridge_mode: "require"` refused KiCad's own DSN of some
boards with a finely turned footprint, for example one at -91.335421355 degrees ("native
DSN changed pin rotation for component '…'"), and with `"prefer"` it fell back to the Rust
writer. KiCad writes such a pin's turn as `360` where Copperpour has 0, or `9.99998e-09`
where it has `1e-08`. It now adopts a DSN whose pin turns are within 0.001 degrees of the
board's, modulo a full turn. A larger turn is still refused. Callers need no change.

### The Specctra round trip can route a subset of nets (minor release)

`export_specctra_dsn` takes two new optional arguments, which can't be
combined:

- `nets_to_route` routes only the named nets;
- `nets_not_to_route` routes every net except the named ones.

A net left out stays in the DSN with its pins, planes and locked copper, in a
class of its own, `copperpour_unrouted_NNNN`, with the same rules as its rule
group's `copperpour_class_NNNN`. Its pins stay because without them a net's
locked tracks would be fragments, joined only through its pads, which the
router would reconnect. The response lists the nets in `unrouted_nets`. Each
named net must be on a pad, and at least one net must be left to route. Net
selection works with the Rust writer only: with `native_bridge_mode` `prefer`
or `require` it is refused.

`route_specctra_dsn` finds the `copperpour_unrouted_NNNN` classes in the DSN and
puts them first in Freerouting's `autorouter.ignore_net_classes`, before any
classes the caller lists there: Freerouting joins a name that matches no class
with the names after it (KiCad's composite `A,B` classes), so a caller's name
listed before them could take one of them. It sends them as if the caller had
set them, so a Freerouting that does not apply the setting refuses the run. A
caller's `router_settings.autorouter` that is not an object, or an
`ignore_net_classes` that is not an array of names, is refused with
`invalid_argument` when the DSN has such classes.

Classes are read only from the DSN's `(network (class …))` declarations, with
keywords and class names in any case, as Freerouting reads them. Comments are
skipped as Freerouting skips them: `#` to the end of the line and `/* … */`
(not `/**` unless only `*`s follow up to the `/`), where a token starts, so
parentheses in a comment can't move a class out of `network`. A `#` or `/*`
inside a quoted string, inside a token, in the name after a keyword such as
`net`, or in the nets of a class or the pins of a net is part of a name, as in
Freerouting. So a net KiCad names `/*RST` can be left out of routing. A DSN
that names the prefix but does not parse is refused with `invalid_argument` on
`dsn_path`, as is one that is not UTF-8 and declares such a class, and one that
writes such a class anywhere else: commented out, in a string, outside
`network`, or in a list Copperpour does not know, where Freerouting may still
read it. A DSN path
that is not a regular file is not read and is refused as before. A finished
run's response names the classes in `ignored_net_classes`, empty when the DSN
has none. It doesn't list classes the caller ignores through `router_settings`,
and an error response doesn't carry the field.

KiCad's own DSN export keeps the user's net class names. A class that only starts
like an unrouted class, such as `copperpour_unrouted_signals`, is routed like any
other, and so is `copperpour_unrouted_0001,Default`, as KiCad writes a net class
that takes a value from Default. A name that goes on after the exact form with a
space, a quote or a parenthesis, such as `copperpour_unrouted_0001 x`, is refused
with `invalid_argument` on `dsn_path`. The exact form, the prefix and a number
from 1 up, padded with zeros to four digits, is reserved. When KiCad's DSN has a
class with such a name, `export_specctra_dsn` with `native_bridge_mode`
`require` returns `plan_blocked` with the class to rename, and `prefer` falls
back to the Rust writer, which does not use KiCad's class names. A DSN exported
from KiCad itself is not checked for this: `route_specctra_dsn` leaves that class
out of routing and names it in `ignored_net_classes`.

A Freerouting older than 2.6.0 skips ignored classes only in its routing passes:
its fanout and optimizer still put copper on those nets
([freerouting#952](https://github.com/freerouting/freerouting/issues/952)), and
it accepts the setting without complaint. `route_specctra_dsn` refuses a DSN
with left-out nets with `plan_blocked` on a release it knows is older, before a
job is created. A caller's ignored class with a name of the reserved form is
refused there too. The release comes from `serverInfo.version` in Freerouting's
`initialize` answer, else `serverVersion`. A release that does not name its
version is routed, and the import still refuses any copper on a left-out net. A
refusal before routing writes no Freerouting log, so the same call can be
repeated on a newer Freerouting.

Freerouting still counts the open connections of the nets it ignores, so
`unrouted_connections` is the board's count, and `success` is `false` while
any connection is open, left-out nets included. When nets were left out and
the count is not zero, the message says it can include their connections.
As before this change, when Freerouting's log can't be read the count is
`null` and `success` can be `true` though completeness wasn't checked; the
message says so. Don't take `success` alone as proof the board is complete.

The reverse manifest moves to schema 11, which lists the nets as
`unrouted_nets` and names their class in each net's `class_name`.
`plan_specctra_ses_import` and `apply_specctra_ses` refuse a session that adds
a wire or via on one of those nets. The list must be exactly the nets whose
`class_name` is an unrouted class, so a manifest edited to drop, empty or swap
it is refused. A Copperpour release from before this change refuses a schema
11 manifest: export and import with the same release. A manifest of an earlier
schema still imports, but not with an `unrouted_nets` field, even an empty one.

The manifest is bound to the board revision, not to one export. Two exports of
the same unchanged board, one with nets left out and one without, have the same
source hash, so the unrestricted export's manifest with the selected export's
SES imports with no net left out. Import a session with the manifest written
beside its DSN.

Typical uses:

- **Copper pours already connect a net.** Freerouting sees a pour as its plane
  outline rather than its fill, so it can add tracks and vias KiCad's
  connectivity doesn't need. Leave the net out, for example
  `nets_not_to_route: ["GND"]`.
- **Re-routing a few nets.** Clear them with `delete_routing`, lock the rest
  with `set_routing_lock`, and export with `nets_to_route` naming them.

### Native Specctra export records vias that no net uses (patch release)

Issue #1918. KiCad's native DSN lists its Default class's via even when every net is in
another class, and the size of each locked via. Freerouting repeats every listed via in
its session, and the import refused one that the manifest did not have. With
`native_bridge_mode` set to `prefer` or `require`:

- `export_specctra_dsn` now adopts the DSN of a board on which no net's class uses the
  Default class's via. It was refused before (`require` returned `plan_blocked`; `prefer`
  fell back to the Rust writer).
- The session of a board with a locked via whose size is no net class's now imports. It
  was refused after routing with `SES library contains unknown via padstack ...`, so such
  a board no longer needs `native_bridge_mode: "disable"`.

The reverse manifest moves to schema 12. A via that KiCad lists and no net's class uses
is in `padstacks` with the new `purpose` `unused_via` and no drill.
`plan_specctra_ses_import` and `apply_specctra_ses` accept it in the session's library and
refuse a session that routes with it. A Copperpour release from before this change refuses
a schema 12 manifest: export and import with the same release. A manifest of an earlier
schema still imports.

Callers that read the manifest's padstacks should expect the new purpose; others have
nothing to change.

### Stock libraries follow the configured `kicad_cli` installation (patch release)

Tools that read KiCad's stock symbols, footprints, or 3D models now search the
installation holding `kicad_cli` first (`share/kicad` beside its `bin` directory, or
`Contents/SharedSupport` inside a macOS app bundle), followed by the known installations
as before. Previously, with KiCad 10.0 and a 10.99 nightly both installed on Windows and
`kicad_cli` set to 10.0, a `${KICAD10_SYMBOL_DIR}` library resolved to the nightly. On
Linux and macOS, libraries in a KiCad installation outside the known paths were not found;
on those systems, a symlinked `kicad-cli` now resolves to the installation it points into.

Exported `KICAD<major>_SYMBOL_DIR`, `_FOOTPRINT_DIR`, `_3DMODEL_DIR`, and `_TEMPLATE_DIR`
variables still take precedence over installation folders. KiCad 11 variables are now read
ahead of 10, 9, and 8, and `search_3d_models` labels files found under
`KICAD11_3DMODEL_DIR` with that variable.

When multiple KiCad versions are installed, set `kicad_cli` to the one you use.

### `apply_template` writes template footprints and power flags (minor release)

Template components may now carry a `footprint` string, and templates may list
`pwr_flags` nets. A template whose component `footprint`, `pwr_flags` or
`no_connects` has the wrong JSON type is refused as `invalid_argument` for
`template_id` before anything is written. `apply_template` copies the footprint
onto each placed symbol and, after wiring, places a `PWR_FLAG` on one connected
pin of each listed rail. Results appear in `power_flags_placed` and
`power_flags_unresolved`; a blocked flag does not fail the call. If the saved
sheet already has a `power_out` pin on that net, including an existing
`PWR_FLAG`, no flag is written and the rail is reported in
`power_flags_placed` with `already_driven: true` and its `driven_by` pins. When wiring puts a
template `power_out` pin on a saved net that already has a `PWR_FLAG`, the
flag is not removed; it is reported in `redundant_power_flags` with the `net`,
the `flag` reference and its `driven_by` pins so the caller can delete it. A
flag on a pin that already has its rail reports `already_connected` and
`existing_reference` instead of a new `symbol`. Placement warnings from the
write (`text_overlaps`, `bounds_unresolved`) are kept on the placed entry when
they are not empty. Templates without these fields behave as before.

Templates may also list pins in `no_connects` (for example `J.SH` or `U.4`).
After wiring, `apply_template` hands each listed pin that wiring did not use to
`batch_add_no_connect` by name, so the handler checks saved connectivity, and
reports the pins it flagged in `no_connects_placed` and the rest in
`no_connects_unresolved`. Those flagged pins do not appear in
`unconnected_pins`. A write that may have landed after replacement, for a power
flag or a no-connect flag, returns `mutation_outcome_uncertain` instead of an
unresolved entry. That result keeps the completed work (`components_placed`,
connections, and marker results), names the uncertain target in
`uncertain_target` (`kind`, `net` and `pin`, or `pins`), and lists markers it
did not attempt in `markers_not_attempted`. The context also keeps
`redundant_power_flags` when the check ran before the uncertain write; it
omits the field when the check did not run.

### Schematic tools measure only the placed symbol body style (patch release)

`check_schematic_overlaps`, `check_placement`, `get_schematic_layout`,
`autoplace_schematic_fields`, `add_power_symbol`, `batch_add_power_symbol`,
`preview_block_placement`, `apply_template`, and tools that reuse overlap findings
(such as `compare_schematic_layout` and `apply_schematic_cleanup`) previously measured
placed symbols using the drawings and pins of all body styles defined on the library
symbol. They now measure only the placed body style, matching what KiCad draws. Parts
without an explicit body style default to style 1, legacy `(convert 2)` maps to style 2,
and a part whose placed style has no drawings or pins in its library symbol is treated
as not measurable instead of measuring other styles.

Parts with a single body style, including multi-unit parts, produce the same results as
before. In KiCad's stock libraries, alternate body styles differ by at most about 0.02
mm, so this change mainly affects custom or imported symbols whose body styles differ in
size. For multi-style parts, tools that place or edit from these measurements, such as
`add_power_symbol`, `batch_add_power_symbol`, `apply_template`,
`autoplace_schematic_fields` (when applying approvals), tools with
`autoplace_fields: true` (`add_schematic_component`, `batch_place_components`,
`rotate_schematic_component`), and `apply_schematic_cleanup`, can now save different
positions, orientations, or edits. Arguments, reply keys, refusal kinds, and how files
are written are unchanged.

No caller changes are needed unless you compare against stored outputs from earlier
versions for multi-style parts.

### Schematic tools read only pins of the placed symbol body style (patch release)

Schematic pin, net, wiring, and audit tools previously read a placed symbol's pins from
every body style on its library symbol instead of only the placed style KiCad uses. On
multi-style parts (including stock 74xx/4xxx gates and multi-style op-amps), pin queries
(`get_schematic_pin_locations`, `get_component_nets`, `get_net_connections`,
`get_net_components`, and `export_netlist_summary`) now list each pin once instead of
twice, and `audit_decoupling` counts only the placed style's power pins. Open pins and
single-pin nets are no longer hidden by duplicate pins, so
`validate_component_connections` can change from `valid: true` to `valid: false`, and
`find_single_pin_nets` and `validate_wire_connections` can report open nets or floating
wire ends that were missed.

On parts whose body styles place pins at different positions, `add_schematic_component`
and `add_power_symbol` no longer write a false junction or merge crossing nets at an
unplaced style's pin position. `connect_to_net`, `connect_pins`, `get_pin_net_name`, and
`get_pin_connections` now resolve the drawn pin instead of refusing with
`ambiguous_target`. `add_power_symbol` now accepts a two-style power symbol on a pin and
reuses it on later calls without `lib_id`, and `rename_schematic_net_label` ignores
hidden power pins from unplaced styles instead of refusing with `plan_blocked`. Following
KiCad, an unstated body style defaults to 1, `(body_style 2)` and legacy `(convert 2)`
select style 2, and `(body_style 0)` includes pins of every style.

Two refusals changed message or kind while continuing to refuse and write nothing. When a
requested pin exists only in an unplaced body style, `connect_pins` now refuses with
`stale_target` (`"<ref> has no pin <n> on placed unit <u>"`) instead of `plan_blocked`,
and `batch_connect_pins` still refuses with that reason in `errors`. In
`preview_block_placement`, a supporting part whose placed style draws no pins now blocks
with `"<ref>: only two-pin passive supporting parts can be placed"` instead of `"cannot
measure a block member envelope"`, or returns `invalid_argument` (`"has no pin '<n>' in
the selected unit"`) when a port pin on that part is named.

Parts with a single body style, including multi-unit parts, are unchanged, as are tool
arguments, reply keys, and how files are written. No caller changes are needed unless you
compare stored answers for multi-style parts or rely on the old `connect_pins` refusal
kind.

### 37 tools move to other toolsets, three of them new (minor release)

Tools of one workflow now share a toolset. Tool names, arguments and behavior are
unchanged, and every existing toolset name stays.

| Tools | Old toolset | New toolset |
|---|---|---|
| `export_specctra_dsn` | `pcb_export` | `autorouting` (new) |
| `route_specctra_dsn`, `check_freerouting` | `integration` | `autorouting` (new) |
| `plan_specctra_ses_import`, `apply_specctra_ses` | `pcb_routing` | `autorouting` (new) |
| `add_zone`, `list_zones`, `delete_zone` | `pcb_board` | `pcb_zones` (new) |
| `add_copper_pour` | `pcb_routing` | `pcb_zones` (new) |
| `refill_zones` | `pcb_export` | `pcb_zones` (new) |
| `plan_zone_stitching`, `plan_edge_stitching` | `pcb_copper` | `pcb_zones` (new) |
| `set_design_rules`, `get_design_rules`, `get_solder_mask_settings`, `set_solder_mask_settings`, `set_predefined_sizes`, `get_predefined_sizes`, `set_layer_constraints`, `set_custom_rule`, `delete_custom_rule`, `list_custom_rules` | `verification` | `pcb_rules` (new) |
| `create_netclass`, `get_netclasses`, `assign_net_to_class`, `delete_netclass` | `pcb_routing` | `pcb_rules` (new) |
| `get_drc_violations` | `pcb_export` | `verification` |
| `check_kicad_ui`, `launch_kicad_ui`, `open_board` | `verification` | `editor_navigation` |
| `copy_routing_pattern` | `verification` | `pcb_routing` |
| `set_board_layer_name` | `verification` | `pcb_board` |
| `add_board_text`, `set_footprint_field` | `pcb_board` | `pcb_text` |
| `get_schematic_layout`, `validate_wire_connections`, `validate_component_connections` | `sch_batch` | `sch_analysis` |

Load the new toolset before calling a moved tool by name. A client that loads only the
old one gets `toolset_not_loaded`, which names the new toolset. `call_tool`,
`auto_load_toolsets` and `eager_toolsets` need no change.

A build with the `freerouting` feature but without `jlcpcb` no longer lists
`integration`, because all of its tools moved to `autorouting`.

### A footprint without a reference no longer blocks live edits of others (patch release)

Issue #1881. When the open board held a footprint whose reference is empty, such as a
logo, these tools refused calls that named another footprint. They now succeed:

| Tools | Answer before |
|---|---|
| `edit_component`, `set_footprint_field`, `set_pad_net`, `set_placed_footprint_models` | `handler_error`: `Cannot read footprint inventory: footprint has no readable reference` |
| `list_footprint_fields` with `reference`, `edit_footprint_field` | `plan_blocked`, with the same reason |
| `delete_component` | `plan_blocked`: `Footprint inventory has an unreadable reference; no delete was sent` |
| `place_component` | `plan_blocked`: `The placement was not written`, although KiCad had placed the footprint |

If an earlier `place_component` call answered that way, look for the part on the board
before placing it again.

An empty `reference` alone still names no footprint in these tools. To edit a footprint
that has none, pass `edit_component` its `kiid` with `reference: ""`; `new_reference` can
then name it. A footprint inventory that cannot be read in full is refused as before.

### `update_pcb_from_schematic` refuses an update that would unlock a footprint's zone (patch release)

KiCad's API never sets or reads a zone's lock, so a footprint the sync updated came back
with every zone it owns unlocked: a locked rule area inside the footprint lost its lock
while the sync reported success
([#1832](https://github.com/Copperpour/Copperpour/issues/1832)). An update of a footprint
that owns a locked zone is now treated as one of a footprint that owns a group:

- it gets a `footprint_children_not_carried` diagnostic naming the footprint and how many
  locked zones it owns; its part is skipped, listed under `skipped_footprints`, and every
  other part is still synced, or, with nothing else to apply, the plan is a `conflict`;
- when only the footprint's sheet, footprint filters, symbol units or pad pins differ, it
  is left out with a `footprint_sheet_not_updated` note that refuses nothing.

Update such a footprint with KiCad's Update PCB from Schematic, which edits it in place,
or unlock the zone first. Arguments and response fields do not change.

### `update_pcb_from_schematic` accepts two pins on one pad (patch release)

Issue #1946. In a KiCad 11 project whose pin map puts two pins of a symbol on the same
pad, the call refused the whole board with "appears in more than one net", even with both
pins on one net. KiCad 11's netlist lists such a pad once per pin. On one net the pad is
now read once, with the first pin's function and type, as KiCad reads it. A pad on two
nets is still refused, also when a pin on it is unwired, since KiCad gives that pin a net
of its own. The arguments and the response are unchanged.

## v0.21.1

### KiCad PCM package no longer caps the KiCad version

The PCM package's version entry drops `kicad_version_max` (`10.99`), so KiCad's
Plugin and Content Manager offers it on KiCad 11 as well. KiCad 11 is not yet
verified end to end (#24); see the release notes for its known limitations.
KiCad 10 installs are unaffected.

### Per-OS KiCad PCM zips replace the merged 3-OS archive

The monolithic 3-OS KiCad PCM release archive (`copperpour-pcm-v<version>.zip`)
and the separate `copperpour-pcm-v<version>-linux-aarch64.zip` release asset
have been retired. Releases now publish one PCM zip per OS
(`copperpour-pcm-v<version>-linux.zip`, `copperpour-pcm-v<version>-macos.zip`,
and `copperpour-pcm-v<version>-windows.zip`), keeping each archive well under
KiCad's 100 MB addon repository download limit.

The published `copperpour-pcm-v<version>-linux.zip` bundles both `x86_64` and
`aarch64` Linux binaries (`plugins/bin-linux-x86_64/copperpour` and
`plugins/bin-linux-aarch64/copperpour`) behind `plugins/bin/copperpour`
(`packaging/pcm-launcher.sh`) and `plugins/settings_launcher.py`. The macOS zip
carries the universal binary at `plugins/bin/copperpour`, and the Windows zip
carries `plugins/bin/copperpour.exe`. Existing installations from the 3-OS
archive (`plugins/bin-macos/copperpour`) remain supported by
`settings_launcher.py`, `pcm-launcher.sh`, and `copperpour init`/`uninstall`.

To satisfy KiCad PCM's unique numeric version rule across per-OS entries, each
OS zip and submission entry stamps `patch * 10 + os` (`1` = Linux, `2` = macOS,
`3` = Windows; for example, `0.22.0` becomes `0.22.1`, `0.22.2`, and `0.22.3`),
while `copperpour --version`, Git tags, release filenames, and `.mcpb` bundles
retain `X.Y.Z`. `packaging/merge-pcm.py` now merges the two Linux architecture
zips into `copperpour-pcm-v<version>-linux.zip`, and
`packaging/pcm-submission-metadata.py` accepts the three per-OS zips and emits
three `versions` entries.

#### What callers and users should do

- Download the per-OS zip for your platform
  (`copperpour-pcm-v<version>-{linux,macos,windows}.zip`). Linux ARM64 users
  install `copperpour-pcm-v<version>-linux.zip` directly instead of a separate
  `linux-aarch64` zip.
- Existing KiCad PCM users on `0.21.0` upgrade cleanly to `0.21.1` and later without
  manual intervention.
- Release or packaging scripts invoking `packaging/merge-pcm.py` must pass the
  Linux `x86_64` and `aarch64` zips, and scripts invoking
  `packaging/pcm-submission-metadata.py` must pass the dual-arch Linux zip
  together with the macOS and Windows zips.

## v0.21.0

### `add_board_outline` runs its outline in one KiCad commit over live IPC (patch release)

Over live KiCad IPC, `add_board_outline` sent its lines and arcs as one `CreateItems`
batch outside a client commit. KiCad then publishes the items it accepted even when it
rejects others, so one rejected primitive left a partial outline on the live board, and
a retry added a second one.

The batch now runs inside one client commit, and Copperpour asks KiCad to drop it when
a primitive is rejected. When KiCad acknowledges the drop, the call fails with
`handler_error` and `recovery.evidence.rollback` is `"confirmed"`, with the
`commit_id`. When the drop is not acknowledged, the call fails with
`ipc_outcome_unknown` instead. When KiCad refuses the whole batch or its publication,
Copperpour likewise asks KiCad to drop the commit, and a publish answered with a reply of
the wrong type is reported as `ipc_outcome_unknown` without a drop. The saved board file
is not modified in any of these cases. After a rejected primitive or an uncertain
outcome, the recovery guidance still says to inspect the live board before retrying.

### `add_power_symbol` and `batch_add_power_symbol` take `lib_id` (minor release)

Issue #854. Both tools take an optional `lib_id`, such as `MyPower:GND`, that names the
power symbol to place. `power_net` stays the rail name and is written as each symbol's
Value. A `lib_id` whose definition has no power flag is refused as `invalid_argument` on
`lib_id` before anything is written. The symbol is not resolved, and `lib_id` not checked,
when `add_power_symbol` finds the pin already on the rail, or when
`batch_add_power_symbol` has nothing to place because every pin is already on the rail or
every stub is blocked; those calls answer as before.

When `lib_id` is omitted, the tools now use the library symbol of the first power
symbol on the sheet being edited whose Value is `power_net`, skipping an instance drawn
from a sheet-local copy of its definition. The definition must have exactly one pin:
a power output for `PWR_FLAG`, or a net-naming power input for other rail names.
Only when the sheet has no such match do they place
`power:<power_net>`, as before. A sheet that already draws `GND` from a project library
therefore gets that library's symbol, where it used to get KiCad's stock `power:GND`.
Pass `lib_id: "power:<power_net>"` to keep the stock symbol.

A reply that places a symbol reports the choice in `lib_id_source`: `argument`,
`existing_symbol` or `default`. `batch_add_power_symbol` also reports each placed
symbol's saved `lib_id` in `groups[].symbol.lib_id`.

An empty `power_net` is now refused as `invalid_argument` before the call runs; it used
to fail as `plan_blocked` when `power:` could not be resolved.
For placement on a named pin, a symbol with the wrong number of pins is refused on
`lib_id` when the caller supplied it, or on `power_net` otherwise.

For a rail whose name no library symbol has, pass a stock symbol with the rail as
`power_net`, for example `lib_id: "power:VCC"` with `power_net: "+24V_ISO"`. This replaces
the earlier advice to use `add_schematic_component`.

### `add_stackup_table` (minor release)

New `pcb_text` tool (`add_stackup_table`) that places KiCad's 7-column physical stackup
table (`Layer Name`, `Type`, `Material`, `Thickness`, `Color`, `Epsilon R`,
`Loss Tangent`) on an enabled board layer using English headers and values matching
`Build_Board_Stackup_Table`.

- **Arguments:** `board` (path to `.kicad_pcb`, required), `layer` (enabled canonical
  KiCad layer name or fixed alias; `Rescue` is refused, required), `x` and `y` (top-left
  coordinates in mm, required), and optional `units` (`"mm"` or `"mils"`, default `"mm"`;
  explicit `null` or any other value is refused with `invalid_argument`).
- **Behavior:** The table is a static snapshot and does not update automatically when the
  stackup changes later. Column widths are estimated from cell character counts (1.5 mm
  glyph width plus margins, rounded up to 0.5 mm) with 4 mm row heights, matching KiCad's
  table values rather than pixel-identical `Autosize()` dimensions. Bounds are checked so
  `x`, `y`, `x + width`, `y + height`, and column widths fit in KiCad's signed 32-bit
  nanometre range.
- **Modes:** On an open board in KiCad 10.0.7+, the table is created live via
  `CreateItems` inside a checked commit (`source: "ipc"`, `saved: false`). If the running
  KiCad does not support PCB table creation (`ISC_INVALID_TYPE`, `AS_UNHANDLED`, or
  `AS_UNIMPLEMENTED`), the empty commit is dropped and the tool returns
  `unsupported_capability` without modifying the saved file. When KiCad does not hold the
  board open (or IPC is unreachable with no lock), the tool appends the `(table ...)`
  S-expression using a revision-checked write (`source: "file"`, `saved: true`, plus
  `fallback_reason` and `warning`).
- **Verification:** Both paths read the placed table back and verify its UUID, layer,
  column count, column widths, row heights, cell count, text, layer, and bounds before
  returning success; a readback failure or mismatch returns `mutation_outcome_uncertain`.
- **Limits:** Older board format versions (`< 20200922`) and irregular copper stacks
  return `plan_blocked`. Expected refusals do not affect existing tools.
- **Call policy:** Classified in `OTHER_TOOLS` in `call_tool_policy.rs`, so `call_tool`
  runs it only when `call_tool_allow_writes = true`.

### `add_wire` and `batch_add_wire` report wire UUIDs and the junctions they add (minor release)

Issue #920. Both responses gain keys; existing keys keep their meaning.

`add_wire`'s `added_wire` now carries the new wire's `uuid` beside `x1`, `y1`, `x2`
and `y2`. A new `junctions_added` lists the junction dots the call wrote, as
`[{x, y}]` in millimetres, the form `add_power_symbol` uses. A dot that was already on
the sheet at that point is not listed.

`batch_add_wire` keeps `added_wires`, the count. A new `wires` lists each added wire
with its `uuid` and endpoints, in input order, and a new `junctions_added` lists the
dots the call wrote, as in `add_wire`.

Callers that read the sheet back to find a new wire's UUID, for
`delete_schematic_wire`, or to learn whether a dot went in, can use these keys
instead.

### `align_components` refuses to land a pad on another net's copper (minor release)

`align_components` now runs the copper check that `set_component_placements`,
`move_component` and `rotate_component` run on a live board
([#261](https://github.com/Copperpour/Copperpour/issues/261)). Before any
change it tests each aligned footprint's pads, at their aligned position,
against the vias, tracks and arcs of other nets, and refuses the whole
alignment as `plan_blocked` if a pad would overlap one: no commit is opened
and nothing moves. As for the other three tools, only overlap counts;
clearance, zones and the pads of other footprints, including others in the
same alignment, are not checked. A check that cannot complete, for example
because KiCad gives no outline for a pad, also refuses the alignment as
`plan_blocked`, whatever `allow_copper_conflicts` says.

It takes the same two optional booleans, both default `false`:

- `allow_copper_conflicts: true` aligns anyway despite conflicts and still
  returns them, with a `warning`.
- `dry_run: true` moves nothing and returns the check, `dry_run: true`,
  `source`, and `count` and `placements`, each footprint's `reference` with
  its `current` and `target` pose (`x`, `y`, `rotation`).

The success response and the conflict refusal now carry `copper_check`, in
the same form as the other three tools. `aligned_count` and `components` are
unchanged.

A reference no footprint carries is now refused in the check, before any
commit, with the reason `footprint <reference> not found on board`
(`footprints <a>, <b> not found on board` when several are missing). The
error kind is unchanged: `invalid_argument`, naming the first missing
reference as `references[i]`.

### `apply_copper` applies a dry-run plan by its revision alone (minor release)

Issue #1018. An `apply_copper` call with `dry_run: false` and
`expected_plan_revision` may now omit both `tracks` and `vias`. It then takes
the plan of the dry run that returned that revision. The server process keeps
the plans of its last 8 dry runs. A kept plan for a different board path is
refused as `stale_target` before contacting KiCad. On the same board path,
the kept plan is checked as an inline plan is: it is resolved against the
live board (a net or layer the board no longer has is `invalid_argument` on
that item), and a revision mismatch is `stale_target`. Nothing is written in
either case. Commit, read-back and the response are unchanged.

If the server does not hold that plan (it restarted, 8 newer dry runs
replaced it, or the dry run went to another server process), the call is
refused as `invalid_argument` on `expected_plan_revision` before anything is
sent to KiCad. Send `tracks` and `vias` with the revision, or dry-run again.

Calls that send `tracks` or `vias` work as before. Before this change, an
apply without either was refused as an empty plan (`invalid_argument` on
`tracks`).

### `plan_specctra_ses_import` and `apply_specctra_ses` import a wire Freerouting marks `protect` (patch release)

`plan_specctra_ses_import` and `apply_specctra_ses` refused a session in which a
wire carried `(type protect)`, with "unsupported SES field 'type' inside 'wire'",
though they took the same mark on a via (#1579). Freerouting 2.6 writes it on the
exit stubs it places at fine-pitch pins until it releases them after the
optimizer, on stubs it keeps because releasing them would open a connection, and
on the BGA escapes it commits, which it does not release. Such a wire now imports
as ordinary, unlocked copper, as the via does and as KiCad's own SES import does.
A session refused for such a wire now imports; no call changes. A stub Freerouting
never connected imports as a dangling track, which KiCad's DRC reports. Any other
wire or via type is refused, and the refusal now names the net and the type.

### `apply_template` keeps parts on the page and completes the bundled maps (minor release)

`apply_template` used to place every part in one column below
`position_x`/`position_y`, however far that ran past the page. On default A4,
`stm32_minimal` ran to y=405 (#89). When the sheet's drawing area is known, the
column now continues in new columns to the right. Each new column is level with
the first part's top and starts before the next part would reach the frame's
bottom or the title block. Placement measures symbol bodies, pins, and visible
fields. Clearance grows with the widest planned net label, including generated
names and names changed by `net_mappings`. The layout uses the drawing area
read during preflight. Read the placed positions from `components_placed` as
before; they differ from earlier releases.

When the parts still cannot fit inside the frame, for example from a position
near its edge, the call returns `plan_blocked` with `operation: "apply_template"`
and writes nothing. The message names the part and the frame edge it would come
too close to. Move the template away from that edge; for the right or bottom
edge, a larger page or a sheet of its own also helps. When the drawing area
cannot be read, for example on a `User` page size, placement stays one column as
before, and the new `drawing_area_unavailable` field gives the reason (the same
reason `check_schematic_page_fit` reports).

The bundled `usb_c_5v_sink` and `buck_converter` maps now wire every part.
`usb_c_5v_sink` uses `Power_Protection:PRTR5V0U2X` for its ESD protection
instead of a 2-pin `Device:D_TVS` and wires it and the VBUS capacitor.
`buck_converter` wires EN, the input, output and bootstrap capacitors and the
feedback divider; on a sheet with no conflicting labels it reports no
`connections_unresolved` entries. Its switch node keeps the name it had.

### `batch_connect_to_net` failures are typed refusals (patch release)

When every pin in a `batch_connect_to_net` call failed, it set `isError`
with the per-pin reasons in `errors` but, unless a pin's label anchor was
blocked, no structured `error` — so observers and bug-report capture read
it as the generic `handler_error` (#1417). It now always returns
`error.kind: "plan_blocked"` with `operation: "batch_connect_to_net"` and
`reasons` holding the same strings as `errors`, plus a `message`. For a
blocked anchor mixed with other failures, `reasons` now lists every pin's
reason; before, it listed only the blocked anchors. Read `reasons` (or
`errors`), correct the reference, pin number or stub obstacle it names,
and retry. Nothing was written before and nothing is written now.

A schematic that cannot be found now returns `file_not_found` (with
`path` and `absolute_path`) instead of `handler_error`; check the path
and retry. A directory given as the schematic now returns
`invalid_argument` naming the `schematic` field; pass a file instead. A
schematic that is not valid UTF-8, does not parse, or is not a
`(kicad_sch ...)` document now returns `malformed_file` with the bounded
parse reason instead of `handler_error`; restore a good copy of the sheet
(for example from version control or a backup), or pass a schematic file,
and retry. Partial success is unchanged: when at least one pin connects
the call is not an error and failed pins stay in `errors`. Successful
responses are unchanged.

### `batch_place_components` all-fail batches are typed refusals (patch release)

When every entry in a `batch_place_components` call was refused and at
least one entry failed for a reason other than an invalid argument — an
unresolvable symbol, a blocked reference check, a refused placement —
the call set `isError` with the per-entry reasons in `errors` and
`failures` but no structured top-level `error`, so observers and
bug-report capture read it as the generic `handler_error` (#1653). It
now returns `error.kind: "plan_blocked"` with
`operation: "batch_place_components"` and `reasons` holding the same
strings as `errors`, plus a `message`. Read `reasons` (or `errors`, or
the per-entry `failures` with their own `kind` fields), correct what the
entry's reason names, and retry. A batch whose every entry is refused as
an invalid argument still returns `error.kind: "invalid_argument"` on
`components`, unchanged. Nothing was written before and nothing is
written now. Partial success is unchanged: when at least one entry
places, the call is not an error and failed entries stay in `errors`.

### Footprint copper with solder mask on the board (minor release)

A footprint whose copper graphics have their solder mask open (`(layers "F.Cu" "F.Mask")`,
or `B.Cu` / `B.Mask`, as `set_footprint_graphics` writes them) could not be put on a
board before: placing it, refreshing it from its library and flipping it on a closed
board refused the whole footprint, because such copper has no single `(layer …)`.

Now:

- `place_component`, `place_component_array`, `add_mounting_hole`, `duplicate_component`
  (which builds the copy from the library), `repair_corrupted_footprints` and
  `update_pcb_from_schematic` (for the footprints it adds) send each such shape with its
  mask, and with its own margin when it has one. KiCad's API carries the mask from KiCad
  10.0.7. On an older KiCad the footprint is placed with that copper but without the mask,
  and `not_carried` says so: "the solder mask openings on N copper graphics require KiCad
  10.0.7 or newer (connected KiCad is …)", or "the solder mask opening on 1 copper graphic
  requires …". A footprint that `update_pcb_from_schematic` added so keeps its library id,
  so a later sync does not restore the mask; on KiCad 10.0.7 or newer,
  `update_footprints_from_library` (or KiCad's Update Footprints from Library) does, as
  the sync's `not_carried` says.
- `place_component` on a closed board writes such copper with its mask and margin; on
  `B.Cu` each shape moves to the other side with its mask, as KiCad's flip does.
- `update_pcb_from_schematic` replaces a footprint with one that has such copper on
  KiCad 10.0.7 or newer. On an older KiCad the replacement is refused as
  `unsupported_library_footprint`, naming copper with its solder mask open.
- `update_footprints_from_library` takes such a footprint on KiCad 10.0.7 or newer. A
  changed mask or margin is a `graphics` change, and the update keeps the mask on the side
  the footprint is on. On an older KiCad the footprint is skipped as
  `unsupported_library_footprint`, naming copper with its solder mask open.
- `flip_component` on a closed board flips such copper with its mask and margin, as
  KiCad's flip does. A copper graphic with any other layer list is refused by name.
- `list_board_footprint_graphics` reports `solder_mask: true` on such copper, and
  `solder_mask_margin_mm` when it sets its own margin. KiCad reports the mask from 10.0.7,
  so an older KiCad lists the copper without it. A shape moved off F.Cu or B.Cu keeps
  KiCad's mask flag but opens no mask, and lists neither key.
- A library graphic that repeats its `layer`, `layers` or `solder_mask_margin` clause is
  refused by name by the tools above that read the library and by
  `set_footprint_graphics`, and `flip_component` on a closed board refuses a board
  graphic that repeats its `layer` or `layers`. KiCad never writes a repeat, and its
  parser would read the last clause where these tools read the first.

### `check_board_page_fit` checks the saved board against its drawing sheet (minor release)

Pass `board`, the path to a `.kicad_pcb`, to this read-only `pcb_export` tool.
Save first: `sources` and `source_evidence` describe the saved board and exclude
unsaved editor changes. `get_board_extents` and `set_board_page` keep their
existing behaviour.

`drawing_sheet` identifies the built-in sheet or the worksheet selected by
`pcbnew.page_layout_descr_file` in the sibling `.kicad_pro`. The built-in
sheet has 10 mm margins and a 2 mm band. For a custom sheet the check reads
the setup margins, repeated frame and rectangle marked `rect around the title
block`. See `drawing_area_unavailable` if it cannot establish that geometry.
An absent project selects the built-in sheet. A project path that does not
resolve to a regular file leaves the drawing sheet unknown.

`findings` lists the Edge.Cuts box and individual item boxes that extend past
the inner frame or enter the title block. Touching a boundary is allowed.
`outline_bbox_mm` includes the stroke of board and footprint Edge.Cuts shapes.
`measured_items_bbox_mm` encloses all measured items, including overhangs.
Boxes use `[left, top, right, bottom]` in mm. `plotted_paper_mm` gives the plotted
dimensions, rounded to whole mils. A box can overlap even when the ink does not.
Bézier boxes include the control points and can extend beyond the curve.

- `fits: false` means at least one measured box conflicts, even if other
  measurements are missing.
- `fits: true` requires complete coverage and no conflict.
- `fits: null` means no known conflict, but the check is incomplete. Inspect
  `outline_bbox_mm`, `drawing_area_unavailable`, `skipped_item_count` and
  `unmeasured_item_counts`. Unmeasured items include free text and visible
  footprint fields, footprint tables and board reference points. The check
  uses saved `get_board_extents` boxes and also measures public footprint
  graphics and text boxes on the four user annotation layers that KiCad
  excludes from the footprint box. Visible Reference and Value fields count
  as gaps even on private layers.

For `legacy_page` or `legacy_modules`, resave the project and board in KiCad
10. The check cannot verify a legacy drawing sheet or measure old modules.

For a complete non-fit, `suggestion` tries landscape ISO sizes A5 through A0
whose long and short sides are each at least the current length. It returns
the smallest one on which the combined items box clears the inner frame and
title block by at least 5 mm. `translation_mm` centres that box on the sheet,
rounded to whole millimetres for Move Exactly, positive right and down. The
check uses the rounded move. `suggestion` is `null` when the board fits,
coverage is incomplete or no such move was verified.

### `check_freerouting` gives the JAR `-help` probe 30 seconds (patch release)

`check_freerouting` previously timed out its `-help` JAR check after 10 seconds even
though its MCP bridge startup check already allowed 30 seconds. On slow runners or cold
JVMs, Freerouting startup could exceed 10 seconds and report `available: false` and
`version_checked: false` for a working installation.

The `-help` probe now waits up to 30 seconds before timing out (reporting
`"Java command timed out after 30 seconds"` in `version_output`), matching the MCP bridge
startup budget. The `java -version` check keeps its 10-second timeout. Callers need no
changes.

### `compare_schematic_layout` accepts a redundant variant Value override (patch release)

For `${R1:Value:Lite}`, callers can add or remove a `Lite` override equal to
R1's placed literal Value. This check requires the spelling `Value`, a single
root instance with the matching saved reference and no competing variant on
that instance. Unresolved expressions can still block comparison.

### Project config tools return `invalid_argument` for invalid `project_dir` and refuse broken symlinks (minor release)

`save_project_config`, `load_project_config`, and `add_design_rule` (when `scope` is
not `"user"`, after validating the required `rule` argument) used to return a generic
`handler_error` when `project_dir` was omitted and no default `project_dir` was
configured on the server. They now return `invalid_argument` with `error.field` set
to `"project_dir"`, before reading or writing any project config file.

`save_project_config`, `load_project_config`, `add_design_rule` (when `scope` is not
`"user"`), `get_effective_config`, and `list_design_rules` also now refuse a blank or
whitespace-only `project_dir` (and, on direct handler calls, a non-string or `null`
`project_dir`) with `invalid_argument` on `project_dir` instead of resolving relative
to the server's working directory or falling back to the server default. On
`get_effective_config` and `list_design_rules`, this validation runs before resolving
the per-user config path, so a blank `project_dir` returns `invalid_argument` even
when the per-user path cannot be resolved. When `project_dir` is omitted on
`get_effective_config` and `list_design_rules` with no server default, they still
resolve and read the user configuration and, on success, report `"not_configured"`
for the project half.

A broken symbolic link at the user or project configuration path (`load_user_config`,
`save_user_config`, `load_project_config`, `save_project_config`,
`get_effective_config`, `add_design_rule`, `list_design_rules`) is now refused with
`invalid_configuration` (`unreadable: broken symbolic link (...)`) before writing,
instead of being treated as absent on read or returning a `conflict` on save.

Pass a non-empty `project_dir`, or omit `project_dir` when relying on a configured
server default, and branch on `error.kind == "invalid_argument"` with
`error.field == "project_dir"`. For `invalid_configuration`, repair or move the
config file or broken symbolic link before retrying.

### `connect_pins` sheet-read failures are typed refusals (patch release)

`connect_pins` now classifies its sheet read as `batch_connect_pins`,
`connect_to_net`, `connect_passthrough` and `add_schematic_connection` do
(#1516). A schematic that cannot be found returns `file_not_found` (with
`path` and `absolute_path`) instead of `handler_error`; check the path and
retry. A directory given as the schematic returns `invalid_argument` naming
the `schematic` field instead of `handler_error`; pass a file instead. A
schematic that is not valid UTF-8 or does not parse returns `malformed_file`
with the bounded parse reason instead of `handler_error`. A file that parses
but is not a `(kicad_sch ...)` document also returns `malformed_file` now;
before, it reached pin lookup (a board, for example, returned `stale_target`
with `outcome.source: "saved_file"`). For `malformed_file`, restore a good
copy of the sheet (for example from version control or a backup), or pass a
schematic file, and retry.

Each of these refusals keeps the `outcome` that `handler_error` carried here:
`status: "failed"`, `source: "preflight"`, `completed: 0` and a
`whole_request` retry. Nothing is written. Successful responses are
unchanged.

### Connect tool failures are typed refusals (patch release)

When every pair in a `batch_connect_pins` call failed, the call set
`isError` with the per-pair reasons in `errors` but no structured
`error`, so observers and bug-report capture read it as the generic
`handler_error` (#1459). It now always returns
`error.kind: "plan_blocked"` with `operation: "batch_connect_pins"` and
`reasons` holding the same strings as `errors`, plus a `message`. Read
`reasons` (or `errors`), correct the reference or pin it names, and
retry. Nothing was written before and nothing is written now. Partial
success is unchanged: when at least one pair connects or was already
connected, the call is not an error and failed pairs stay in `errors`.

In `batch_connect_pins`, `connect_to_net`, `connect_passthrough` and
`add_schematic_connection`, a schematic that cannot be found now
returns `file_not_found` (with `path` and `absolute_path`) instead of
`handler_error`; check the path and retry. A directory given as the
schematic now returns `invalid_argument` naming the `schematic` field;
pass a file instead. A schematic that is not valid UTF-8, does not
parse, or is not a `(kicad_sch ...)` document now returns
`malformed_file` with the bounded parse reason instead of
`handler_error`; restore a good copy of the sheet (for example from
version control or a backup), or pass a schematic file, and retry.
Successful responses are unchanged.

### `create_footprint` adds a fabrication reference by default (minor release)

With pads, `create_footprint` now centres one `${REFERENCE}` user text on the
fabrication outline. It follows the outline's layer, with mirrored text on B.Fab.
The Reference field stays on silkscreen. A footprint without pads gets no fabrication
outline or user text.

If you already add a fabrication reference, pass `fab_reference: false` to keep the
previous output. The default text is 1 × 1 mm with a 0.15 mm stroke and may extend
beyond a small outline. To resize it, get its `item_id` from `get_footprint_info`
with `include_graphics: true` and use `set_footprint_graphics` in `replace` mode.

### `create_footprint` takes `pin1_mark` to leave out the pin-1 marks (minor release)

Issue #1189. `create_footprint` takes an optional boolean `pin1_mark`, default `true`.
Calls that omit it, or pass `true`, write what they wrote before. For a footprint with
pads, that is a fabrication outline with its corner nearest pin 1 cut and, when
`silkscreen` is `outline` or `pin1_only` and a position clears the pads, a pin-1 dot on
the silkscreen.

With `pin1_mark: false`, for parts without polarity such as resistors and capacitors,
no dot is drawn and the fabrication outline (F.Fab, or B.Fab for back-only copper) is a
plain `fp_rect`, as in KiCad's stock `C_0805_2012Metric`. The silkscreen outline follows
`silkscreen` as before, and the result reports `pin1_marked: false`.

`pin1_mark: false` with `silkscreen: pin1_only` is refused as `invalid_argument` on
`pin1_mark` before anything is written. Use `silkscreen: none` for no silkscreen
graphics.

### `create_symbol` escapes pin names and numbers (patch release)

A double quote in a pin `name` or `number` could break the library, and a
literal `\n` could be read back as a newline. Pass the intended pin text
as a JSON string. Remove any extra S-expression escaping you added to work
around this.

### New tool `delete_footprint` (minor release)

`delete_footprint` (toolset `library_maintenance`) removes a footprint from its `.pretty`
library, as KiCad's footprint editor does: `library_path` and `footprint_name`, as
`rename_footprint` takes them. The name must match the file name exactly, case included.
It refuses a folder that is not a `.pretty` library (`invalid_argument` on
`library_path`), a library the system will not remove from and, on Windows, a read-only
footprint file, which KiCad does not remove there (`plan_blocked`), a footprint file that
went away after the library was listed (`file_not_found`), and one that changed or went
away after it was read (`conflict`). Only regular `*.kicad_mod` files are footprints, the
extension matched case-sensitively except on Windows, as KiCad lists them. A directory
sync that fails once the file is removed returns `mutation_outcome_uncertain`. The answer
gives the `removed_path` and a `kept_references` note: symbols and placed footprints that
name the footprint keep that library id, which no longer resolves, as after a delete in
KiCad.

`rename_footprint` and `delete_footprint` hold a lock on the library folder for the whole
call, so a call on a library waits while the other works on it; a delete can no longer
remove a rename's new file before the rename has removed the old one. Their arguments and
answers do not change.

### Live `delete_graphics` matches exact IPC graphic type names (patch release)

Live `delete_graphics` skips IPC messages whose declared type only ends in
the expected qualified name. This can change the match and deletion counts
when using a custom IPC peer. KiCad replies and saved-board deletion are
unchanged.

Custom peers should put the exact `kiapi.board.types.<Message>` name in the
last component of each graphic's protobuf `Any` type URL. The URL prefix can
vary, and a bare exact name also works.

### `delete_graphics` types unreadable-board and unnamed-graphic refusals (minor release)

`delete_graphics` returned the generic `handler_error` for these failures, which
stop it before it deletes anything (#1575). When it reads the saved board, with or
without `dry_run`, a board file that cannot be found now returns `file_not_found`
(with `path` and `absolute_path`); check the path and retry. A directory or an
empty path given as the board now returns `invalid_argument` naming the `board`
field; pass the `.kicad_pcb` file instead. A board file that is not valid UTF-8
now returns `malformed_file` (with `path` and the read error); restore a good copy
of the board and retry. Each message starts with "Nothing was deleted".

When KiCad holds the board, a deletion whose filter matches a graphic that KiCad
lists without an identifier now returns `plan_blocked`, worded as Copperpour's own
refusal. No matching graphics are deleted. Delete that graphic in KiCad, or narrow
`layer`, `types` or `uuids` so it no longer matches, and retry. This refusal no
longer carries the `recovery` object of a failed KiCad call (`cause: "unknown"`,
`mutation_outcome: "unknown"`): nothing was applied. A `dry_run` still lists such
a graphic with an empty `uuid`.

Successful responses are unchanged.

### `export_manufacturing_package` refuses a missing board or a file as `output_dir` before exporting (patch release)

When `export_manufacturing_package` exports from the saved board (any package
but a JLCPCB assembly package) and the board file does not exist, it now returns
`file_not_found` with the board path (`error.path`). It returned a reportable
`handler_error`, and with a non-empty `gerber_layers` it first created
`output_dir` and returned an incomplete package. When `output_dir` is a file,
lies under one, or holds a file named `gerbers` where the package's Gerber
folder goes, it now returns `invalid_argument` with `error.field` `output_dir`
instead of `handler_error`. In both cases nothing is exported or written, and
the refusal is not reported as an issue.
`generate_jlcpcb_order_link` builds the same package, so a PCB-only order of a
missing board returns the same `file_not_found`.

An incomplete package still returns `handler_error` with the files it wrote.
Successful responses are unchanged.

Callers should branch on `error.kind`: for `file_not_found`, pass the path of a
saved `.kicad_pcb` file; for `invalid_argument` with `error.field` `output_dir`,
choose another `output_dir` where the `gerbers` folder can be created, or move
the file the message names.

### `export_schematic_pdf` types its expected refusals (patch release)

Issue #1595. `export_schematic_pdf` now returns typed errors for the following
failures, without publishing a PDF, replacing an existing PDF, or capturing a
report. Parent directories created while preparing an export may remain.

- A `schematic` that does not exist or cannot be reached because a regular
  file blocks its path: `file_not_found`, with `path`, `absolute_path`, and
  the operating system's diagnostic in the message. An empty path, a path
  with a NUL byte, or a target such as a directory that is not a regular file
  returns `invalid_argument` on `schematic`. Permission denied when looking up or opening it
  returns `plan_blocked` with `operation: "export_schematic_pdf"`. Check the
  path and the server account's access.
- An `output` without a filename, with a NUL or trailing slash or backslash,
  or naming an existing directory returns `invalid_argument` on `output`.
  The same kind is returned when a file, permissions, a read-only filesystem,
  or a missing output root prevents preparing the staging directory, or
  kicad-cli exits with code 4 because it cannot prepare its output directory.
  Choose a file in a writable directory.
- When starting kicad-cli reports that the executable was not found, the tool
  returns `plan_blocked`. Install KiCad 10 or point the Copperpour `kicad_cli`
  setting to the executable.
- When kicad-cli exits with code 3 because it cannot load the schematic, the
  tool returns `malformed_file` with the input path and CLI diagnostic. Open
  the schematic in KiCad to diagnose the load failure.

Unexpected failures such as other exit codes, timeouts, missing artifacts
after a successful CLI exit and rename failures remain reportable.
Unexpected output preparation failures include the destination and the cause
in the caller's diagnostic.
Successful responses keep their existing fields.

### `export_specctra_dsn` exports custom-shape pads through KiCad's native exporter (patch release)

`export_specctra_dsn` used to refuse any board with a custom-shape pad in every
`native_bridge_mode`, with `error.kind: "handler_error"`, before the native
exporter was asked. Custom pads now pass the shared checks, and only KiCad's
native exporter writes them:

- With `native_bridge_mode: "prefer"` or `"require"`, the export succeeds when
  the KiCad 10 native bridge is available and its DSN passes adoption, as for
  any other board. KiCad writes each custom pad as a polygon. Adoption checks a
  custom pad's pin, net and placement as before, and that its copper is one
  polygon on each of the pad's layers. In the manifest, such a padstack has
  `shape: "custom"` and the anchor's size, and `supported_profile.pad_shapes`
  lists `custom`.
- `native_bridge_mode: "disable"`, and `"prefer"` when it falls back to the
  Rust writer, refuses with `error.kind: "plan_blocked"`
  (`operation: "export_specctra_dsn"`) and names the pad, before writing
  anything. To export such a board, install the native bridge and use
  `"prefer"` or `"require"`; a `"prefer"` refusal also lists why the native
  export was not used.

### `export_specctra_dsn` exports locked vias of any size (patch release)

`export_specctra_dsn`'s Rust writer refused a board with a locked via whose diameter or
drill differs from its net class's via, with "locked via on net '<net>' is
<diameter>:<drill> um, but its effective via rule is <diameter>:<drill> um", so a net
whose locked vias come in two sizes could not be exported with any class setting. It now
writes such a via as fixed wiring on a padstack of its own size, one per diameter and
drill (`copperpour_locked_via_0001`, ...), as KiCad's own Specctra exporter registers a
padstack per via size. The structure's via list, each class's `use_via` and the routing
manifest keep the classes' vias alone, so Freerouting places new vias at their class's
size, and `plan_specctra_ses_import` and `apply_specctra_ses` read its session as before,
since Freerouting leaves fixed vias out of the session. No call changes. A locked via on
a net the DSN does not route is still refused.

When `native_bridge_mode` `"prefer"` or `"require"` adopts KiCad's DSN, nothing changes:
KiCad lists such a via's padstack among the structure's vias, Freerouting writes it to the
session's `library_out`, and the import refuses it as an unknown via padstack. Export such
a board with `"disable"`.

### `export_specctra_dsn` adopts KiCad's DSN for rectangular pads of an odd micrometre size (patch release)

KiCad's native exporter writes a rectangular pad's corners as half its size, so a
side of an odd number of micrometres puts them on a half micrometre, for example
`(rect F.Cu -362.5 -261 362.5 261)` for the stock
`Sensor_Audio:Knowles_LGA-5_3.5x2.65mm`'s 0.725 x 0.522 mm pads. Native adoption
used to refuse such a board with
`native correlation requires integer-micrometre rectangle corners`. It now compares
those corners exactly. When the KiCad 10 native bridge is available and its DSN
passes the remaining adoption checks:

- `native_bridge_mode: "require"` exports the board instead of refusing it as
  `plan_blocked`.
- `"prefer"` uses KiCad's DSN (`method: "kicad10_native_actionplugin"`) instead of
  falling back to the Rust writer (`"kicad_ipc_snapshot"`). A board that also has a
  custom-shape pad, which the Rust writer refuses, now exports.

Otherwise `"prefer"` falls back to the Rust writer as before, and `"disable"` is
unchanged.

### `export_specctra_dsn` builds its boundary from every `Edge.Cuts` shape (minor release)

The Rust writer took its boundary only from the board's own `Edge.Cuts` lines and arcs,
so a board whose outline a footprint draws, such as a card edge connector's tongue, a
board outlined by a rectangle, a circle, a polygon or a curve, or a board with a hole in
it, was refused although KiCad exports it. It now builds the boundary as KiCad does
(`BOARD::GetBoardPolygonOutlines` at KiCad 10.0.8): every `Edge.Cuts` line, arc,
rectangle, circle, polygon and Bézier curve of the board and of its footprints, placed
where KiCad places them, is chained end to end. Curves are flattened within the project's
`max_error`, read from the saved `.kicad_pro` only when a curve is drawn; a
polygon's own arcs are walked at 1 µm, as KiCad walks them, whatever `max_error`
is. A footprint's loop that has a pad outside it, or a footprint that draws more
than one outline, is a hole, as in KiCad, and so is a loop inside the outline. Each
hole is written as a `(keepout "" (polygon signal 0 ...))` ahead of the rule-area
keep-outs, as KiCad's exporter writes it; the strict session import is unchanged and takes
a session for such a board. The manifest's `supported_profile.outline` now reads "one
closed loop of Edge.Cuts shapes, with curves flattened within board max_error, and the
loops inside it as keep-outs".

A board that was accepted can now export a different DSN, and what to do about it:

- The footprints' `Edge.Cuts` shapes are now read, where they were passed over, and
  chained with the board's own. A footprint's closed loop inside the outline, which was
  ignored, is now a keep-out, whether a pad lies outside it (KiCad's cut-out) or not, and
  a footprint's loop with no pad outside it round the board's own outline is now the
  outline, the board's loop a keep-out. Check that each loop is meant; take a loop off
  `Edge.Cuts` to leave it out.
- Ends 0.01 mm or less apart now join where they were refused. A chain closes on a gap of
  up to and including 0.01 mm, and two shapes link across a gap strictly under it. A
  coordinate that sat on a half micrometre can round to the next micrometre. Nothing to
  do; a board that exported chains the same.
- Which curve vertices are written can differ from KiCad's. Every vertex stays within
  `max_error` of the curve, as before for arcs. Nothing to do.

A board that was exported can now be refused, and what to do about it. Each is a board
whose own `Edge.Cuts` are lines and arcs that close in one loop: any other was refused
before, whatever its footprints draw.

- An outline of the board's own lines and arcs that crosses itself, such as a bow tie of
  four lines, or touches itself away from a vertex, was exported as drawn and is now
  `plan_blocked`: KiCad writes the bounding box for the bow tie. Redraw the outline.
- A footprint's `Edge.Cuts` shapes that do not close, beside a closed board, are now an
  open outline and are refused, where they were ignored. Close them, or take them off
  `Edge.Cuts`: KiCad would draw the board's bounding box for this board.
- A footprint's closed `Edge.Cuts` loop that crosses or touches the board's outline or
  another loop, its own footprint's included, or that holds the footprint's pads and lies
  clear outside the outline, a second outline, was ignored and is now `plan_blocked`. Set
  `native_bridge_mode` to `prefer` or `require` to have KiCad's own exporter write the
  board.
- Every other refusal of this note that a footprint's shapes meet, as they were passed
  over: a footprint's loop that crosses or touches itself, has fewer than three distinct
  points or no area, or has a curve beyond the writer's limits is `plan_blocked`, as is
  a cut-out round the board's whole outline, which leaves no outline; a footprint's loop
  through a vertex twice or with an edge under the DSN's micrometre is `plan_blocked`.
  Fix the footprint. For the last two cases, you can instead set `native_bridge_mode`
  to `prefer` or `require`.
- A footprint that draws `Edge.Cuts` and is placed by `(transform ...)`, which KiCad
  10.0.8 does not write, had its shapes ignored and is now `plan_blocked`, as nothing at
  10.0.8 shows how such a placement turns them. Place the footprint by `(at ...)`, or take
  its shapes off `Edge.Cuts`.
- A footprint's closed `Edge.Cuts` loop with a pad the writer cannot place against it (a
  trapezoid or another shape it does not draw, or a padstack that is not `normal`), and no
  pad outside it, is now `plan_blocked`. A copper pad of these kinds was refused before as
  well; a pad on no copper layer, or the shape of a non-plated hole's pad, was not
  checked, and the loop was ignored.
  Native export cannot bypass shared copper pad checks. If those checks pass and
  the outline diagnostic calls for native export, try `prefer` or `require`.

How to recover from `plan_blocked` depends on what KiCad writes for the board.

- Where KiCad writes only the bounding box of the `Edge.Cuts` shapes in place of the
  board, fix the geometry: an outline that is open (as it was) or crosses or
  touches itself, a loop of fewer than three points or of no area. The native exporter
  (`native_bridge_mode` `prefer` or `require`) would write that box, not the board, so fix
  the outline. A footprint that draws `Edge.Cuts` with a `(transform ...)` placement,
  which KiCad 10.0.8 does not write, or a rectangle in a footprint turned off the right
  angles, which KiCad never saves, also needs correction.
- If the board passes the shared checks and the Rust outline diagnostic calls for
  native export, set `native_bridge_mode` to `prefer` or `require`. Examples include
  more than one outline
  (KiCad writes a boundary path for each; the writer's boundary holds one), a loop that
  crosses or touches another (KiCad cuts them with polygon boolean operations the writer
  lacks), an outline through one vertex twice, an edge shorter than the DSN's micrometre,
  and a footprint's closed loop with a pad it cannot place against the loop (a trapezoid
  or another shape it does not draw, or a padstack that is not `normal`).

Outline refusals that were `handler_error` now return `plan_blocked`. Use the
diagnostic to distinguish the two cases above.
A line of no length in a chain was refused and is now dropped, as KiCad drops it.
`native_bridge_mode` is unchanged: only the Rust writer reads the outline.

### `export_specctra_dsn` identifies blocked exports before writing (minor release)

For unsupported boards, custom rules the router cannot carry, incomplete routing
settings and Rust writer limits, match `plan_blocked` with `operation` set to
`export_specctra_dsn`. Read `error.reasons` instead of `handler_error`'s
`error.reason`. The message includes the cause and what to do next. If `prefer`
falls back to Rust, the diagnostic includes the native bridge's answer too.

Check the reason before switching exporters. Fix an open or self-crossing
`Edge.Cuts` outline. Use the KiCad 10 native bridge for a native-only feature
such as a custom pad. Neither exporter bypasses the shared board and rule checks.
Fix any custom rule parse errors before routing in KiCad.

- A missing board gives `file_not_found`. Save it and open that board in KiCad.
  An empty `manifest_output_path` gives `invalid_argument`; omit it to use the
  default beside the DSN.
- Non-UTF-8 custom rules or an invalid project setting read by the Rust writer
  give `malformed_file`. Correct the named file and save it before retrying.
- During board discovery or the check after native export, follow `recovery`
  when supplied. If `plan_blocked` identifies a busy or starting editor, wait for
  KiCad. If several editors might hold the board, resolve the target first.
  A board change during routing rule capture gives `conflict`, as does a change
  during native export. Retry from a stable revision.

These refusals create neither output. Unexpected failures still trigger issue
capture when enabled. The supported routing profile and output formats are unchanged.

### `field_placements` sets a field's text size, justification, bold and italic (minor release)

Each `field_placements` entry of `edit_schematic_component` and
`batch_edit_schematic_components` now also takes `size` (text height in mm, also the
width unless `width` is given), `width`, `justify` (`{"horizontal": "left" | "center" |
"right", "vertical": "top" | "center" | "bottom"}`), `bold` and `italic`. Each is
optional and left as the file has it when omitted. They are written into the field's
`(effects …)` in KiCad 10's order and layout; everything else the block holds is kept
(#919). A size is rounded to KiCad's 0.0001 mm, and `justify` is stored relative to the
symbol as KiCad stores it. A value of the wrong type, a size outside the 0.001 to 250 mm
KiCad allows, or an unknown justification is refused as `invalid_argument` for that field
and nothing of it is written.

The readback's `field_placements` entries now also report `size`, `width`, `justify`,
`bold` and `italic`, and the requested values are checked after the write like the
position.

### `find_tools` returns input schemas with `include_schema` (minor release)

`find_tools` accepts an optional `include_schema` boolean (default `false`).
When it is `true`, each match also carries `input_schema`: the tool's input
schema as `tools/list` advertises it, for every match whether or not its
toolset is loaded. A client that cannot refresh `tools/list` can then learn a
tool's arguments before running it through `call_tool`. A search without the
argument returns the same matches as before.

### `flip_component` refuses to land a pad on another net's copper (minor release)

KiCad gives a via or track the net of a pad that lands on it when it flips a footprint,
as it does when it moves one, and reports nothing
([#261](https://github.com/Copperpour/Copperpour/issues/261)). On a live board,
`flip_component` now runs the copper check that `set_component_placements`,
`move_component`, `rotate_component` and `align_components` run. Before the flip it
mirrors each pad's outline top to bottom about the footprint's anchor, as KiCad's flip
does, and tests it on the layer the flip moves it to (F.Cu and B.Cu swap, `In<k>.Cu` goes
to `In<N-1-k>.Cu`) against the vias, tracks and arcs of other nets. If a pad would overlap
one, the flip is refused as `plan_blocked` and nothing is flipped. As for the other tools,
only overlap counts; clearance, zones and the pads of other footprints are not checked. A
check that cannot complete also refuses the flip as `plan_blocked`, whatever
`allow_copper_conflicts` says. A footprint already on the requested side does not move,
and its check tests no pads.

Right after a native flip, KiCad answers a pad's outline as it was before the flip, and,
for a pad with copper on one side only, its padstack presence too. When the check sees
that on a footprint it is about to flip again, presence that contradicts a pad's layers or
an outline that misses a pad centred on its copper, it cannot complete: the flip is
refused as `plan_blocked` naming that cause, until the board is saved and reopened in
KiCad. A pad with copper on every layer gives no such sign when its stale outline still
covers it (it moved less than half its size, close to the anchor's line) or when its
copper is drawn off its centre; a second flip of it before then is tested where it is
rather than where it lands. The check runs before the native flip, so on a KiCad older
than 10.0.6 a refusal of the check comes before the `unsupported_capability` error.

It takes the same two optional booleans, both default `false`:

- `allow_copper_conflicts: true` flips anyway despite conflicts and still returns them,
  with a `warning`.
- `dry_run: true` flips nothing and returns the check, `dry_run: true`, `source`, and
  `count` and `placements`, the footprint's `reference` with its `current` and `target`
  pose (`x`, `y`, `rotation`, and here `layer`).

The success response and the conflict refusal now carry `copper_check`, in the same form
as the other tools. With no live KiCad holding the board, the file is flipped as before
and `copper_check.status` is `not_run`; a dry run there writes nothing and returns `dry_run`,
`reference`, `layer`, `changed`, `source`, `fallback_reason` and `copper_check`.

`duplicate_component` and `place_component_array` are unchanged: the pads they add carry
no net, and KiCad 10.0.9 leaves the net of copper under such a pad as it was.

### Typed placement and the library refresh carry custom pad stacks (minor release)

`update_footprints_from_library`, `update_pcb_from_schematic`, `place_component`,
`place_component_array`, `duplicate_component` and `repair_corrupted_footprints` now
carry a library pad's `(padstack (mode custom) …)`: each named copper layer's shape,
size, offset, trapezoid delta, rounding and chamfer.
Placement used to refuse such a footprint as `malformed_file`, and the refresh and the
sync's replacement with `pad stack mode 'custom' is not supported by typed library
refresh`. The refresh now plans it, and a changed layer plans `pads`.

A layer's `(zone_connect -1)`, which KiCad writes on most layers of a custom pad stack, is
an inherited connection and is no longer refused, in either pad stack mode.

A layer the library leaves out gets the pad's own copper, as KiCad reads it. A front-side
placement sends every copper layer, as KiCad keeps the library's for a footprint it
places. A back-side placement and the refresh send only the board's copper layers, as
KiCad writes them when it saves the board, and the refresh compares only those. On a
footprint flipped to the back, each layer's copper moves to its flipped layer (on 4
copper layers, In1.Cu to In2.Cu), and the pad gets no clearance, an inherited zone
connection and the pad stack's default spoke angle for its new front shape, as for a
front/inner/back pad stack. KiCad's own flip, in its Update Footprints from Library and
its DRC library check, folds the layers a board lacks onto In1.Cu in no set order, so for
a library whose In2.Cu differs from those layers KiCad's check can report a back-side
footprint as different from the library.

A layer may also be custom-shaped, in either pad stack mode, and a custom pad may have a
pad stack: placement and the refresh carry each layer's `(options (anchor …))` and
`(primitives …)`, and the refresh compares and verifies them. A custom-shaped layer is
refused, naming the pad and the layer, for what a custom pad's own shape is refused for,
such as a `gr_curve` primitive or, now for both, a primitive outside KiCad's coordinate
range. On a footprint on the back, the refresh and the sync's
replacement now mirror each custom primitive, of a custom pad as of a custom-shaped layer,
as KiCad's flip does; they used to send a back-side custom pad's primitives unmirrored.
The refresh no longer compares a primitive's layer, which KiCad's flip moves to B.Cu and
its library check ignores.

Still refused by the refresh, with the reason named, and by placement, naming the pad: a
layer's own `clearance`, `thermal_gap`, `thermal_bridge_width` or any other
`zone_connect`. A refresh plan revision from an earlier version is refused as stale: rerun
the dry run to obtain a new one.

### `set_footprint_graphics` explains blocked file access (patch release)

If permissions or a Windows sharing violation prevent inspection of the footprint,
`set_footprint_graphics` now returns `file_not_found` instead of `handler_error`.
Check the message before creating a file. Failed inspection does not prove absence.

If those errors, a read-only filesystem, a full disk or a quota prevent replacement,
the tool returns `plan_blocked` instead of `handler_error`. The footprint was not
replaced. Follow the diagnostic and retry. For `mutation_outcome_uncertain`, inspect
the saved footprint first to avoid repeating an edit.

### Footprint graphics: copper with solder mask is read, selected and written (minor release)

KiCad writes a copper graphic whose "Solder mask" is on as `(layers "F.Cu" "F.Mask")` (or
`B.Cu` / `B.Mask`), with `(solder_mask_margin …)` for a local margin. Before,
`get_footprint_info` with `include_graphics` refused the whole footprint ("graphic layer
is missing"), `set_footprint_graphics` refused such a graphic by `item_id`, a `layer:
"F.Cu"` selector skipped it while reporting success, and no new shape could open the mask.

Now:

- `get_footprint_info` lists it on its copper layer with `solder_mask: true`, plus
  `solder_mask_margin_mm` when the graphic sets its own margin. Other graphics have
  neither key.
- `set_footprint_graphics`: `selector.layer: "F.Cu"` and `selector.item_id` find it, and
  `delete` removes it. An `F.Mask` selector does not select it.
- A shape (not a text) on `F.Cu` or `B.Cu` takes `solder_mask` (default `false`) and, with
  `solder_mask: true`, `solder_mask_margin_mm`: a length, rounded to the nanometre and within
  the about 2147 mm KiCad keeps, or `inherited` for no margin of the shape's own. They are
  written as KiCad writes them: `(layers "F.Cu" "F.Mask")`, then `(solder_mask_margin …)`.
  On any other layer `solder_mask: true` is `invalid_argument`; so is a margin without
  `solder_mask: true`, a margin out of range, and either key on a text.
- A `replace` that selects copper whose mask is open takes shapes only (a text takes
  no `solder_mask`), each with `solder_mask`: `true` keeps an opening over it, `false`
  closes it. Without it the call is `invalid_argument` and nothing is written. When that
  copper has its own margin, each replacement with `solder_mask: true` also needs
  `solder_mask_margin_mm` (the same value keeps it, `inherited` drops it), or the call is
  `invalid_argument`. Replacing other copper needs neither key.
- `get_footprint_info` lists a graphic's own margin as KiCad reads it: rounded to the
  nanometre and clamped to about ±2147 mm. A margin that is not a number is refused, by
  the inspection and by a selector that reaches the graphic.
- Any other layer list, such as `(layers "F.Cu" "B.Mask")`, is refused by name, and so is
  a graphic with both `(layer …)` and `(layers …)`. KiCad never writes either. Such a
  graphic refuses the inspection, and every `set_footprint_graphics` call on its footprint,
  whatever the selector, until it is fixed in KiCad (open and save the footprint).
- The masked syntax is written whatever the footprint's `(version …)`. KiCad 10 reads it in
  any version; KiCad releases older than the 20241010 format refuse it.

### `create_footprint` and `edit_footprint_pad` chamfer pad corners (minor release)

Issue #107. A `create_footprint` pad and an `edit_footprint_pad` call take two optional
fields: `chamfer_ratio`, the chamfer size as a fraction of the pad's smaller side (0
through 0.5, as KiCad's `chamfer_ratio`), and `chamfered_corners`, a list of
`top_left`, `top_right`, `bottom_left` and `bottom_right` in the pad's unrotated axes.
Calls that leave both out write what they wrote before.

The pad is written as KiCad writes a chamfered pad: a `roundrect` with
`roundrect_rratio`, `chamfer_ratio` and `(chamfer …)`, the corners in KiCad's order. A
`rect` becomes a roundrect with `roundrect_rratio 0`, which is KiCad's "Chamfered
rectangle". Omit `roundrect_rratio` when specifying a `rect` with chamfers. A roundrect
keeps its rounding ratio, or gets KiCad's default 0.25 when it has none.
When editing a chamfer, pass `roundrect_rratio` to replace invalid or duplicate saved
rounding. The edit refuses before writing if it cannot keep the saved rounding.
`create_footprint` needs both fields together. `edit_footprint_pad` needs both for a pad
that is not chamfered yet, and can keep the omitted value from the saved pad if it is
valid. If KiCad saved an empty `(chamfer)` list, supply a nonempty `chamfered_corners`
list to set the ratio. The edit reports `chamfer_ratio` and `chamfered_corners` with
their previous and current values, and `shape` as written. As before, setting `shape`
without either chamfer field removes the pad's base chamfer.

A chamfer on a pad that is not `rect` or `roundrect`, or only one of the two fields on
a pad that is not chamfered yet, is refused as `invalid_argument` naming the field, and
nothing is written.

`get_footprint_info` with `include_pads` adds `chamfer_ratio` and `chamfered_corners` to
the chamfered pad itself, including on pads with no copper. These fields describe the
pad's base shape. The chamfer arguments and these readback fields do not edit or inspect
per-layer padstack overrides.

### `update_footprints_from_library` ignores the inherited pad lock flag on library refresh (patch release)

In KiCad 10, a pad inside a locked footprint inherits its parent footprint's lock state,
so KiCad's IPC `GetItems` response reports `LS_LOCKED` on every pad of a locked footprint
even though the saved `.kicad_pcb` locks only the footprint itself. Before,
`update_footprints_from_library` normalized child lock flags only on `BoardGraphicShape`
and `ReferencePoint`, so refreshing any locked footprint planned a spurious `pads` change
and failed post-commit readback with `mutation_outcome_uncertain`.

Now `update_footprints_from_library` also normalizes the inherited child lock flag on
`Pad` when comparing library definitions and verifying readback.
`FootprintInstance.locked` is still preserved across the refresh and verified in
post-commit readback.

The `plan_revision` tag advances from `v4` to `v5`, so any `plan_revision` from an
earlier build is rejected as `stale_plan_revision` (`status: "conflict"`). Re-run a dry
run to obtain a fresh `plan_revision`.

Validation note: inherited `Pad.locked = LS_LOCKED` on locked footprints and clean apply
+ convergence + DRC parity were observed on KiCad 10.0.8 (Linux). KiCad 10.0.9 and Windows
remain unobserved.

### `update_footprints_from_library` skips a footprint it can't build and refreshes the rest (minor release)

Before, a dry run or apply returned `status: "conflict"` with no changes planned when any
one selected footprint got `footprint_library_resolution_failed`,
`footprint_library_read_failed`, `unsupported_library_footprint` or `invalid_library_id`,
or owned a group (`footprint_children_not_carried`).

Now each such footprint is skipped whole and the others are planned and applied, as
KiCad's Update Footprints from Library does and as `update_pcb_from_schematic` skips
parts. The response lists the skipped footprints in `skipped_footprints` (`code`,
`message`, `reference`) and counts them in `coverage.skipped_footprint`; `status` is
`ready`, or `noop` when nothing else changes. A footprint named in `references` is skipped
the same way.

Still a whole-run conflict in `diagnostics`: a reference that is missing or duplicated, a
named footprint without a library link, a footprint whose groups can't be read from the
live board, and `footprint_update_conflict` (an update the board cannot take as built,
such as one that would drop a connected pad the library no longer has, or a library item
on a copper layer the board does not have). A footprint that owns a group is found once
the rest of the plan is ready, so it is listed among the skips only then.

A skipped footprint is part of the plan revision, so an apply whose skips differ from its
dry run's returns `stale_plan_revision`. An apply that skipped footprints reports
`outcome.status` `partial` (the skips count as failed), and one that skipped all it would
have refreshed reports `failed`, as `update_pcb_from_schematic` reports its skipped parts;
a dry run's outcome stays `complete`. An apply whose commit KiCad refuses or whose outcome is
uncertain lists the skips in `skipped_footprints` too, and counts them as requested and not
completed. Its `coverage` holds the plan's counts. A refused commit applies none and its
`coverage.conflicts` counts the refusal; in an uncertain reply `coverage.changed.applied`
counts the footprints the readback verified, as `outcome.completed` does (zero when none
did). A refusal before the board was planned (`preflight_conflict`) carries
`coverage.skipped_footprint` and an empty `skipped_footprints`. Callers that
treated `conflict` as "a footprint can't be refreshed" should read `skipped_footprints`
instead.

### Freerouting discovery compares JARs across installations (patch release)

Without `jar_path`, `check_freerouting` and `route_specctra_dsn` now search
all `KICAD<N>_3RD_PARTY` directories and KiCad `major.minor` plugin folders,
including nightlies such as `10.99`. On macOS they also search
`/Applications/freerouting.app/Contents/app`.

Discovery compares file-name versions across all locations. For the macOS
app's `freerouting-executable.jar`, it reads the version from `freerouting.cfg`
when available. The highest version wins, starting with 2.3.0, which
introduced the stdio MCP server. If none qualifies,
an unversioned JAR takes priority over an older release. Discovery does not
probe each candidate. Use `check_freerouting` to check the selected JAR or
pass `jar_path` to pin one.

### New tool `get_3d_model_info` and `rotate` sign clarification (minor release)

Added read-only tool `get_3d_model_info` to the `model_3d` toolset (permitted through
`call_tool` without write permission). It parses an ISO-10303-21 STEP (`.step`/`.stp`)
file offline, converts source length units to millimetres, traverses assembly graphs, and
reports topology counts and bounding boxes in three coordinate frames:

- `model_bounds_mm`: raw model axes in millimetres after assembly transforms.
- `footprint_3d_bounds_mm`: KiCad footprint 3D frame (X right, Y up, Z above PCB) after
  applying optional `offset`, `scale`, and `rotate` in KiCad's verified order
  `translate(offset) * rotate_z(-rotate.z) * rotate_y(-rotate.y) * rotate_x(-rotate.x) *
  scale`.
- `footprint_2d_bounds_mm`: KiCad footprint-local 2D frame (X right, Y down), derived via
  `y_2d = -y_3d`.

Each bounds object contains `min`, `max`, `size`, and `center`. Curves and surfaces that
cannot be bounded analytically set `exact: false` and list specific entries in
`approximation_reasons`.

Parameter schemas for `set_footprint_models` (`rotate`), `create_footprint`
(`model.rotate`), and `set_placed_footprint_models` (`model.rotation_degrees`) now
clarify that values are stored in the `.kicad_mod` / API sign convention, opposite to the
sign shown and edited in KiCad's 3D model dialog. No parameter names, types, or runtime
behavior changed for those tools.

### `get_installation_info` inspects installed guidance on each call (patch release)

When the server carries the guidance probe (`guidance.probe_status` is `"ok"`),
`get_installation_info` now inspects the installed skills, agents and hooks
again on every call, so a change made while the server runs, such as
`copperpour init`, shows in the same session. Its `guidance.<client>` entries
always carry per-file `files` and `hooks` detail, and `checked` is always
`"now"`; `"earlier"` is no longer returned. The `initialize` notice, the
`guidance_notice` a session keeps attaching after its first non-`get_guidance`
tool call, and the record that keeps later starts quiet are unchanged, so a
session still carries its startup notice after such a fix; read `guidance` for
the current state. Callers that read `checked: "earlier"` as "no per-file
detail" can drop that case.

### Hiding a schematic field with an inline position (patch release)

`edit_schematic_component` and `batch_edit_schematic_components` now insert
`(hide yes)` on its own line even when `(at …)` shares the property's line.
Keep using `hide: true` in `field_placements`. If another token followed the
position on that line, showing the field again leaves a line break before
that token.

### `import_svg_logo` keeps compound-path holes and refuses fills it cannot keep (patch release)

`import_svg_logo` used to write every contour of an SVG path as its own solid
polygon, so letter counters and cutouts came out filled. It now paints each
path by its `fill-rule` (`nonzero` by default, or `evenodd`), on both the saved
file and live KiCad. Separate paths never cut into each other.

- A `nonzero` path whose contours all wind the same way paints their union, so
  its contours are written as before, one polygon each.
- Otherwise contours nest: a contour that ends the fill is a hole, and a
  contour inside a hole is painted again. Each painted region becomes one
  polygon, its holes joined to its outline by zero-width cuts, the way KiCad's
  own graphics import writes them. `polygon_count` counts these polygons, so a
  square with a hole is now one polygon, not two.

Contours that enclose no area (a line, for example) paint nothing and are no
longer written; an SVG with nothing else is refused as having no fillable
paths, with a message that now says only paths enclosing an area are imported.

These paths are now refused with `invalid_argument` on `svg`, naming the path,
before anything is written to the file or sent to KiCad: a path with a contour
that crosses itself or has touching lobes that do not form an outline and an
opposite-winding hole, and,
outside the same-winding `nonzero` case, a path whose contours cross, overlap
along touching edges, or coincide. Union such a path
in the SVG editor (Path > Union in Inkscape, Pathfinder > Unite in
Illustrator), which removes the overlaps and keeps the holes, and import again.

### `import_svg_logo` creates one board polygon per SVG polygon over live IPC (patch release)

Over live KiCad IPC, `import_svg_logo` previously packed every flattened SVG polygon into
a single `BoardGraphicShape` `PolySet`. KiCad's `PCB_SHAPE` only keeps the first outline
of a `PolySet` (observed on KiCad 10.0.8), so multi-polygon SVGs silently dropped every
polygon after the first while still reporting the full `polygon_count`.

`import_svg_logo` now sends one `BoardGraphicShape` per polygon in a single
`CreateItems` batch inside one KiCad commit, matching the file fallback's one
`gr_poly` per polygon. All parsed polygons are created on the live board, and if
KiCad rejects or omits any item in the batch, the whole commit is dropped: the
call fails with `handler_error` reporting how many items KiCad's reply created,
no polygon from that call stays on the live board, and the saved board file is
not modified. Callers can remove single-polygon SVG splitting workarounds.

### `import_svg_logo` types SVG and saved-board read refusals (patch release)

`import_svg_logo` returned a generic `handler_error`, captured as an issue
report when issue reporting was on, when its `svg` file could not be read or
did not parse as SVG, and, when it edits the saved board file, when that board
was missing, a directory or not UTF-8 (#1573). These are now typed refusals,
and nothing is written:

- An SVG file that cannot be read, for example because it does not exist,
  returns `file_not_found` with the path (`error.path`, `error.absolute_path`)
  and the operating system's reason in the message; check the path and retry.
- An SVG file that is not UTF-8 text or does not parse as SVG returns
  `invalid_argument` on `svg` with the decoding or parsing error; pass a plain
  SVG file and retry. These SVG refusals come before KiCad is contacted.
- On the saved-file path, a missing board returns `file_not_found` with its
  path, a directory given as the board returns `invalid_argument` on `board`,
  and a board that is not UTF-8 returns `malformed_file`; pass the `.kicad_pcb`
  file and retry.

Successful responses and the other refusals are unchanged.

### KiCad 10.99 boards: footprint zones, points and placements read where KiCad puts them (patch release)

From board version 20260616, KiCad 10.99 writes the outline of a zone a
footprint owns, and a footprint's `(point …)`, in the footprint's frame;
KiCad 10 wrote them in board coordinates. Three readers still read them, or
the footprint's `(at …)`, the KiCad 10 way:

- `get_board_extents` measured those points and zone outlines near the board
  origin, so the extents of a 10.99 board grew to take them in;
- `plan_zone_stitching` lost every pad of a footprint placed by
  `(transform …)`, and a footprint rule area kept vias out of the wrong place;
- `replace_board_outline` did not see the Edge.Cuts of a footprint placed by
  `(transform …)`, in a saved board or in the board text a KiCad 10.99 editor
  sends, so it refused a contour such a footprint closes as open.

They now read both versions. A footprint placement they cannot follow (a
`(transform …)` with a `(scale …)` other than `1 1`, a `(flip …)`, or a
position beyond the board's range) is no longer passed over in silence:

- `replace_board_outline` refuses with `plan_blocked`, naming the footprint
  and the reason, when such a footprint owns Edge.Cuts shapes, instead of
  checking contours without them;
- `plan_zone_stitching` counts the footprint's pads, Edge.Cuts and copper
  shapes it skips (`pad`, `board edge`, `copper shape`) and, on a KiCad 10.99
  board, the footprint rule areas (`footprint rule area`), so coverage is
  `partial`; the fills of the footprint's zones, in board coordinates, are
  still read.

KiCad 10 boards read as before. KiCad 10.99 writes a non-unit `(scale …)` for a
footprint scaled in the editor, so a scaled footprint that owns Edge.Cuts causes
`replace_board_outline` to refuse with `plan_blocked` and causes `plan_zone_stitching`
to report `partial` coverage while skipping its pads, shapes, and rule areas; reset the
footprint's scale to `1` in KiCad to clear the refusal or restore full coverage.

### Library tools name a non-UTF-8 library or table as `malformed_file` (patch release)

Seven library tools read a file they then edit or append to, and a file
holding non-UTF-8 bytes escaped as a generic `handler_error` from some of
them (#1452). Each now returns `malformed_file` (`error.path`,
`error.reason`) before any write, leaving the file on disk untouched,
and is no longer captured as an issue report. Successful responses are
unchanged.

- `delete_symbol`: a `.kicad_sym` library holding non-UTF-8 bytes now
  returns `malformed_file`, matching `rename_symbol` on the same
  library. A missing library still returns `file_not_found`, and a
  library that does not parse or is not a `(kicad_symbol_lib ...)` file
  still returns `malformed_file`, as before.
- `create_symbol`: a `library_path` that exists but holds non-UTF-8
  bytes, or does not parse, now returns `malformed_file` instead of
  `handler_error`. An absent `library_path` still creates a new
  library, and a name the library already defines still returns
  `invalid_argument`.
- `create_footprint`: with `replace_existing`, an existing output
  holding non-UTF-8 bytes now returns `malformed_file` and is not
  replaced. Without `replace_existing`, an existing output still
  returns `conflict`, and an absent output is still created.
- `register_footprint_library`, `register_symbol_library`,
  `unregister_footprint_library` and `unregister_symbol_library`: a
  library table holding non-UTF-8 bytes now returns `malformed_file`
  naming the table, instead of `handler_error`. An absent table keeps
  its meaning — registration creates it, unregistration reports the
  nickname `unchanged` — and a table whose contents do not parse, hold
  more than one entry with the requested nickname, or carry a root that
  is neither the expected table kind nor the other table kind (which is
  repaired instead) still returns `invalid_argument`. The one
  absent-table edge that changes: when Copperpour's own lock directory
  cannot be prepared, the optional read refuses as `conflict` naming
  it — the behavior every lock-reading tool has shared since #1395 —
  instead of reporting the table absent; fix the lock directory or
  `COPPERPOUR_STATE_DIR` and retry.

Callers should branch on `error.kind`: for `malformed_file`, restore a
good copy of the library or table (for example from version control or
a backup), or find and re-encode the invalid bytes as UTF-8, and retry.
Do not resave a non-UTF-8 file in KiCad without checking the diff:
KiCad 10.0.8 loads it and silently drops the text holding the invalid
byte. Denied document reads and Windows sharing violations return
`file_not_found`; check access before retrying.

### Releases add Linux aarch64 builds (minor release)

Releases now carry a Linux aarch64 server, built by `release.yml` on GitHub's
arm64 runners: the archive
`copperpour-v<version>-aarch64-unknown-linux-gnu.tar.gz`, the KiCad PCM package
`copperpour-pcm-v<version>-linux-aarch64.zip` and the Claude Desktop extension
`copperpour-v<version>-linux-aarch64.mcpb`. Every existing asset keeps its
name; the only content change to an existing asset is the merged package's
launcher message below.

The all-platforms PCM package `copperpour-pcm-v<version>.zip` still carries
Windows, macOS and Linux x86_64 only, because a fourth server would push it
past the download cap. On an aarch64 machine its `bin/copperpour` launcher
still exits with status 126, and its message now names the Linux aarch64 zip.
On 64-bit Arm Linux, install that zip with **Install from File**. It puts the
server at the documented `bin/copperpour` path. Neither PCM nor MCPB has a CPU
field, so both new packages declare `linux`: choose them by file name.

`packaging/build-pcm.sh` and `packaging/build-mcpb.py` accept
`--platform linux-aarch64`. `packaging/merge-pcm.py` refuses the aarch64 zip as
a second Linux package, so name the three zips it merges.

### `list_drc_exclusions` (minor release)

A new `verification` tool reads a board's DRC exclusions
([#33](https://github.com/Copperpour/Copperpour/issues/33)):
`list_drc_exclusions(board)`. It reads the exclusions stored under
`board.design_settings.drc_exclusions` in the saved `.kicad_pro` beside the board, then runs
kicad-cli DRC on the saved board with `--severity-exclusions`, which reports only the
excluded findings.

The response gives `count` and `exclusions`. Each exclusion has:

- `exclusion`: KiCad's key, verbatim;
- `comment`: the stored comment, null for a key an older KiCad stored without one;
- `finding_indexes`: the positions in `excluded_findings` of the findings it can be;
- `matches_current_finding`, which is:
  - false when this DRC excluded no finding the key can be. The finding may be gone, its
    check may not have run (an ignored check, listed in `ignored_checks`, or schematic
    parity without a schematic), or KiCad may have stopped recording that check at its
    per-check limit first.
  - true when that is provable.
  - null when KiCad's report does not show which key, or which custom rule of severity
    `exclusion` in the board's `.kicad_dru`, excluded a finding.

It also gives `excluded_findings` (each with its `comment`), `ignored_checks`, `sources` and
`source_evidence`.

These are refused, and no result is given:

- a board without a `.kicad_pro`: `file_not_found`, and no DRC runs;
- a `.kicad_pro` that is not JSON or holds an exclusion KiCad does not write:
  `malformed_file`, and no DRC runs;
- a project or `.kicad_dru` that changes while DRC runs: `conflict`.

KiCad 10 has no supported way to add or remove an exclusion outside its DRC dialog, so
this tool does not change exclusions. It runs kicad-cli DRC, as `run_drc` does, so
`call_tool` runs it only with `call_tool_allow_writes`. No existing tool's arguments or
responses change.
`verification` rises from 18 to 19 tools.

### `list_schematic_components` refuses unreadable sheets by kind (patch release)

`list_schematic_components` returned the generic `handler_error` when it could
not find or parse the sheet (#1419). A schematic that cannot be found now
returns `file_not_found` (with `path` and `absolute_path`); check the path and
retry. A directory given as the schematic now returns `invalid_argument`
naming the `schematic` field; pass a file instead. A schematic that is not
valid UTF-8 or does not parse now returns `malformed_file` with the reason;
restore a good copy of the sheet and retry. A parseable file that is not a
`(kicad_sch ...)` document, such as a board, also returns `malformed_file`;
before, it was listed as a sheet with no components. When Copperpour's
document lock directory cannot be prepared, the call now returns `conflict`
naming that directory, as `list_schematic_wires` and the component placers
do; fix the directory or `COPPERPOUR_STATE_DIR` and retry. Denied sheet reads
and Windows sharing violations return `file_not_found`; check access before
retrying. Responses for valid schematics are unchanged.

### Typed unserved-editor and teardrop unready refusals (minor release)

Issue #1567. When KiCad answers board discovery (`GetOpenDocuments`) without serving a
PCB editor (`AS_UNHANDLED` — for example, only the project manager or schematic editor
is running) or without implementing board discovery (`AS_UNIMPLEMENTED`), the live
board tools below now return `editor_unavailable` (`error.editor: "pcb"`) with
`recovery.mutation_outcome: "none"` and `recovery.retry_safe: false`, without capturing
an issue report. Previously, these tools returned `handler_error`.

- `pcb_components`: `get_component_list`, `find_component`,
  `list_board_footprint_graphics`, `edit_board_footprint_graphic`, `delete_component`,
  `duplicate_component`, `edit_component`, `place_component_array`, and
  `align_components`.
- `pcb_routing`: `delete_trace`, `modify_trace`, `plan_specctra_ses_import`, and
  `apply_specctra_ses`.

On `AS_UNHANDLED`, `recovery.cause` is `"no_pcb_editor_at_endpoint"` (the
`place_component_array`, `align_components`, `plan_specctra_ses_import`, and
`apply_specctra_ses` tools previously flattened this to `"unknown"`). Open the
requested board in KiCad's PCB Editor (or call `open_board`) before retrying. On
`AS_UNIMPLEMENTED`, `recovery.cause` is `"unknown"`; verify the running KiCad version
and open editors at the IPC endpoint before retrying.

Additionally, `get_teardrop_settings` and `set_teardrop_settings` now return
`plan_blocked` (`recovery.mutation_outcome: "none"`, `recovery.retry_safe: true`, no
issue report) instead of `unsupported_capability` when KiCad answers `AS_BUSY` or
`AS_NOT_READY` to the version check (`GetVersion`). When `set_teardrop_settings` has
no settings changes to commit and `refill_zones` is `true`, an `AS_BUSY` or
`AS_NOT_READY` refusal of `RefillZones` now also returns `plan_blocked` instead of
`mutation_outcome_uncertain`. Wait for the dialog, interactive tool, zone fill, or
starting editor to finish before retrying.

### Live board tools refuse a busy or not-ready KiCad as `plan_blocked` (minor release)

Issue #1282. When KiCad answers `AS_BUSY` (a dialog, an interactive tool or a
zone fill holds the PCB editor) or `AS_NOT_READY` (KiCad is still starting)
before it accepted any change in the call, the paths below return
`plan_blocked` without capturing an issue report. Previously these paths
could return a generic or uncertain IPC error, or `editor_unavailable`
during board lookup.

- The board write gate's callers, such as `move_component`,
  `set_component_placements` and `add_board_text`, including the gate's board
  lookup. The message starts with `The <item> was not written:` and ends with
  `The board file was not modified.` `error.operation` is the tool for callers
  that name it and the item (such as `zone`) for the others.
- Tools whose failures use the shared IPC result, such as `move_via`,
  `delete_via`, `add_via` and `route_trace`, and reads through it.
  `error.operation` is `live_board_request`. This also covers `edit_component`,
  `find_component`, `get_component_list`, `list_board_footprint_graphics`,
  `edit_board_footprint_graphic`, `delete_component` and `duplicate_component`.
- `edit_board_text`, `edit_footprint_field`, `plan_specctra_ses_import` and
  `apply_specctra_ses` use their tool names as `error.operation`.
  `set_footprint_field_style` uses its tool name for live edit refusals and
  `live_only` board lookup. When saved-file fallback is allowed, its board
  lookup goes through the write gate and uses `footprint field style`.
- `list_board_texts` and `list_footprint_fields` use their tool names for
  refusals of reads after binding. They still return `editor_unavailable`
  if KiCad refuses the board lookup.
- `refill_zones` uses `refill_zones`; `run_drc` and `get_drc_violations` with
  `sync_live_board` use `synchronize_drc_source`.
- Text writes, `edit_component`, `set_pad_net` and `set_teardrop_settings`
  keep an explicit refusal of the transaction if the readback also fails,
  provided no commit opened or KiCad confirmed the drop. When rollback
  cannot be confirmed, inspect the board before retrying.
- `update_pcb_from_schematic` when KiCad refuses a command of its commit and
  acknowledges the drop. Its message starts with `KiCad is busy (AS_BUSY), so
  the sync was not applied:`, and the plan revision stays current.

For tools that use the shared IPC refusal, the reason starts
with `KiCad is busy (AS_BUSY), so nothing was applied:` or the `AS_NOT_READY`
equivalent and ends with what to do before retrying. `recovery` has
`mutation_outcome: "none"`, `retry_safe: true`, and `evidence` with KiCad's
`status` and `message`.

A busy or not-ready answer after KiCad accepted a change in the call (a command
outside a commit, or a published commit) is still reported, mostly as
`handler_error`. Its message now ends by naming the command KiCad refused and the
change it had accepted. KiCad's status moves from `recovery.evidence.status`
into that message, `recovery.cause` is `unknown` instead of
`kicad_api_rejection`, and the board write gate words it `The live <item>
failed:` instead of `KiCAD rejected the <item> over IPC:`. Inspect the board
before retrying.

Existing typed refusals keep their kind and wording: `add_zone` and its alias
`add_copper_pour` after board lookup, `update_footprints_from_library`,
`update_pcb_from_schematic`'s board lookup and planning reads, `query_traces`,
`query_vias`, and refusals of checks Copperpour could not complete inside the
board write gate. `add_zone` and `add_copper_pour` now also return
`plan_blocked` if the starting editor refuses board lookup with `AS_NOT_READY`.

`save_project` (#1539) and `set_placed_footprint_models` (#1530) already type
these refusals on `main`. Both retain `editor_unavailable` for busy or not-ready
refusals; clients should handle them separately from `plan_blocked`.

If `move_via` cannot verify an acknowledged move, the existing
`ipc_outcome_unknown` response still identifies the via and directs the caller
to inspect the board before retrying. Copperpour now captures it for issue
reporting when capture is enabled.

### The live copper check requires typed inventories (patch release)

The copper check in `move_component`, `rotate_component`, `set_component_placements`,
`align_components`, `flip_component`, `repeat_layout` and `transform_pcb_items` now
refuses a missing, mistyped or unreadable `GetItems` payload for footprints, vias,
tracks or arcs. Each requested inventory must contain items of the requested type
with readable, distinct IDs. A typed, successful reply with no items is still valid.

These failures return `plan_blocked` before any write, even on a preview or with
`allow_copper_conflicts`. A bad footprint payload or a rejected inventory request
no longer looks like a missing reference or an uncertain write. Check the reported
cause and any KiCad status, then preview again when the live board can be read.

### `find_component`, `get_component_list`, `get_nets_list`, `query_traces`, `query_vias` and `list_board_footprint_graphics` report `sources` and `source_evidence` (minor release)

These six read only the board open in KiCad. Each answer now carries `sources`, naming
its domain as `"ipc"`, and `source_evidence`, whose `board_state` is `"ipc"`, as other
board reads do ([#1692](https://github.com/Copperpour/Copperpour/issues/1692)):

- `find_component`: `sources: { "component": "ipc" }`
- `get_component_list`: `sources: { "components": "ipc" }`
- `get_nets_list`: `sources: { "nets": "ipc" }`
- `query_traces`: `sources: { "traces": "ipc" }`
- `query_vias`: `sources: { "vias": "ipc" }`
- `list_board_footprint_graphics`: `sources: { "graphics": "ipc" }`

No existing key changes.

### Live text tools type their pre-change refusals (minor release)

Issue #1566. `list_footprint_fields`, `edit_footprint_field`,
`list_board_texts`, `edit_board_text` and `set_footprint_field_style`
share one mapping for live-board failures after the board lookup.
Three refusals that returned a reported `handler_error` now return a
typed kind and capture no issue report:

- A check Copperpour could not complete before changing anything — a
  footprint inventory it cannot read, a footprint sent without a KIID —
  returns `plan_blocked` with `error.operation` naming the tool, the
  refusal in `error.reasons`, and `recovery.mutation_outcome` of `none`.
  This is the board write gate's typing for the same refusal.
- A field or board text that lacks the parts needed to describe it —
  in KiCad's message, or in the saved board for a named
  `set_footprint_field_style` field — returns `stale_target` naming the
  field or text, with the missing part in `error.reason`. Nothing was
  attempted. A whole-board `set_footprint_field_style` run still lists
  such fields under `skipped` instead of refusing.
- KiCad answering `AS_UNHANDLED` or `AS_UNIMPLEMENTED` after the board
  lookup returns `unsupported_capability` with `error.capability`
  naming the tool and `error.kicad_version` null. The message names
  the status and says to update KiCad; nothing was applied.

Other KiCad rejections of a well-formed request, such as
`AS_BAD_REQUEST`, a busy answer after KiCad accepted a change, and
refusals of the board lookup itself stay as they were. Clients that
branch on `handler_error` for these tools should handle the three
kinds above for refusals that apply nothing.

### `load_toolset` hint names `call_tool` and the process to restart (minor release)

`load_toolset` replies that add tools still carry `hint`, but its text now
names the same-session `find_tools` + `call_tool` route (read-only tools
only by default) and says to restart the process that owns the MCP
connection instead of the client session. It also points at "Which clients
see a loaded toolset" in `docs/TROUBLESHOOTING.md`. The `hint` key, the
arguments and the loading behavior are unchanged; update any check that
matches the exact hint text.

### `modify_trace` puts back copper KiCad moves to another net (patch release)

Issue #1698. When KiCad commits an edit, it gives each connected run of tracks, arcs and
vias the net of the pads it reaches, or with none the net of one of its items. A segment
moved onto copper of another net could so take its whole run onto that net. `modify_trace`
read back the segment alone: it failed with `ipc_outcome_unknown` and left the run on the
other net, and when the segment kept its net but copper it reached was moved to it, the
call succeeded.

`modify_trace` now reads the nets of the board's tracks, arcs and vias inside its commit,
before the update, and again after it. When KiCad stored the segment on another net than
asked, or any other item on another net than before, the segment and each changed item are
put back as they were in a second commit, and the call fails with `plan_blocked`, one
reason per item naming its net and the net KiCad chose. When one of them changed again
before it could be put back, nothing is put back; when putting them back cannot be
confirmed, or was not done, the call fails with `ipc_outcome_unknown` naming the items to
inspect. KiCad's undo history holds both commits.

So a run's net is no longer changed through one of its segments: KiCad moving the rest of
the run with it is refused. A read of the board's copper that fails before the update now
refuses the edit, and one that fails after it gives `ipc_outcome_unknown`.

### Netclass wildcards match net names that contain `*` (patch release)

A `*` in a wildcard pattern now stands for any run of characters even where the
net name has a `*` at the same position, so `CS*` matches `CS*_FLASH`.
Previously, the matcher could miss these nets. No argument changes are needed.
The corrected matcher is used by:

- `get_netclasses`, for `matched_nets` and `unmatched_patterns` of patterns
  assigned to an existing class, when the board's nets are readable.
- `get_placement_overview`, for project netclass groups and caller-supplied
  `net_groups` and `skip_nets` patterns.
- `plan_zone_stitching`, when resolving clearances, track widths and default via
  sizes.
- `move_schematic_objects_between_sheets` and `apply_schematic_split`, when
  checking whether a net rename keeps the project's netclass patterns.
- `list_net_lengths`, which now returns `invalid_argument` for
  `nets: ["CS*"]` if the saved board also names `CS*_FLASH`.
- `set_custom_rule`, `delete_custom_rule` and `list_custom_rules`, when checking
  a rule's layer clause against the board's layer names, so a layer pattern
  `SIG*` now names a user layer `SIG*_TOP`.

Patterns match names without a `*` as before.

### New `plan_edge_stitching` proposes a via fence along the board edge (minor release)

Load `pcb_copper` for the new read-only `plan_edge_stitching` tool (#1600). Give
`board` and `spacing_mm`, and optionally `net` (default `GND`), `inset_mm`,
`via_diameter_mm` and `via_drill_mm` (default: the net's net class, as in
`plan_zone_stitching`), `max_shift_mm` (default 2), `max_gap_mm` (default twice
`spacing_mm`), `skip_existing` (default true) and `board_source` (`auto`, `live` or
`saved`).

The path runs `inset_mm` inside the board outline. The least accepted inset is the
board's copper to edge clearance plus the via radius plus 0.001 mm, since arcs are
drawn as chords within that; the default is that value rounded up to 0.01 mm. A
smaller inset is refused as `invalid_argument`, as is a `spacing_mm` below the least
distance planned vias keep apart: the via diameter plus the net's clearance (at least
the board's minimum), or the drill plus hole to hole if that is more. A neck narrower
than twice the inset splits the path into several `loops`; cut-outs get no fence of
their own. When any Edge.Cuts chain does not close or a ring
crosses itself, KiCad builds no board outline, so nothing is planned and `status` is
`no_outline`. When KiCad builds an outline this tool cannot model, from an Edge.Cuts
piece it cannot read (a Bézier curve) or with a cut-out across or touching the outline
(at a vertex or along a side; KiCad cuts it out of the board's edge), nothing is
planned either and `status` is `unsupported_outline`. A cut-out with a corner on a
corner of the outline joins the outline's chain of pieces, which then does not close:
`no_outline`.

Each loop gets round(length / `spacing_mm`) evenly spaced positions, at least one.
With `skip_existing` (the default), a through via of the net within half the spacing
of the path covers the position nearest to where it projects onto the path
(`existing`). A site for any other position keeps half the spacing from the planned
vias, and with `skip_existing` from the through vias of the net; it is checked as
`plan_zone_stitching` checks a proposed via, and must lie on the board. A blocked
position moves along the path up to `max_shift_mm` and less than half the step
between positions (each loop's `shift_limit_mm` says how far) (`shifted`, with
`blocked_by`), or is `dropped` with the item in
the way. Each planned via therefore projects back onto its own position: planning
again with `skip_existing: true` on a board with the plan applied adds nothing. With
`skip_existing: false`, existing vias cover no position and are only obstacles, so
planning again over an applied plan shifts the positions its vias block to a clear
site within the shift limit, or drops them, instead of reusing them. `gaps` lists
the stretches between kept vias longer than `max_gap_mm`, measured from where each
via stands along the path.

`status` is `planned`, `already_stitched` (existing vias cover every position that
could take one), `nothing_placed`, `no_path` (no room for a path at the inset),
`no_outline` or `unsupported_outline`. `outline` counts the closed outlines, the
cut-outs, `open_chain_count` (the chains of Edge.Cuts pieces that close no ring),
`self_crossing_count`, `crossing_pair_count` (pairs of rings that cross or touch each
other; the two are counted up to 100 in all) and `unreadable_piece_count`. Straight
pieces touch when they meet; a piece of an arc or circle touches another ring within the
project's `max_error` (KiCad's default 0.005 mm) plus its chords' error, because KiCad's
own polygon of the curve may stray that far: such rings are refused even where KiCad
would accept them. `coverage` is `partial`, with `gaps` naming `open_outline`,
`crossing_outline`, `open_path` (part of
the inset path does not close and is left out), `skipped_items`, `approximated_pads` or
`copper_text`, when those limit the answer. `plan` is `apply_copper`'s `vias` shape:
dry-run it with `apply_copper`, apply it with `dry_run: false` and that dry run's
`plan_revision` as `expected_plan_revision`, then `refill_zones` and `run_drc` with
`sync_live_board: true`. An empty plan has nothing to apply.

Refusals are those of `plan_zone_stitching`, and: `invalid_argument` for a
`spacing_mm` below that least distance, for one that gives more than 20000 positions
(the reason names a spacing that fits), and for a `via_drill_mm` that rounds to 0 nm;
`plan_blocked` when the net class's drill rounds to 0 nm or its via breaks the board
minimums, when the Edge.Cuts pieces are more than 50 m long in all or more than 20000
(an arc counts as its chords), when checking them for crossings takes more than
4000000 comparisons of nearby pieces, when the path takes more than 200000 pieces before
its loops are found (a smaller `inset_mm` takes fewer), when finding the paths inside all
outlines takes more than 4000000 comparisons of their pieces or more than 200000
crossings, and when the copper to edge
clearance puts the least inset beyond 100 mm (KiCad's Board Setup takes at most
25 mm); `malformed_file` for an Edge.Cuts point outside KiCad's coordinate range
(±2147.483647 mm).

Other nets' zone fills are not obstacles, and `.kicad_dru` custom rules are not
evaluated.

### `preview_block_placement` accepts labelled bypass returns from anchor pin evidence (minor release)

`preview_block_placement` now accepts a labelled bypass return net whose name is not
`GND` or `*_GND` (such as `AGND`, `DGND`, `PGND`, `GNDA`, or `VSS`), provided the
anchor has at least one `power_in` pin on that net and every anchor `power_in` pin on
that net has a return pin name containing `GND` or `VSS` (case-insensitive).

Existing `GND` and `*_GND` return labels still qualify whenever they reach an anchor
`power_in` pin, regardless of the anchor pin name. Ambiguous or insufficient evidence
stays blocked:

- A label outside `GND`/`*_GND` reaching a non-return pin name (such as `V-`), mixed
  return and non-return anchor `power_in` pins on the same net, or a return-named
  non-`power_in` pin blocks with `the bypass needs a labelled ground net reaching an
  anchor power input`.
- A capacitor wired across two qualifying labelled return nets blocks with `the bypass
  needs one supply and one return net`.

The request and response schemas are unchanged. Read the returned `status` and
`blockers`: if a labelled bypass is blocked, correct the anchor library pin metadata,
explicit supply assignment, or saved sheet connectivity and preview again.

### Query saved schematic connectivity across sheets (minor release)

`get_pin_connections`, `get_pin_net_name`, `get_component_nets`, `get_net_connections`,
`get_net_components` and `find_single_pin_nets` now accept `scope: "project"`. Omit
`scope` or pass `"sheet"` to keep the existing behavior and response format.

For project scope, save and annotate the hierarchy and pass its single root as
`schematic`. Each call runs `kicad-cli sch export netlist` afresh. Results identify
`scope`, `schematic` and `source: "saved_kicad_netlist"`. Unsaved edits are invisible.
A missing sheet, unresolved instance, failed export or incomplete sheet or pin
coverage returns an error instead of a partial answer.

Avoid saving while a query runs. Copperpour compares the saved sheets again before
returning the export result. If the contents differ, retry after the save finishes.
This check is not an atomic snapshot. It cannot detect edits reverted before it runs.

Use the annotated `reference` and `pin_number`, or KiCad's exact `net` name. For a
stacked pin such as `[2,5,8]`, query an individual number such as `5`, as in the
export. `/Left/LOCAL` and `/Right/LOCAL` are separate nets. If no exact name
matches, a bare name must identify one net. `ambiguous_target` lists the matching
names. Conflicting records for one sheet path list the projects, references and
units. For duplicate references to the same unit, reannotate the listed placements.
An absent net, component or pin returns `stale_target`.

Pin and net queries return `net` and `pins`. Each pin gives `reference`, `pin` and
`sheet_path`, the UUID path from the root to the sheet instance, or `null` for a pin
shared across sheets. `get_component_nets` gives the `net` on each pin.
`get_net_components` groups pins by reference under `components`. Use sheet scope
for coordinates and drawn labels.

Project `find_single_pin_nets` returns `single_pin_net_count` and `nets` with `net`,
`pin_count` and `pins`. It counts component pins across instances, excluding lone
pins marked `no_connect` by KiCad. Unmarked open pins still count, even when KiCad
generates an `unconnected-…` name. Sheet ports and power symbols do not count as
component pins. Label-only stubs have no exported pins and need a sheet query.

### `query_pcb_items` reports groups and takes `expand_groups` (minor release)

Groups leave `not_covered`: each row names its group, and `groups` reports the groups.
Read those instead of `not_covered`'s `groups` count. `complete` now also needs every
group in `groups` whole. With `kinds`, the groups are read too, so a KiCad that will not
list them fails the read, as does one that answers without its `GetItemsResponse`, with
`kinds` or without.

Every row has `group`: the UUID of the group that holds the item directly, or null. It
is read from the group's `items`; an item's own `parent` is its container, the board or
a footprint, never a group.

`groups` has an entry, by UUID, for each group that holds a shown row, directly or
through the groups inside it, and for each group inside one of those: `uuid`, `name`,
`locked` (null on KiCad before 10.0.7, which added it to `Group`), `group` (the group
that holds it, or null), `whole`, `missing_count`, `missing_shown`, `missing_truncated`
and `missing`. A group is `whole` when none of its direct member items is missing and
every group inside it is whole.

`missing` names the member items that are not shown rows, at most 20 by UUID, each as
`uuid`, `class` and `reason`. `reason` is `outside` (read, but outside the region, the
match or a filter), `cut` (left out by `limit`), `not_listed` (a class KiCad lists
that this answer does not: a dimension or a board point, say) or `unread` (in no list
the query read). `class` is the item's `kinds` value for a class this answer lists
(`track`), the key `not_covered` uses for one it does not (`points`), and null when
`unread`.

A group that is not whole is moved whole, or its refusal named, by
`transform_pcb_items` given the top level group's UUID. `expand_groups: true` lists the
rest of it: besides the matches, every other row that passes the filters among the
members of the top level group of each listed row, wherever it lies. Each such row has
`expanded: true` and a `relation` of `crossing` or `outside`, under either match. Rows
come matches first, then the expanded rows, each by the order the rows already take, and
`limit` cuts the expanded rows before any match.

Group entries are not items: `total`, `shown` and `limit` count rows, each item once,
however deeply its groups nest, and `crossing_count` counts what crosses the region's
edge, not rows.

A tuning pattern's members show no group: `GetItems` lists only `board->Groups()`, and
KiCad keeps a tuning pattern apart from them. A track in one has `group` null. When
`kinds` is omitted, the pattern is named `unavailable` as `generators` where the board
holds one; with `kinds`, `unavailable` is null. The answer is not `complete` either
way. A group that holds a tuning pattern is never `whole`; the pattern is
`unread`.

### `query_pcb_items` lists texts, text boxes and graphics (minor release)

`kinds` takes `text`, `text_box` and `graphic`. Without `kinds`, the board's texts, text
boxes and graphics in the region are listed by UUID, in `texts`, `text_boxes` and
`graphics` after the zones, where they were counted in `not_covered` as `text`,
`text_boxes` and `shapes`. Read those lists instead of the counts. Board points are now
counted in `not_covered` as `points`, so an answer with a board point in the region is no
longer `complete`. KiCad before 10.0.7 declines to list points, as it declines tables,
and the answer names `points` in `unavailable`.

A graphic is its own shape widened by half its stroke width: a line, an arc and a Bézier
curve are their stroke; a rectangle, a rounded rectangle, a circle and a polygon are
their outline stroke and, when filled, their area too, so a region inside an unfilled
one does not meet it. A hatched fill counts as filled: KiCad's own shape treats it as
solid, though its API sends it unfilled, so Copperpour reads the hatch from the board
text. It lists as `filled: true`, and `transform_pcb_items` refuses to move it, as
KiCad's API would drop the hatch. A polygon is its outlines alone: KiCad fractures a
polygon with a hole into one outline (`EDA_SHAPE::SetPolyShape`,
`include/eda_shape.h:367-379`, which the API's create calls, `common/eda_shape.cpp:345`,
as does the boolean routine, `pcbnew/tools/item_modification_routine.cpp:534`), so none
arrives with a hole. A rounded rectangle's radius is held to half its shorter side, as
KiCad holds it. A ring that held an arc node or a rounded corner is read as chords, and
every edge of it is widened by the 100 nm chord error, as a zone's ring is; a Bézier
curve is flattened to chords within the same error and each is widened by it, where
KiCad flattens to the board's maximum error, 5 µm by default. A graphic on Edge.Cuts is
listed like any other.

A text and a text box are KiCad's own box of it, by which KiCad selects both: for a
text, the box of the text turned, for a text box, the box of its border. A region holds
a turned box exactly when it holds that box's axis-aligned box, so under `contained`
this is exact; under `intersecting` an oblique text or text box can be listed for a
region in the corner of its box, as KiCad's own crossing selection lists it.

`layers` takes any layer the board has, where it took copper layers only: a text's, a
text box's or a graphic's own layer, and a graphical zone's. A layer the board does not
have is still refused, as "the board has no layer …: its layers are …". `nets` selects
copper only: a graphic on a copper layer by its net, `""` for none. KiCad's API sends no
net for a text or a text box (`BoardText` and `BoardTextBox` have no net field,
`api/proto/board/board_types.proto:616-645`), and a graphic off copper is not copper, so
any `nets` leaves each out, `""` too. `references` leaves every kind but footprints out.

A text's row holds `layer`, `text` (as written), `x`, `y`, `rotation` and `locked`; a
text box's `layer`, `text`, `top_left`, `bottom_right`, `rotation` and `locked`; a
graphic's `shape`, its defining points (a polygon's `point_count`), `layer`, `locked`
and, on a copper layer, `net`. `geometry: true` adds a text's and a text box's `box`, and
a graphic's `width`, `filled` (a hatch counts), `corner_radius` (a rectangle's), `box`
and, for a polygon, `polygons` in the form zones give. Texts, text boxes and graphics
come after the zones, each list by UUID, so `limit` cuts them first. A board text that
does not parse fails the read when a graphic is read, as its hatch is read from it.

### `rename_footprint` names a non-UTF-8 footprint file as `malformed_file` (patch release)

`rename_footprint` returned a generic `handler_error`, captured as an issue
report, when the footprint file it renames held non-UTF-8 bytes (#1508). It now
returns `malformed_file` with that file's path (`error.path`) and the reason
(`error.reason`), before any rename or write, and leaves the library as it was.
This also applies when it finishes an interrupted case-only rename, where that
file already has the new name. If reading the footprint file fails because it
is not found, the tool now returns `file_not_found` instead of `handler_error`.
Successful responses are unchanged.

Callers should branch on `error.kind`: for `malformed_file`, restore a good copy
of the footprint (for example from version control or a backup), or re-encode
the invalid bytes as UTF-8, and retry.

### `render_schematic_png` types its expected refusals (patch release)

Issue #1681. `render_schematic_png` now returns typed errors for the following failures,
capturing no report. Every refusal but a failed write comes before the PNG is written; a
failed write may leave `output` partly written, as the write truncates it first.

- A `schematic` that does not exist, is not a regular file or cannot be read returns the
  refusals `export_schematic_pdf` returns for it: `file_not_found`, `invalid_argument` on
  `schematic`, or `plan_blocked` with `operation: "render_schematic_png"`; a name too long
  for the filesystem returns `invalid_argument` on `schematic`, as in `run_erc`. These are
  checked before kicad-cli starts.
- An `output` without a filename, with a NUL or a trailing path separator, or naming an
  existing directory returns `invalid_argument` on `output`, before kicad-cli starts. A
  PNG that cannot be written because of permissions, a read-only filesystem, a file where
  a directory is needed, a missing root or an invalid filename returns the same kind.
  Choose a file in a writable directory.
- When kicad-cli cannot be started because the executable was not found, the tool returns
  `plan_blocked`; when it exits with code 3 because it cannot load the schematic,
  `malformed_file` with the input path and CLI diagnostic. `set_visual_baseline` and
  `compare_visual_baseline` render through the same path and return the same two
  refusals; their `plan_blocked` names their own `operation`.

Other kicad-cli exits, timeouts, temporary-directory failures and other write failures
remain reportable. Successful responses keep their existing fields.

### `repair_corrupted_footprints` mirrors back-side repairs (patch release)

`repair_corrupted_footprints` previously rebuilt a back-side (`B.Cu`) footprint with its
library pads and drawing shapes left on front layers, and refused back-side footprints
whose library pads carried extra metadata such as drill offsets or custom pad stacks.

It now mirrors back-side library pads (including pad metadata and custom pad stacks
trimmed and remapped to the board's copper layer stack) and drawing shapes onto back
layers inside one checked KiCad undo commit, reusing the same mirroring helpers as
`update_footprints_from_library`. Both prior back-side refusals (pad metadata and copper
graphics with an open solder mask) are removed.
A back-side library pad layer list or drawing shape referencing an inner copper layer
that the board lacks (outside a custom pad stack, which is trimmed to the board's
copper layers) now returns `status: "conflict"` with `unsupported_library_footprint`.

Post-commit readback now checks that the footprint stays on its original layer as well as
phantom-pad and drawing-shape counts, returning `mutation_outcome_uncertain` on readback
failure or mismatch. Plan revisions change for back-side repairs because their repaired
items now carry mirrored back-side pads and shapes; rerun the dry run before applying.

### `repair_corrupted_footprints` repairs footprints that share a reference (minor release)

Before, the repair looked up each corrupted footprint's library entry, position
and rotation by its reference. When two footprints on the board shared a
reference (`REF**` before annotation, or after a copy), it could rebuild one with
the other's data: its pads and drawing shapes at the other's place, or a
`signature_mismatch` against the other's library entry. After an apply, a
footprint that shared the reference could also fail the read-back check, so a
repair that had worked was reported as `mutation_outcome_uncertain`.

Each footprint is now rebuilt from its own placement and library entry, and the
read-back checks it by its KIID. The `live_summary_missing` diagnostic is gone:
the repair no longer reads footprint summaries separately. The `references`
argument still selects every footprint with a listed reference. The check for
groups the repair would drop now goes by KIID too: a corrupted footprint is
refused with `footprint_children_not_carried` when it owns a group itself, no
longer when another footprint with its reference does. When the board KiCad
writes cannot tell which footprint owns what (two footprints with one UUID, or
one without), every repair is refused with that code as before, naming no
`kiid`.

A footprint whose KIID another item on the board also has (another footprint,
a group, a track or any other item), or that KiCad lists without one or with
the nil KIID (a legacy `(tstamp 0)`), is now refused before anything is
written, with the new diagnostic `ambiguous_footprint_kiid`. KiCad writes a
repair to the item its KIID names, never to the nil one, and a hand-edited
board can load with duplicates. Run Tools > Repair Board in KiCad, which keeps
each footprint's KIID and gives the other items new ones, then retry; repair a
footprint with the nil KIID in KiCad's PCB editor.

Candidates and the diagnostics about one footprint, the note to reopen the board
for DRC included, now carry its `kiid` beside `reference`, so footprints that
share a reference can be told apart. Nothing is
removed; `reference_not_found` and `stale_plan_revision` name no footprint and
carry none.

### `route_specctra_dsn` waits for Freerouting's effective settings up to the overall timeout (patch release)

When the call sends job settings, it reads them back with Freerouting's
`get_effective_settings` before the job starts. Before the job starts, Freerouting reads
the whole board to answer it, and the answer was given 30 seconds, like every other
request: a board that took longer to read failed the call before any routing with
`call Freerouting MCP tool 'get_effective_settings': Freerouting MCP request 'tools/call'
timed out`. The answer is now waited for up to `overall_timeout_seconds`, which bounds
the whole run; if that is reached first, the call ends as it does at the limit with no
board held, `plan_blocked`. Other requests keep the 30-second wait. Callers need no
change.

### `route_specctra_dsn` keeps the board Freerouting has published when the overall timeout is reached (minor release)

A call that reached `overall_timeout_seconds` failed with `Freerouting MCP job exceeded
the overall timeout of N seconds` and kept no board, however far the routing had got. The
call now takes the board Freerouting has last published at every poll while the job runs,
and holds the latest. A job that ends before the limit is reported as before, `COMPLETED`
or `OPTIMIZATION_STOPPED`. If the limit is reached first, the call writes the last board
it took to `ses_output_path`, kills the job and answers `success: false`, `final_state`
`OVERALL_TIMEOUT`, with a `message` saying the call did not get the job's final output.

The board is the one Freerouting last published, which can be older than the router's
latest pass: when the router restores an earlier board (every fourth pass from the
eighth, or on a rejection under `strict_drc`), the published board stops advancing until
that pass loop ends. When a loop stops incomplete, Freerouting's fallback attempts (on by
default; `router_settings` `autorouter.fallback_strategies` set to `none` turns them
off) start again from the input board, so the last board taken can be an early board of
an attempt, worse than one taken before. `unrouted_connections` and `last_activity` come
from Freerouting's log when that board was taken, not from the board, and can differ from
it; they are `null` when the log cannot be read. `poll_count` is the poll that took the
board; `elapsed_seconds` is the time at the limit. The SES may be complete (the
optimizer was still running) or not, and neither field says which: inspect it. A job
that finishes during the last poll interval before the limit, or whose final download
the limit cuts off, is still answered as `OVERALL_TIMEOUT` with the board of an earlier
poll, if one was taken; if none was, the call fails as below.

A download that returns nothing (Freerouting has published no board yet) or fails never
fails the call: the board taken before stands, and the next poll tries again. If no board
was held at the limit, the call now returns `plan_blocked` instead of `handler_error`.
It names the limit and, when known, why the last download gave no board. No SES was
delivered. Check the diagnostics and retry with a new `ses_output_path`, increasing
`overall_timeout_seconds` if needed (up to 86400). A board held that cannot be moved
at the limit stays in `.copperpour-<uuid>.held.tmp.ses` beside `ses_output_path`, and
the error names it.

A child that exits, a job that ends `FAILED` or `TIMED_OUT`, ten missed polls and
a failed download at the `optimize_seconds` bound end the call as before, without
the board held; a download that never returns
makes the polls after it missed polls. The limit is reached at `overall_timeout_seconds`;
the call then waits up to three seconds for Freerouting to exit before it returns, as it
did for the error. `job_timeout_seconds` is unchanged: a job that reaches it ends
`TIMED_OUT` and Freerouting refuses its output.

A caller that read the timeout error as "no board" should check `success` and
`final_state`. On Freerouting 2.6 a board taken while the job still routes carries exit
stubs as protected wires, which `apply_specctra_ses` refuses (#1579); the SES is at
`ses_output_path` either way. To route again with a larger `overall_timeout_seconds`,
name a new `ses_output_path` or delete the existing SES and any `.freerouting.log` beside
it: a path that already exists is refused.

### `route_specctra_dsn` reads Freerouting's log on macOS and Windows (patch release)

Without `FREEROUTING_LOG`, `route_specctra_dsn` looked for Freerouting's log
only where Freerouting writes it on Linux
(`$XDG_STATE_HOME/freerouting/logs/freerouting.log`, by default under
`~/.local/state`). On macOS and Windows it found nothing, so
`unrouted_connections` and `last_activity` were `null` and the routed board
was not checked for completeness, even when every connection was routed.

It now looks where Freerouting 2.5 and 2.6 write the log on each platform:
`~/Library/Logs/freerouting/freerouting.log` on macOS and
`%LOCALAPPDATA%\freerouting\logs\freerouting.log` on Windows. Linux is
unchanged, and `FREEROUTING_LOG` still takes precedence. The default is under
the account's home directory, where Freerouting writes it, even when
`COPPERPOUR_HOME` is set. On macOS and Windows a
routed board can now report a count, and a job that left connections unrouted
now reports `success: false`, as it already did on Linux. Callers that set
`FREEROUTING_LOG` only to work around this can drop it.

### `run_erc` identifies schematic load and setup failures (patch release)

`run_erc` now returns specific errors instead of `handler_error` for these
failures, without writing the requested report:

- `file_not_found`: check the missing schematic path.
- `invalid_argument`: pass a regular schematic file and, if requested, an
  `output` filename in an accessible directory. Neither path may contain NUL.
  If the filesystem rejects a filename as too long, shorten it and retry.
  Direct handler calls also reject non-string `output` and invalid `severity`
  values. Omit `severity` for `warning`, or pass `error`, `warning` or `info`.
- `plan_blocked`: grant read access to the schematic or, if `kicad-cli`
  was not found, install KiCad 10 or set `kicad_cli` to its full path.
- `malformed_file`: `kicad-cli` rejected the schematic with exit code 3.
  Inspect `error.reason` for its diagnostic and open `error.path` in KiCad
  to check why it could not load.

Other CLI exits and unreadable or unrecognized ERC reports remain reportable
failures. They do not mean the schematic passed ERC.

### `save_project` refusals are typed, and an acknowledged save is verified (patch release)

`save_project` returned the generic `handler_error` when KiCad could not be
asked to save the board or refused the save (#1467). These expected refusals now
return a typed error with `recovery` guidance, and no bug report is captured:

- KiCad's IPC endpoint cannot be reached (for example nothing is listening, no
  address is configured, or the operating system refused this account access):
  `editor_unavailable`. Start KiCad with its API enabled, fix the configured
  address, or run Copperpour under the same account as KiCad, and retry.
- KiCad answers that no PCB editor is open at the endpoint, for example with
  only the Project Manager or the Schematic Editor open: `editor_unavailable`
  with `recovery.cause: "no_pcb_editor_at_endpoint"`. Open the board in
  KiCad's PCB Editor and retry. `save_project` saves only the board, not
  schematics.
- The open board has no file name yet (a new board never saved in KiCad):
  `ambiguous_open_board`. Save it once in KiCad under a file name, then retry.
- KiCad answers `AS_BUSY` (a dialog, an interactive tool or a zone fill holds
  the editor) or `AS_NOT_READY` (KiCad is still starting): `editor_unavailable`
  with KiCad's status in `recovery.evidence.status`, and
  `recovery.cause: "kicad_not_ready"` for `AS_NOT_READY`. KiCad gives these
  before it handles the request, so the board was not saved; clear the cause
  and retry. Any other KiCad error status stays a reportable `handler_error`.

KiCad also acknowledges a save whose write failed, for example when the file is
not writable, and shows its own error dialog. `save_project` now checks the
saved file against the open board after an acknowledged save too, as it already
did after a lost reply: the call succeeds only when Copperpour reads back a
saved file that matches the open board. Otherwise it returns
`mutation_outcome_uncertain` with the board's path; compare the board in KiCad
with the file before saving again. This adds a readback of the open board to
every save.

A lost or unreadable reply to the board lookup before the save still returns a
reportable `handler_error`. Successful responses are unchanged.

### Schematic bus tools name all faulty fields and type file read/parse refusals (minor release)

All four `sch_bus` tools (`add_bus`, `batch_add_bus`, `add_bus_entry`, and
`connect_pins_to_bus`) now return typed refusals when the schematic read fails
for a missing or non-UTF-8 file, `add_bus_entry` refuses S-expression parse
errors before writing, and multi-field argument refusals name every involved
field and document their `error.field` contract:

- **Multi-field `invalid_argument` diagnostics:** `add_bus` keeps
  `error.field` set to `x2` (now documented in its tool description for
  segments whose X and Y deltas both exceed `0.01` mm) and names `x1`, `y1`,
  `x2`, and `y2` in `error.reason`. `connect_pins_to_bus` keeps `error.field`
  set to `bus_y` (now documented in its tool description for post-schema
  both/neither checks) and names `bus_y` and `bus_x` in `error.reason`.
- **Missing or non-UTF-8 schematics:** once argument validation reaches the
  schematic read, all four bus tools now return `file_not_found` (with `path`
  and `absolute_path`) when the read fails with `NotFound` and `malformed_file`
  when it fails with `InvalidData` (non-UTF-8 bytes), instead of generic
  `handler_error`. Denied file reads and Windows sharing violations also return
  `file_not_found`. Lock-file I/O errors remain `handler_error`, and an unavailable
  lock directory is `conflict`, as for the other schematic tools. Check the path or
  repair the file before retrying.
- **`add_bus_entry` and `connect_pins_to_bus` use the shared schematic
  loader:** both read and parse the sheet as the other schematic tools do,
  before writing. A sheet that does not parse, or whose root is not
  `(kicad_sch ...)`, returns `malformed_file` and is left untouched; before,
  `add_bus_entry` wrote to it and fell back to default side labels. The
  parse diagnostic is `Cannot parse schematic '<path>': <parser diagnostic>`
  in both `message` and `error.reason`, with the parser diagnostic bounded to
  200 characters and without the duplicated `Parse error:` prefix
  `connect_pins_to_bus` used to give. A directory passed as `schematic`
  returns `invalid_argument` on `schematic` instead of `handler_error`.
  `add_bus` and `batch_add_bus` do not parse the sheet, so a directory still
  returns `handler_error` there.

### Remaining `sch_components` tools and `apply_template` refuse unreadable sheets by kind (minor release)

`delete_schematic_component`, `edit_schematic_component`,
`move_schematic_component`, `rotate_schematic_component`,
`mirror_schematic_component`, `move_region`, `add_component_annotation`,
`group_components`, `replace_component`, `update_symbols_from_library`,
`reset_schematic_field_positions`, `get_schematic_component`,
`get_schematic_pin_locations`, `batch_get_schematic_pin_locations`, and
`apply_template` now refuse unreadable target sheets by error kind before any
write (#1454).

Except for `rotate_schematic_component` with `autoplace_fields: true` (noted
below), all of these tools now load through the shared staged sheet loader
already used by the component placers and `list_schematic_components`:

- A missing schematic returns `file_not_found` (with `error.path` and
  `error.absolute_path`); check the path and retry.
- A directory given as `schematic` returns `invalid_argument` naming the
  `schematic` field; pass a file instead.
- A schematic that is not valid UTF-8, fails S-expression or model parsing
  (with `error.reason` bounded to 200 characters), or is not a `(kicad_sch ...)`
  document returns `malformed_file` naming `error.path` and `error.reason`;
  restore or re-save a valid schematic and retry.
- When Copperpour's document lock directory cannot be prepared, the call
  returns `conflict` naming that directory; fix the directory or
  `COPPERPOUR_STATE_DIR` and retry.
- Permission denial or a Windows sharing violation when reading the sheet
  returns `file_not_found`. Check read permissions or close the program holding
  the file and retry. A non-directory path component still gives `handler_error`.

When `rotate_schematic_component` is called with `autoplace_fields: true`, it
keeps its preview source loader so revision checks still precede decoding. It
now returns `invalid_argument` on `schematic` for a directory; missing
files, permission errors, and non-directory path errors still return
`file_not_found`, preview S-expression parse failures still return
`malformed_file` via the preview parser, and preview calls do not acquire
the document lock.

Behavior changes from prior releases:

- `delete_schematic_component`, `edit_schematic_component`,
  `add_component_annotation`, `group_components`, and `replace_component`
  previously returned `handler_error` for missing, non-UTF-8, or directory
  paths, and `stale_target` for truncated or non-`(kicad_sch ...)` sheets.
  They now return `file_not_found`, `invalid_argument`, or `malformed_file`.
- `move_schematic_component`, `rotate_schematic_component` (with
  `autoplace_fields: false`), `mirror_schematic_component`,
  `get_schematic_component`, and `get_schematic_pin_locations` previously
  returned `handler_error` for missing, non-UTF-8, directory, and truncated
  sheets, and `stale_target` for parseable non-`(kicad_sch ...)` sheets. They
  now return `file_not_found`, `invalid_argument`, or `malformed_file`.
- `rotate_schematic_component` with `autoplace_fields: true` previously
  returned `file_not_found` for a directory; it now returns
  `invalid_argument`.
- `move_region`, `reset_schematic_field_positions`,
  `update_symbols_from_library`, `batch_get_schematic_pin_locations`, and
  `apply_template` previously accepted a parseable non-`(kicad_sch ...)` file
  (such as a `.kicad_pcb` board) as an empty schematic, which could cause
  `move_region` or `apply_template` to overwrite it. They now refuse as
  `malformed_file` before any write.
- `apply_template` previously returned `file_not_found` for a directory or a
  permission-denied schematic and `plan_blocked` for lock-stage failures. It now
  returns `invalid_argument` on `schematic` for a directory, `conflict` for an
  unpreparable lock directory, and `handler_error` for other lock failures.

Decode the MCP error JSON and branch on `error.kind` (using `message` for
display). Every refusal happens before any write and leaves the target sheet
byte-identical. Responses for valid schematics are unchanged.

### `check_schematic_page_fit` measures inverted pins (minor release)

At the default pin symbol size (25 mil) and line width (6 mil), the check now
measures the inversion circle and shortened stem of a visible `inverted` pin
unless it has a selected alternate or electrical type `no_connect`. If this
was the only gap, `fits` can change from `null` to `true` or `false`. Check
`findings` for title-block intrusions from the circle's stroke.

Keep checking `unmeasured` for other pin decorations, visible no-connect pins,
selected alternates and inverted pins with a different symbol size or line
width. The arguments and response keys are unchanged.

### Copy a placed symbol's field positions and text style with `style_from` (minor release)

In `edit_schematic_component` or any `batch_edit_schematic_components` edit,
give `"style_from": "R1"` to copy from R1 on the same saved sheet. Omit it to
keep the previous behavior. The source must have one placed unit and at most
one sheet instance. A missing or ambiguous source refuses the whole call before
writing. Batch sources come from the sheet before the first edit. If another
save changes the sheet before a copy commits, reload it and check the source
and target again before retrying.

On a target with several placed units, select one with `unit`. The field offsets
turn and reflect with the body. Fields with the same name copy text rotation
and justification relative to the symbol, height, width, bold and italic.
The copy neither adds fields nor changes values or visibility. As with other
placement edits, a target on a reused sheet changes in every instance.

Explicit `field_placements` settings override the copy, one setting at a time.
For example, `{"reference":"R2","style_from":"R1","field_placements":{"Value":{"x":80,"hide":true}}}`
keeps the copied y coordinate, sets x to 80 mm and hides the Value text.
An explicit `size` sets both dimensions unless you give `width` too.

### New toolset `sch_tables`: `add_schematic_table`, `list_schematic_tables`, `edit_schematic_table` (minor release)

Three new saved-file tools add, list and edit a sheet's tables, what KiCad 8 and later
draw with Place > Add Table
([#1046](https://github.com/Copperpour/Copperpour/issues/1046)). They are a toolset of
their own, `sch_tables`, since `sch_batch` holds 20 tools.

`add_schematic_table(schematic, x, y, column_widths, rows, row_height?, external_border?,
header_separator?, row_separators?, column_separators?, revision?)` writes a table whose
top-left corner is at `x`, `y` (millimetres, rounded to KiCad's 0.0001 mm), with one
column per entry of `column_widths` and one row of `row_height` (default 5.08 mm) per
entry of `rows`, each a list of one string per column. The four line flags default to
`true`, as a new KiCad table draws every line. Cells are a new KiCad table's cells in a
project of default settings: 1.27 mm text at their top left, 0.9525 mm margins, no
fill. The block is written as
KiCad 10 saves it, so a save in KiCad keeps its bytes, before the sheet's first placed
symbol or, on a sheet without one, before KiCad's trailing instance tables.

`list_schematic_tables(schematic)` returns `count`, `tables` and the sheet's `revision`,
with `source: "file"`. Each table has `uuid`, `x` and `y` (its first cell's corner),
`width` and `height`, `column_widths`, `row_heights`, `rows` (the cell texts row by
row, as written) and `display_rows` (the same with each KIID cross-reference shown as a
reference). As in KiCad, the symbol is the one of the path's last uuid, so KiCad 8's
bare `${<uuid>:FIELD}` is shown too, with the reference of the sheet instance the path
names, or else of the first. A merged-away cell is listed with its text, as KiCad keeps
it.

`edit_schematic_table(schematic, uuid, revision, rows)` replaces the rows of the table
`uuid` on a sheet that still has `revision`. The table keeps its uuid, position, column
widths, border and separators. Row `i` keeps the height and the cells of the table's
row `i`: each cell's uuid and every token but its text, position and size, laid out as
KiCad lays it out. Rows past the old last row take the last row's height and cell style
under new uuids; rows past the new last row are removed.

In both writes, a cross-reference `${REF:FIELD}` whose `REF` is the reference
eeschema shows for a placed symbol of the design (with its unit in the project's unit
notation when the symbol has several units) is stored in KIID form,
`${/<sheet path>/<symbol uuid>:FIELD}`, as KiCad's table dialog stores it, so it keeps
naming that symbol when the design is renumbered. Every top-level sheet of the project
is searched, and the first such symbol in hierarchy order is taken. A reference that
names no symbol, an escaped `\${…}` or `\@{…}` expression and a text variable stay as
typed. Line breaks are written as `\n`, carriage returns dropped.

#### Refusals and recovery

- `invalid_argument`: a missing, malformed or non-positive length, a `rows` entry that
  is not one string per column (`rows[i]`), a non-boolean line flag, a directory given
  as `schematic`, or an edit `uuid` that names an item other than a table. Nothing is
  written.
- `file_not_found`: the sheet, or a sheet file of its hierarchy, does not exist,
  or access to the target sheet was denied. Check the message before retrying.
- `malformed_file`: the sheet or a sheet of its hierarchy is not UTF-8, cannot be parsed
  or walked, or holds a table without cells, a cell without its text, position, size or
  uuid, or column widths and row heights that do not match its cells.
- `stale_target`: a `revision` the sheet no longer has, a `uuid` that names no item of
  the sheet, or a prepared sheet that changes anything but the table. Nothing is written;
  list again and pass the new `revision` (and `uuid`).
- `plan_blocked`: `edit_schematic_table` on a table with a merged or rotated cell.
  Edit that table in KiCad.
- `conflict`: KiCad holds the sheet or its project's root schematic open, the sheet
  changed after it was read, or its project cannot be told.
- `mutation_outcome_uncertain`: the file read back is not the text written. Reload and
  inspect before retrying.

### `score_placement` reads legacy capacitor values (patch release)

When a footprint has no `Value` property, the decoupling check now reads
`fp_text value`. On boards saved by KiCad 7 or earlier, previously skipped capacitors
can now affect the score or appear in `unproven_decoupling_caps`. Rerun placement
scoring and review any plans that use it. No argument changes are needed.

### `score_placement` accepts explicit decoupling associations (minor release)

To check a capacitor against a particular IC supply pin, pass for example:

```json
{
  "board": "example.kicad_pcb",
  "decoupling_associations": [
    {"capacitor_reference": "C1", "ic_reference": "U1", "pin_number": "17"}
  ]
}
```

Use the pin's pad number as a string. The caller identifies the supply pin.
The scorer checks that the capacitor has a pad on that pin's non-ground net.
It does not infer a supply pin from its name or proximity.

Each capacitor may appear once. Use unique `C` and `U` references and the
existing capacitor families: 100 nF, 1 µF or 10 µF with limits of 2.5, 5 or
10 mm respectively. An invalid association refuses the whole call, even for
a capacitor outside `references` or `sheet_name`. Resolve duplicate board
references before retrying an `ambiguous_target` refusal.

For each selected, explicitly associated capacitor, the `decoupling_associations`
result adds `pin_number`. `distance_mm` measures between pad anchors on the
shared net, using the shortest distance if a terminal has several pads.
The scorer compares that distance to the inclusive limit at nanometre
precision, then displays it to three decimal places in millimetres.
Neither the eight-reference limit nor the connector exemption applies to these
pairs. Omit the list or pass `[]` for the previous behavior. Unlisted capacitors
keep the automatic checks and result fields.

### `search_symbols` keeps library symbol names between calls (patch release)

`search_symbols` used to read and scan every library in the searched tables on each
call. It now keeps each library's top-level symbol names between calls and reuses them
while the file's modified time and length are unchanged and that time was at least 2 s
older than the read. Results are the same, and a repeated search reads no library that
has not changed.

A library changed between calls, by Copperpour or another program, is read again on
the next search; one changed in the last 2 s is read on every search until it has
settled, so a same-length rewrite within a step of the file system's clock is found.
A file whose modified time is set back, or that becomes unreadable without a new time
or length, is still answered from the names read before. A library that cannot be read
or does not parse is skipped as before and tried again on the next call. Each search
drops the cached libraries its tables do not list.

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

### `set_footprint_graphics` writes user texts, and `get_footprint_info` lists them (minor release)

`set_footprint_graphics` accepts a `text` item beside its shapes:
`{"type": "text", "text": "+", "at": {"x": 1, "y": -2}}`, with optional `rotation`
(degrees), `font_size_mm` (`{"height", "width"}`) and `thickness_mm`; a new text defaults
them to 0, 1 × 1 mm and an eighth of the smaller glyph side. It is written as a user
text (`fp_text user`) with a new UUID, mirrored on a back layer. `append` adds texts on
`selector.layer`.

`selector.item_id` now also selects a user text, and the new `selector.text` selects the
one user text with exactly that text, for a text without an ID as in KiCad's own library
footprints. Both take `replace` and `delete` only, and refuse as `stale_target` when
nothing matches. Several matches by exact text return `ambiguous_target`, with each
candidate named by its item ID or, when it has none, its layer and `(at …)` position.
Duplicate item IDs still return `conflict`. A `replace` of one user text
with one `text` item takes the position and text from the item, and the rotation, glyph
size and thickness when the item gives them; it keeps the others and every other clause
the text had, such as its layer, ID, hide, justification, bold, italic and font face.
The old `render_cache` is dropped so KiCad can rebuild it. A one-for-one text
replacement refuses bare legacy keywords, such as `hide` or `unlocked` in `(at …)`,
as `invalid_argument` on `footprint_path`. Apply `upgrade_library` as below, then
inspect the footprint again. A KiCad 10 library upgrade can convert hidden `%R` user
text to a `Field4` property that `set_footprint_graphics` cannot select.

A layer selector still matches shapes only, so a layer `replace` or `delete` keeps every
text. A layer `replace` that includes a `text` item is now refused as
`invalid_argument` on `graphics`; append the text, or replace an existing text by
`item_id` or `text`. Reference and Value are never selected, in either the `(property …)`
or the older `(fp_text reference …)` / `(fp_text value …)` form. Move them with
`set_footprint_metadata`'s `field_placements`, which needs the `(property …)` form.
For an older footprint, pass its containing `.pretty` directory as `library_path` to
`upgrade_library`. Set `dry_run` to `false` to apply the upgrade (the default only
reports what would change), then retry `field_placements`.

With `include_graphics` or `graphics_layer`, `get_footprint_info` now lists each user
text in `graphics`, and counts it in `graphic_count`, as a `text` item with `layer`,
`text`, `at`, `rotation` (0 when the file gives none), `item_id`, and `font_size_mm` and
`thickness_mm` when the file has them, without `stroke_width_mm`. To write a listed text
back, drop `layer` and `item_id`, and select it by its `item_id`, or by its `text` when
`item_id` is null. If inspection lists an empty string with an ID, select it by that
ID and supply a nonempty `text` value in the replacement. Inspection can list a
whitespace-only text without an ID, but `selector.text` rejects blank text, so it
cannot select that item. A caller that expected only shapes in `graphics` should
filter on `type`. A user text missing its text or position is refused as
`invalid_argument` on `footprint_path` when graphics are requested.

### `set_footprint_metadata` sets net-tie pad groups (minor release)

`set_footprint_metadata` accepts `net_tie_pad_groups`, an array of strings, each the
numbers of the pads one net tie joins, separated by commas, such as `["1, 2"]`. It
replaces the footprint's `(net_tie_pad_groups …)` block, placed after `attr` as KiCad
writes it. Each pad number is trimmed and the numbers joined with `", "`, as KiCad's own
net ties hold them, so `"1,2"` is written as `"1, 2"`. An empty array removes the block.
The groups are then checked as placement and `update_footprints_from_library` check
them: a group naming a pad the footprint does not have, a pad in two groups, or an
empty pad number between commas is refused as `invalid_argument` on
`net_tie_pad_groups` before anything is written. The response reports `previous` and
`current` groups under `changes.net_tie_pad_groups` when they change.

A footprint of format 20220815 or older whose tags start with `net tie` ties every pad
without a block. Setting groups on it is refused as a pad in two groups, and an empty
array leaves that tie in place. Run `upgrade_library` on its `.pretty` directory with
`dry_run: false` first.

`get_footprint_info` now always returns `net_tie_pad_groups`, the groups the file's
`(net_tie_pad_groups …)` block lists, or an empty array.

`set_footprint_graphics`' description now lists the fields each item type takes and says
that an item has no `layer`; its behavior is unchanged.

### New tool `set_footprint_rule_areas` in `library_maintenance`; `get_footprint_info` lists `rule_areas` (minor release)

Issue #105. `set_footprint_rule_areas` (in the `library_maintenance` toolset, since
`library` is at the 20-tool soft cap) authors, replaces, and deletes rule areas
(`(zone ... (keepout ...))`) in `.kicad_mod` library footprints while preserving pads,
graphics, copper zones, groups, and 3D models.

`get_footprint_info` now always includes a `rule_areas` array listing each rule-area
zone's `item_id` (when present), `name`, `layers`, `points`, `point_count`, keepout
flags, `hatch`, `hatch_pitch_mm`, and `priority` (plus `hole_count` or
`placement_enabled` when applicable, or `unreadable` if a zone outline cannot be parsed),
while keeping `has_courtyard` restricted to footprint graphic shapes. Copper zones
without `keepout` or `placement` are excluded.

#### Tool contract and usage

- Load with `load_toolset` (`name: "library_maintenance"`), or invoke directly when
  `call_tool_allow_writes = true`.
- `mode`: `"append"`, `"replace"`, or `"delete"`. Optional `item_id` targets one rule area
  from `get_footprint_info` in `"replace"` or `"delete"` mode (a 1-for-1 `"replace"`
  preserves that ID); un-targeted `"replace"`/`"delete"` affects all rule areas.
- Each entry in `rule_areas` accepts `layers` (canonical KiCad layer names or copper
  wildcards `*.Cu`, `*In.Cu`, `F&B.Cu`), either `points` or `rect` in footprint-local
  millimetres, optional `name`, `keepout_tracks` / `keepout_vias` / `keepout_pads`
  (default `true`), `keepout_copper_pours` / `keepout_footprints` (default `false`),
  `hatch` (`"none"`, `"edge"`, or `"full"`, default `"edge"`), `hatch_pitch_mm` (`0.1` to
  `2.0` mm, default `0.5`), and `priority` (`0` to `2147483647`, default `0`).
- Writes use a revision-checked atomic replacement in KiCad 10's keepout layout
  followed by post-write readback verification.

#### Refusals and recovery

All validation and file-read refusals occur before any write and leave disk untouched:

- `invalid_argument`: non-`.kicad_mod` extension, directory/non-regular file as
  `footprint_path`, `item_id` used with `append` or blank, empty/missing `rule_areas` in
  `append`/`replace`, non-empty `rule_areas` in `delete`, unknown layer, both or neither
  of `points`/`rect`, zero-area or degenerate geometry, invalid `hatch`/`hatch_pitch_mm`,
  negative/fractional `priority`, or NUL in `name`. Fix the flagged argument and retry.
- `file_not_found`: footprint file missing or access denied. Check the `.kicad_mod`
  path and read permissions.
- `malformed_file`: non-UTF-8 bytes, invalid S-expression (reason bounded), or non-
  `(footprint ...)` root (legacy `(module ...)` suggests `kicad-cli fp upgrade`).
- `stale_target`: `item_id` matches no rule area (including when it names a copper zone).
  Re-read `get_footprint_info` to obtain current IDs.
- `ambiguous_target`: `item_id` matches several rule areas. The error carries
  `target` and `candidates` naming each occurrence by name (when present) and
  byte offset. Fix the duplicate `item_id` in the file, or retry without
  `item_id` to replace/delete all rule areas.
- `conflict`: rule area referenced by a footprint `group` on `replace`/`delete`,
  lock directory unavailable, or concurrent external modification before write.
  Reload/ungroup as appropriate and retry.
- `invalid_write_target`: `footprint_path` is a symlink or non-regular write target. Point
  `footprint_path` at the real `.kicad_mod` file.
- `mutation_outcome_uncertain`: post-write readback failed or differed from what was
  written. Re-read with `get_footprint_info` before retrying.

### `set_layer_constraints` starts blank rules files with `(version 1)` and validates before writing (patch release)

When updating constraints (`min_clearance` or `min_trace_width` provided) and the
sibling `.kicad_dru` file is missing, empty, or contains only whitespace,
`set_layer_constraints` now starts it with `(version 1)` in the existing file's
line ending (LF for a new file or one without CRLF-only line breaks), matching
`set_custom_rule`. Before, empty or whitespace-only files got rules with no
header, which KiCad silently ignores.

When updating constraints, `set_layer_constraints` now runs Copperpour's static
KiCad 10 rule-file check before writing (without invoking `kicad-cli`, so
`${...}` text variables are refused and runtime condition property names are not
probed). Any fault (such as a comment-only file or a file missing `(version 1)`,
a faulty existing rule, or an invalid layer name) now returns `plan_blocked`
with `error.operation: "set_layer_constraints"` and `error.reasons`, leaving the
`.kicad_dru` file unchanged.

User layer names are loaded from the requested `.kicad_pcb` when it exists and
constraints are being updated, so existing `.kicad_dru` rules (and `layer`
arguments using `[A-Za-z0-9._]`) referencing board user-named layers are
accepted. If an existing `.kicad_pcb` cannot be read or parsed for layer names,
the call refuses without writing to `.kicad_dru` (`invalid_argument` when `board`
is a directory, `malformed_file` for non-UTF-8 bytes or an unparseable
S-expression, and `file_not_found` for permission denial). Unclosed strings and
unbalanced parentheses in the existing `.kicad_dru` still return `malformed_file`.

When neither `min_clearance` nor `min_trace_width` is passed, no update is made:
the tool neither reads nor writes the `.kicad_pcb` or the `.kicad_dru`.

Callers hitting `plan_blocked` or `malformed_file` should repair the `.kicad_dru`
(for example add `(version 1)` at the top or fix the reported rule/layer) or
the `.kicad_pcb`, then retry. For `file_not_found` on an existing `.kicad_pcb`,
check read permissions and retry.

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

### `set_placed_footprint_models` types busy KiCad and out-of-range indexes (patch release)

After it has identified the board, `set_placed_footprint_models` returned the
generic `handler_error` when KiCad answered `AS_BUSY` (a dialog, interactive tool
or zone fill holds the editor) or `AS_NOT_READY` to one of its board or footprint
reads, or to the edit itself when a fresh readback then showed the footprint
unchanged (#1468). It now returns `error.kind: "editor_unavailable"`, the kind it
already used when KiCad refused the board lookup, with `recovery` naming the
status, `mutation_outcome: "none"` and `retry_safe: true`. Do what
`recovery.retry_prerequisites` says, then retry. An edit whose readback cannot
show either the old or the requested model list is still
`mutation_outcome_uncertain`.

A `replace` or `remove` whose `model_index` is not below the footprint's number
of 3D models now returns `invalid_argument` naming `model_index` instead of
`handler_error`. It is refused after the revision check and before any edit is
sent. Inspect again and pass an index from the returned `models` list, or use
`append`.

Other failures and successful responses are unchanged.

### New tool `set_routing_net` (minor release)

`set_routing_net` (`pcb_copper`) assigns an existing non-empty board net (`net`) to
existing tracks, arcs and vias on the board open in KiCad, selected as
`set_routing_lock` and `delete_routing` select them: by `uuids`, by `nets` or with
`all: true`, optionally narrowed by `item_types` (`track`, `arc`, `via`). It runs as a
dry run by default; applying requires that dry run's `plan_revision` as
`expected_plan_revision`. The apply runs in one checked KiCad commit and undo step, reads
back every selected item by UUID, preserves lock state and all non-net properties, and
never saves or refills zones (`refill_required_before_drc: true` when copper changes).

Items already on `net` are counted in `already_on_net_count` and left out of the update
while still bound into `plan_revision` and post-commit readback; applying when nothing
needs to change checks for an unresolved commit (`check_staged_read`) and returns
`unchanged: true` without opening a commit. Requested source nets with no track, arc or
via of any kind are listed in `nets_without_routing`, and the response summarizes the
changed items' prior nets in `previous_nets` and `locked_changed_count`. UUIDs match in
either case.

It refuses before any change stays applied:

| Condition | Error kind |
| --- | --- |
| `net` is empty, whitespace-only, unknown on the board, or has netcode 0 | `invalid_argument` (`field: "net"`) |
| A selected item whose net would change is locked (or of unknown lock state) and `include_locked` is not true | `plan_blocked` with `reasons` |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| A read before any commit gets no usable reply | `plan_blocked`; nothing was sent |
| The board, target net (different net requested, or netcode changed / net removed inside the commit), `include_locked`, selector (`uuids`, `nets` or `all`, and `item_types`) or selected items changed since the dry run | `stale_target` |
| KiCad stores changed items on another net while preserving all other properties, and a second verified commit restores the originals | `plan_blocked` naming each overridden item |

If the commit, drop, readback or restoration cannot be confirmed, or if readback shows a
non-net property or an already-on-net item changed, the call returns
`mutation_outcome_uncertain` naming the affected UUIDs to inspect before retrying. An
unresolved prior commit blocks applies (including no-op applies) with
`ipc_outcome_unknown`.

### `set_symbol_graphics` writes texts; `get_symbol_info` lists a text's bold, italic and justify (minor release)

Issue #1042. `set_symbol_graphics` now takes a `text` item in `append` and `replace`,
in the form `get_symbol_info` lists: `text`, `at` (`{x, y}`, millimetres, y up),
`rotation` (degrees), `font_size_mm` (`{height, width}`), and optional `bold`,
`italic` and `justify` (`left` or `right`, `top` or `bottom`, or one of each, such
as `"left top"`). A replace can move, turn, resize or retext a text by its index.
The angle is written in KiCad's whole tenths of a degree and listed so: `22.55`
becomes `22.6`.

An appended text goes after the unit's shapes and texts, before its text boxes and
pins. An append takes shapes or texts, not both: a call with both is refused as
`invalid_argument` on `graphics` before writing; append the others in a second
call. Shapes still go after the unit's shapes, before its texts. A replace writes
the new item where the old one was, whatever its kind, as before.

`get_symbol_info` now lists `bold: true`, `italic: true` and `justify` on a text
item when the file has them, including the bare `bold` and `italic` of KiCad 6 and
7 libraries. `copy_symbol` and `derive_symbol`, which answer with the symbol as
`get_symbol_info` reports it, list them too. A text without them is listed as
before.

A replaced text is written with only what its item says: a font face, thickness,
colour or link it had is not kept, and nor is a private flag, which the
replace's warning names.

`get_symbol_info` now lists a private text or text box (`(text private "…" …)`)
with its own text; it listed `private` as the text before.

### `settings_launcher.py` defers type annotations for KiCad's Python 3.9 (patch release)

The KiCad PCM plugin action **Copperpour Settings** (`plugin/settings_launcher.py`)
previously evaluated the `list[str] | None` annotation on `main` at import time. On
macOS, KiCad 10 bundles Python 3.9, which lacks PEP 604 runtime union syntax and exited
with `TypeError: unsupported operand type(s) for |: 'types.GenericAlias' and 'NoneType'`.

`plugin/settings_launcher.py` now enables `from __future__ import annotations` so the
launcher starts cleanly on Python 3.9 as well as newer Python releases. Users on affected
installations can upgrade the PCM package; no configuration changes are required.

### Denied document reads return `file_not_found` (patch release)

The shared saved-file readers now return `file_not_found` with `error.path`
and `error.absolute_path` instead of a reportable `handler_error` when read
permission is denied or another program blocks read sharing on Windows. This
includes optional reads: only a missing file counts as absent.

Check `message` before creating a file. If the file exists but cannot be read,
fix read permissions or close the program holding it and retry. If access to
the parent directory is denied, check the path and permissions first.

`import_jlcpcb_part` stops if deleting the old symbol fails. A symbol absent
from a readable library still imports normally. If deletion returns
`mutation_outcome_uncertain`, reload the library to see whether the old symbol
remains. If deletion succeeded but the next read is denied, `message` names the
removed symbol and library. Inspect the library before retrying.

A denied read of the footprint to replace can follow a successful symbol
write. Inspect `imported.symbol_path` before retrying.
`imported.footprint_path` is null in this case, `error.path`
names the unreadable file and placement has not started. A denied read
while attaching a model still carries the model recovery details.

If `apply_template` has already placed parts and a net's wiring step cannot
read the sheet, check `connections_unresolved` when final verification
succeeds. Finish the missing connections rather than placing the parts again.

Closed-board placement and mounting-hole insertion now distinguish the
document read from lock and writer errors. A `NotFound` or `InvalidData`
I/O error at those other stages no longer implies a missing or malformed
board. A failed readback after replacement still requires inspection before
retrying.

### The Specctra round trip hands a project's custom rules to Freerouting (minor release)

`export_specctra_dsn` no longer refuses a `.kicad_dru` with a rule a route could break:
`custom DRC rules are not carried to the router, so Copperpour cannot vouch for routes
against them: <path> (rule '<name>' has a '<type>' constraint, which a route can break)`.
The DSN still carries none of its rules. The export lists them in a new
`custom_rules_for_router` array and records them, with the file's SHA-256, under
`custom_rules_for_router` in the reverse manifest. `custom_rules_not_carried` still lists
the rules of a file whose every rule binds only pads, as before. A file that does not
parse is still refused, `plan_blocked`, and its message no longer ends "For valid rules
the router cannot carry, route in KiCad." This holds for every `native_bridge_mode`.

`route_specctra_dsn` uploads the project's rules file, the `.kicad_dru` named like the
`.kicad_pro` it reads, unchanged, when the Freerouting JAR lists `upload_job_kicad_file`;
Freerouting reads it as the job's rules. A file whose every rule binds only pads is
uploaded too. Freerouting 2.6.0 and earlier do not list the tool
(freerouting/freerouting#1278 adds it). With a JAR that does not:

- a file with a rule a route could break is refused before a job is created:
  `plan_blocked`, `this Freerouting cannot take the custom rules file <path> ...`. Route
  with a Freerouting that lists the tool, or route in KiCad. A DSN written by KiCad's own
  exporter for such a project was routed without its rules before; it is now refused too.
- a file whose every rule binds only pads is not sent, as before, and is named in
  `project_rules.not_applied`.

A rules file that does not parse is refused before Freerouting starts, whatever the JAR,
as the export refuses it: `plan_blocked`, `the custom rules file <path> does not parse:
<fault>`; one that is not UTF-8 is `malformed_file`. As in the export, the check knows no
board layer names, so a rule naming a renamed layer, or holding a text variable, is one
that does not parse. With no project read, no rules file is read either. `project_rules`
in the answer gains `custom_rules_path`, the file found, or null. A file Freerouting
cannot read ends the call with Freerouting's answer, before the job starts.

The reverse manifest moves to schema 10, which every export now writes. A Copperpour
release from before this change refuses a schema 10 manifest: export and import with the
same release. A manifest of an earlier schema still imports. `plan_specctra_ses_import`
and `apply_specctra_ses` refuse a session once the recorded file has changed or is gone
(`stale_target`), and the candidate DRC checks every rule under it.

### `plan_specctra_ses_import` and `apply_specctra_ses` type manifest, session and stale-board refusals (patch release)

`plan_specctra_ses_import` and `apply_specctra_ses` returned a generic `handler_error`,
captured as an issue report when issue reporting was on, when they refused the reverse
manifest, the session or the board they were given (#1621). These are now typed refusals,
and nothing is applied:

- A manifest that is malformed or that the import cannot use (an unsupported schema, a
  padstack named twice, recorded custom rules, pins that do not match the board it was
  exported from) returns `malformed_file` with the manifest as `path`.
- A session that does not parse or does not fit its manifest (a moved component, an
  unknown net, a route through a keep-out) returns `malformed_file` with the session as
  `path`.
- A manifest the live board or its project no longer matches (another revision or board,
  changed locked routing or zones, a changed or missing custom rules file) returns
  `stale_target` with the board as `target`.

Each `reason` is the refusal's text as before, and each message is "Specctra SES import
refused: " and that text. A live board whose text does not parse, or one that changes
during the call, still returns `handler_error`. Successful responses are unchanged.

### The Specctra round trip accepts slots, offset copper and shared drills (minor release)

`export_specctra_dsn` no longer refuses a through-hole pad with an oval drill (a slot):
`unsupported through-hole pad <reference>-<number>: oval drill`. The pad's copper is
written as for any other through-hole pad, as KiCad's own Specctra exporter writes it; the
DSN has no drill, round or oval, so the router sees the copper alone. This holds for every
`native_bridge_mode`, and `plan_specctra_ses_import` and `apply_specctra_ses` read such a
board.

- **Offset copper.** A pad whose copper is shifted off its hole (KiCad files the offset
  inside the drill, for a surface-mount pad too) is exported with the copper shifted, as
  KiCad's exporter writes it, and pads that differ only by the offset have padstacks of
  their own. Before, the copper was centred on the hole: export again a board with offset
  pads, and do not route from a DSN written earlier. Native adoption compares the shifted
  copper. A drill, or a slot, that does not lie strictly inside the shifted copper, judged
  against its shape (a circle, an oval, a rounded rectangle or a rectangle; a custom pad
  by its anchor), is refused as one as wide as its copper is: `pad <reference>-<number>
  drill <d> um with its copper offset <x> x <y> um does not lie inside its copper` (`slot
  <x> x <y> um` for a slot).
- **Pads of one copper with different drills.** KiCad names a padstack by its copper, so
  its DSN has one padstack for them; the Rust writer now does the same, and the native
  bridge no longer refuses such a board with `KiCad native DSN gives one padstack '...'
  to pads that the Rust export keeps apart: ...`. This includes custom-shape pads of one
  copper with different drills, which were refused before. The reverse manifest records
  each pad's drill on its pin (`drill_um`: the drill's diameter, or a slot's shorter side;
  nothing in the import reads it) and no longer on a pad's padstack, where only a via's
  remains. A native padstack name that two manifest entries of different geometry would
  share is still refused at adoption.
- **Non-plated slots.** A non-plated oval drill is a keep-out of its oval in the DSN
  image, a `path` as wide as the shorter side plus twice the board's hole clearance, as a
  non-plated round hole is a keep-out circle. KiCad's own DSN covers a slot only as a
  circle of the drill's x size on a circular pad, so native adoption refuses a board with
  one: `KiCad's native DSN has no keep-out for the non-plated slot of <reference>; export
  it with the Rust writer`. `require` is blocked with `plan_blocked`, and `prefer` falls
  back to the Rust writer. The manifest's hole carries `drill_length_um` and
  `drill_direction_degrees` for a slot, and the import checks them against the board.
  Still not covered: a round non-plated hole on a pad that is not circular is adopted with
  no keep-out in KiCad's DSN, as before this change.

The reverse manifest moves to schema 9: `drill_um` on each pin, `offset_x_nm` and
`offset_y_nm` on a padstack, `drill_length_um` and `drill_direction_degrees` on a hole. A
Copperpour release from before this change refuses a schema 9 manifest: export and import
with the same release. A manifest of an earlier schema still imports.

A slot's clearance to other copper is checked by the candidate DRC of `apply_specctra_ses`
under the project's rules, as a round hole's is.

### `set_board_stackup` accepts mask and silkscreen materials (minor release)

Existing calls need no changes. On a closed board, `solder_mask` now accepts
`material`, `epsilon_r` (positive) and `loss_tangent` (zero or positive).
`silkscreen` also accepts `material`. Custom names are allowed.

Each setting applies to both enabled sides. Omitted fields keep each layer's
values. When a mask gains a material and has no electrical values, KiCad's
defaults are 3.3 for εr and 0 for loss tangent.

If you supply either number and any enabled mask layer lacks a material,
the tool returns `invalid_argument` without writing. Supply `solder_mask.material`
in the same call so KiCad keeps the numbers.

### Live placements refuse pad outlines that miss the pad (patch release)

After a flip, KiCad can return a pad's old copper outline even on its new layer.
If the outline misses the live position of a centred pad, `move_component`,
`rotate_component`, `set_component_placements`, `align_components`, `repeat_layout`
and `transform_pcb_items` now return `plan_blocked` before writing. This includes
previews and, where supported, `allow_copper_conflicts: true`. That option only
overrides conflicts the check could identify. Save the board and reopen it in
KiCad before retrying. Saving alone may leave the old outline in use.

This check cannot detect stale outlines for off-centre pads or when the old
outline still covers the pad's position. A second `flip_component` can also
detect stale padstack presence, as before.

### A symbol `lib_id` whose library is a path no longer resolves through the install (patch release)

A `lib_id` library nickname names a library table row. After the library
tables, symbol lookups also tried `<nickname>.kicad_sym` and
`<nickname>.kicad_symdir` in KiCad's installed symbol directories. A nickname
such as `../libs/MyParts` or `/home/me/libs/MyParts` could therefore name a
library anywhere on disk (#1591). The install lookup now requires one normal
path component and rejects `/`, `\`, `:` and NUL on every platform. Exact
library table matches still work. Placement validates units against the
embedded definition when the schematic already has one.

Where such a `lib_id` resolved only through the install, it is now refused as a
library that does not resolve. Without a global `sym-lib-table`,
`add_schematic_component`, `replace_component`, `apply_template`,
`add_power_symbol` and `batch_add_power_symbol` return the existing
`plan_blocked` "Could not resolve or prepare library symbol" refusal before
writing. `batch_place_components` reports that entry as `plan_blocked` in
`failures` and still places the other entries, and
`update_symbols_from_library` lists it under `errors` and still refreshes the
others. With or without a global table, `get_symbol_info` returns
`file_not_found` and `copy_symbol` returns `invalid_argument` on `lib_id`.

Register the library with `register_symbol_library` and use its nickname, or
pass `library_path` and `symbol_name` to `get_symbol_info` or `copy_symbol`.

### `update_pcb_from_schematic` carries exclude from position files (minor release)

`update_pcb_from_schematic` now sets a footprint's exclude from position files
from its symbol, as KiCad's Update PCB from Schematic does, beside DNP and
exclude from BOM. A footprint that differs from its symbol only in this flag is
planned as an update, and each planned `add` and `update` lists
`exclude_from_pos_files` next to `dnp` and `exclude_from_bom`. On a board synced
by an earlier version, the next dry run plans an update for every footprint
whose symbol has `in_pos_files no` but whose footprint lacks the flag, or the
other way round.

A multi-unit symbol whose units disagree on `in_pos_files` is refused like one
whose units disagree on board, BOM or DNP. `edit_component`'s warning about a
linked footprint now names `exclude_from_pos_files` too, since the next sync
sets it from the symbol again.

### `transform_pcb_items` keeps groups through undo on KiCad 10.0.9 and reports a dropped grouped commit as uncertain (minor release)

On KiCad 10.0.9, one undo after a grouped transform dropped footprints and
member groups from their groups. Grouped transforms now keep every group and
member through one undo on KiCad 10.0.9 as on earlier supported versions.

When a commit that sent a group is dropped, for example after KiCad refuses an
item or replies late, the tool now returns `error.kind:
"mutation_outcome_uncertain"` with the target and group UUIDs, instead of
`plan_blocked` or `ipc_batch_recovered`. KiCad's rollback can leave group
members outside their groups even when the board text reads as before. Check
those groups in KiCad before retrying. Transforms that touch no group are
unchanged.

### Live PCB writes wait for unresolved KiCad commits (patch release)

After an uncertain commit, Copperpour remembers the pending transaction across
tool calls in this process. This includes a publish or drop whose reply does
not decode as an `EndCommitResponse`. A later write on the same IPC endpoint
can now return `ipc_outcome_unknown` instead of joining the old commit or
reporting a generic failure. A missing or unreadable `BeginCommit` ID also
leaves the transaction uncertain. Unexpected malformed replies can still
produce a local issue report.

Inspect the live board and reconcile staged or applied changes before deciding
what to repeat. A new commit on the same board retries a drop only if KiCad
explicitly refused the drop as busy. A failed connection before sending that
retry leaves it pending. A lost reply does not authorize another drop.

A successful new `BeginCommit` or a changed KiCad instance token establishes
that the old commit is no longer open. If the `BeginCommit` reply is lost or
lacks a usable token, the first token seen afterwards cannot prove a restart.
Neither a fresh commit nor a restart proves whether the old changes landed.
Copperpour never replays the original batch or tries to drop an uncertain publish.

Reads remain available for inspection. They can show unpublished edits.
If an edit used board data read while a commit was unresolved, the client
refuses it even after cleanup. This includes edits that appear unnecessary
only because the board shows the requested state or hides a target before
rollback. For example, `flip_component` cannot confirm the requested side
from such a read. `update_footprints_from_library` and
`repair_corrupted_footprints` still allow previews but cannot confirm an
empty plan on apply. Tools that read the board before committing cannot send
a fresh `BeginCommit` while a non-busy commit remains unresolved; start a
fresh tool call once the earlier commit is resolved (after busy-drop cleanup
or reconciling unsaved work and restarting KiCad). Embedders should use a
new IPC client.
