### `audit_manufacturing` measures a board against your own fab's limits with `profile_path` (minor release)

`audit_manufacturing` takes an optional `profile_path`, a TOML or JSON file of a fab's
limits ([format](../FAB_PROFILES.md)), in place of `profile` and `fab_house`. A mistake in
the file is refused as `malformed_file` with the key it is about.

An answer with a profile, `jlcpcb_2layer` included, has two additions:

- `profile.not_measured` lists each limit the board was not compared with, and why. For
  `jlcpcb_2layer` these are `clearance`, `drill_diameter` and `annular_width`, which the
  profile never held; `track_width` when the project's rule could not be read; and the
  limits of a check whose `status` is `unavailable`.
- `summary` names the limits the profile does not hold.

With `jlcpcb_2layer`, which findings are made, their limits and `complete` are unchanged.
Some texts are reworded: the `issue` of a `solder_mask_bridge` finding no longer calls the
figure a pad spacing (the check's `limit_source` does), the `recommendation` for
overlapping non-plated holes and the `limit_source` of `hole_overlap` no longer speak of
JLCPCB's page, and `limit_applies_to` for a mask colour without a figure speaks of the
profile. The refusal of `solder_mask_color` without a profile names `profile_path`. Match
findings by `check`, not by these texts.
