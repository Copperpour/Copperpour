### `check_schematic_page_fit` measures images, directive labels and rule areas (minor release)

`check_schematic_page_fit` used to list every image, directive label and rule area in
`unmeasured` as `unsupported_item_type`, which kept `fits` at `null` unless something else
made it `false`. It now measures them as KiCad 10 plots them, so `fits` can change from
`null` to `true` or `false`, and findings can have the kinds `image`, `netclass_flag`,
`directive_label` and `rule_area`.

- An image counts as its whole rectangle, including transparent parts.
- A directive label counts as its flag and its visible fields.
- A rule area counts as its outline and fill. Its `uuid`, which was `null` in
  `unmeasured`, is now the one KiCad gives the area.

`fits` stays `null` for these, unless something else makes it `false`:

| Reason | Meaning |
| --- | --- |
| `image_format_not_measured` | The image has no data or is not a PNG. Convert it to PNG and place it again. |
| `invalid_image_data` | The image is not base64, or the PNG is cut short or has a damaged header. Place the image again. The pixels are not checked. |
| `directive_label_text_not_measured` | The directive label has a text of its own, which KiCad's editor doesn't write. |
| `netclass_field_name_not_measured` | A Netclass field is shown with its name. See below. |
| `unsupported_text_style` | A field is italic or in another font. KiCad 10 makes the fields of new directive labels italic. |
| `project_text_pen_not_measured`, `project_overbar_offset_not_measured` | The project changes how a directive label's text is drawn. |
| `patterned_geometry_not_measured` | The box around a dashed edge of a rule area reaches the title block or crosses the frame. |
| `unresolved_text_variable`, `unsupported_glyph`, `unsupported_multiline_text` | A field has a text variable, an unsupported character or several lines. |
| `invalid_item_geometry` | A position or outline is missing or malformed, a length, shape or scale is malformed, or a rule area has several outlines. A length, shape or scale that is left out has KiCad's default. |
| `shape_title_block_intersection_not_measured` | The box around a filled rule area reaches the title block. |

On any label, a Netclass field shown with its name is now reported as
`netclass_field_name_not_measured`. KiCad draws that name in the language of its user
interface, such as `Net Class` or `Netzklasse`, and the sheet doesn't record the language.
It used to be measured under its saved name, so `fits` can change from `true` or `false` to
`null` for local, global and hierarchical labels. This covers `Netclass`, `Net Class` and
the older translated names in Latin letters. A name in another script, such as `网络类`, is
still `unsupported_glyph`. Hide the field's name to have it measured.
`preview_block_order` refuses such a label with the same reason.

Tables are still reported as `unsupported_item_type`. `preview_block_order` still refuses
sheets with images, directive labels or rule areas.

Arguments and response keys are unchanged.
