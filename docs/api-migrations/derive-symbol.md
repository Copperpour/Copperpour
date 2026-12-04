### Add `derive_symbol` (minor release)

`derive_symbol` (toolset `library_maintenance`) adds a symbol that extends another
symbol of the same `.kicad_sym` library, as KiCad's New Symbol dialog does with "Derive
from existing symbol" (#834). It takes `library_path`, `parent` and `name`, the
dialog's options `keep_footprint`, `keep_datasheet`, `transfer_user_fields` and
`keep_user_field_content` (all false by default), and the field arguments
`set_symbol_properties` takes (`reference_prefix`, `value`, `footprint`, `datasheet`,
`description`, `keywords`, `fp_filters`, `fields`), applied on top, so an explicit
`value` or `datasheet` wins over the copied Value and over `keep_datasheet`.

The symbol is written as KiCad 10 saves it, where its save order puts it, with the
parent's keywords and footprint filters, which KiCad writes for a derived symbol
without its own. A name the library already has, a parent it lacks, a parent whose
chain of `extends` loops, and a parent without KiCad 10's mandatory fields are refused
before anything is written. The name is escaped as the dialog escapes it: a space inside
becomes `_`, and a `:` is stored as `{colon}`; a power symbol's Value is that name.

The answer is the new symbol as `get_symbol_info` reports it (`name`, `properties`, and
the root's `pins` and `graphics`), with `library_path`, `parent` and the field
`changes`.
