### New tool `delete_footprint` (minor release)

`delete_footprint` (toolset `library_maintenance`) removes a footprint from its `.pretty`
library, as KiCad's footprint editor does: `library_path` and `footprint_name`, as
`rename_footprint` takes them. The name must match the file name exactly, case included.
It refuses a folder that is not a `.pretty` library (`invalid_argument` on
`library_path`), a library the system will not remove from (read only), on Windows a
read-only footprint file, which KiCad does not remove there, and a footprint file that
changed after it was read (`conflict`). Only regular `*.kicad_mod` files are footprints,
the extension matched case-sensitively except on Windows, as KiCad lists them. A failure
once the file is gone, such as the directory sync, returns `mutation_outcome_uncertain`. The answer gives the `removed_path` and
a `kept_references` note: symbols and placed footprints that name the footprint keep that
library id, which no longer resolves, as after a delete in KiCad. No existing tool
changes.
