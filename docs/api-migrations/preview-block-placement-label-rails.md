### Recognise label-named bypass rails in `preview_block_placement`

An explicitly assigned bypass capacitor can receive a checked plan when saved labels
name its supply and ground nets and the capacitor shares those nets with the assigned
supply input and another power input on the anchor. The ground label must be `GND` or
end in `_GND`, for example `MB_GND`. This is stricter than the power-symbol rule:
an arbitrary substring in a free-form label does not establish a return. The preview
keeps existing labels in place and does not write the sheet.

The request and response schemas are unchanged. Review the returned status and plan:
an ambiguous assignment or return does not authorize a move.
