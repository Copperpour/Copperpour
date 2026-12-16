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
