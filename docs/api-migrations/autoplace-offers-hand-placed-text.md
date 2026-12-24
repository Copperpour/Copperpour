### `autoplace_schematic_fields` offers moves for colliding hand-placed text (minor release)

`autoplace_schematic_fields` previously reported any Reference or Value neither at its
library default nor marked `fields_autoplaced` as `positioned`, offering no move even
with a wire through the text.

- Such a field now gets an entry with `evidence: "hand_placed"` when it touches a wire,
  label, other text, another symbol's body, pin, drawn pin number, pin name outside its
  symbol's body, or no-connect mark. The same `evidence` is set when no clear position is
  found, using the existing reasons (`clear_position`, `no_clear_side`,
  `would_label_neighbour`, `move_power_to_pin`). `hand_placed` covers any field off its
  default without the marker, including one placed earlier with `autoplace_fields: true`.
- A hand-placed field touching none of those stays `positioned` with no `evidence`. Lying
  over its own symbol's body does not count, since many chips carry their value inside it
  on purpose. `do_not_autoplace` fields are still never offered.
- Because a symbol's two fields are placed together, an offer for one can change when its
  hand-placed partner is now offered too. After an approved write clears the symbol's
  marker, a partner field that still collides and has a clear position stays on offer as
  `hand_placed` instead of appearing in `withdrawn_offers`.

Nothing moves without that field's own `approval`. Callers that approve every offer will
now move colliding hand-placed text; to leave it alone, skip entries with
`evidence: "hand_placed"`. `autoplace_fields: true` on `add_schematic_component`,
`batch_place_components`, and `rotate_schematic_component` does not change (a turn still
protects hand-placed text). No arguments or names change.
