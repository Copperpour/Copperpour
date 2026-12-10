### `create_footprint` places the pin-1 dot outside the body when given (patch release)

When `body_width` and `body_height` are supplied, `create_footprint` now places the
pin-1 silk dot outside the component body and its silk outline, clear of all pads, so
the assembled package does not cover it
([#966](https://github.com/Copperpour/Copperpour/issues/966)). In v0.18.0, the default
pin-1 dot moved from outside the silk outline to inside the fabrication outline; when
no body dimensions are supplied, the dot remains inside the pad envelope. If no outward
position clears all pads, the dot is omitted and `pin1_marked` is `false`.

No arguments or response fields changed. Callers regenerating footprints that pass
`body_width` and `body_height` will see the pin-1 dot move outside the body.
