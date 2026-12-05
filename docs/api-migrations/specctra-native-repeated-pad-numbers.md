### The KiCad-native Specctra export accepts repeated pad numbers (minor release)

`export_specctra_dsn` with `native_bridge_mode: "prefer"` or `"require"` used to
refuse KiCad's native DSN for a board where a footprint has several pads with
one number, such as a connector's two `MP` pads (#386). `"require"` failed and
`"prefer"` fell back to Copperpour's own export. Both now adopt KiCad's DSN.

KiCad names such pads `MP`, `MP@1`, … in the order it holds them in memory.
The saved board doesn't record that order, because KiCad sorts the pads when it
saves. Copperpour's export names them in pad-UUID order. On adoption, each pad
is matched to the native pin of its number at the same position in the
footprint, and the reverse manifest takes KiCad's names. Each pin's `pad_uuid`
stays the physical pad's. Adoption is refused, and `"prefer"` falls back as
before, when:

- two pads of one number sit at the same position;
- KiCad's DSN has no single pin of that number where a pad sits.

The reverse manifest moves to schema 8. When adoption renamed a pin, the
manifest records `"dsn_pin_names": "kicad"`; otherwise the key is absent. For
such a manifest, `plan_specctra_ses_import` and `apply_specctra_ses` check each
pin by its pad's UUID, number and net, and each number's pin names together
against the board's. They refuse `"kicad"` under an older schema. A Copperpour
release from before this change refuses every schema 8 manifest as
`unsupported Specctra manifest schema 8`: export and import with the same
release.
