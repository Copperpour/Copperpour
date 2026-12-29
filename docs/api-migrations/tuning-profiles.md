### Tuning profiles can be read, written and named on a net class (minor release)

Issue #1989. Three `pcb_rules` tools are new: `get_tuning_profiles`,
`set_tuning_profile` and `delete_tuning_profile`. KiCad's length and skew rules in ps
measure a net by the profile its net class names, and count no delay for a net without
one. The two that write refuse a project whose profiles KiCad 11 has saved, as those are
in a newer form.

`create_netclass` takes `tuning_profile` (omitted keeps it, `""` clears it), refuses a
name the saved project has no profile of, and answers with the class's own.
`get_netclasses` reports `tuning_profile` too, with `inherits` naming it when it comes
from the `Default`. No existing call needs to change.
