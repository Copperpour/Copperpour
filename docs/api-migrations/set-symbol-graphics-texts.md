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
