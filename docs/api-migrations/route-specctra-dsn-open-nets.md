### `route_specctra_dsn` lists open nets on overall timeout (minor release)

When `route_specctra_dsn` returns `final_state` `OVERALL_TIMEOUT`, the new `open_nets`
object lists nets still open in the partial SES. `count` is the full total, and `nets`
holds up to `limit` names (new optional argument, default 200, 0 for counts only).
Copperpour computes the list directly from the DSN and the SES.

`open_nets.undecided` reports nets the two files cannot settle, each with a `reason`.
Nets joined only through copper zones go here because neither file stores zone fills.
Import the SES, refill zones, and run DRC to check them. Nets in classes skipped by
`export_specctra_dsn` or `router_settings.autorouter.ignore_net_classes` appear in
neither list. If the two files cannot be compared, `count` is null and `reason` says why.

To finish routing, apply the SES, lock its copper with `set_routing_lock`, and export
again with the listed nets in `nets_to_route`. Set `limit` high enough beforehand (the
board's net count always is), because a truncated list leaves nets out of the next export.
When `truncated` is true, treat `nets` as incomplete. Other responses are unchanged.
