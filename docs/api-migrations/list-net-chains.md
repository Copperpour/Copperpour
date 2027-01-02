### `list_net_chains` reads KiCad 11 net chains (minor release)

Issue #1898 (part 2). A new read-only `pcb_rules` tool, `list_net_chains`, lists KiCad
11 net chains from either a saved `.kicad_sch` or a saved `.kicad_pcb`.

- Pass either `schematic` or `board`, never both.
- On a schematic, each entry reports `name`, optional `from` and `to` (`reference`,
  `pin`), optional `net_class`, optional `color` (`r`, `g`, `b`, `a`), and deduplicated
  `nets`. KiCad writes schematic chains only in the project's first top-level sheet;
  when a chainless sheet is not proven to be that sheet via `.kicad_pro`
  (`schematic.top_level_sheets`), the response includes a `note` naming the first
  top-level sheet when known (or stating that no owning `.kicad_pro` was found or
  ownership could not be confirmed). The response sets `document_type: "schematic"`,
  `format_version`, `count`, `net_chains`, and `source: "saved_schematic"`.
- On a board, each entry reports `name`, deduplicated `nets` (with legacy numeric net
  codes resolved against the board's top-level net table), and up to two `terminal_pads`
  (`uuid`, plus resolved `reference` and `pad` when the pad UUID exists on the board).
  The response sets `document_type: "board"`, `format_version`, `count`, `net_chains`,
  `sources.net_chains: "saved_board"`, and `source_evidence` (including editor lock
  presence). Unsaved editor changes are excluded.
- KiCad 10 files and files with no chains return `count: 0` and an empty `net_chains`
  list.
- Refusals: missing, both, empty, non-string, or directory paths return
  `invalid_argument` (correct the argument and retry); missing or unreadable files return
  `file_not_found`; invalid UTF-8, broken S-expressions, wrong document roots, or
  malformed net chain clauses return `malformed_file` (repair the file in KiCad and
  retry).

No existing tool signature or behavior changes.

Checked with KiCad 11.0.0-rc1 and KiCad 10.0.9.
