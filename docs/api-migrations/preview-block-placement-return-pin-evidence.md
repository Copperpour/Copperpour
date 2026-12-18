### `preview_block_placement` accepts labelled bypass returns from anchor pin evidence (minor release)

`preview_block_placement` now accepts a labelled bypass return net whose name is not
`GND` or `*_GND` (such as `AGND`, `DGND`, `PGND`, `GNDA`, or `VSS`), provided the
anchor has at least one `power_in` pin on that net and every anchor `power_in` pin on
that net has a return pin name containing `GND` or `VSS` (case-insensitive).

Existing `GND` and `*_GND` return labels still qualify whenever they reach an anchor
`power_in` pin, regardless of the anchor pin name. Ambiguous or insufficient evidence
stays blocked:

- A label outside `GND`/`*_GND` reaching a non-return pin name (such as `V-`), mixed
  return and non-return anchor `power_in` pins on the same net, or a return-named
  non-`power_in` pin blocks with `the bypass needs a labelled ground net reaching an
  anchor power input`.
- A capacitor wired across two qualifying labelled return nets blocks with `the bypass
  needs one supply and one return net`.

The request and response schemas are unchanged. Read the returned `status` and
`blockers`: if a labelled bypass is blocked, correct the anchor library pin metadata,
explicit supply assignment, or saved sheet connectivity and preview again.
