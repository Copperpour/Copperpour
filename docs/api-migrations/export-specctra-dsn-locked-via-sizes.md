### `export_specctra_dsn` exports locked vias of any size (patch release)

`export_specctra_dsn`'s Rust writer refused a board with a locked via whose diameter or
drill differs from its net class's via, with "locked via on net '<net>' is
<diameter>:<drill> um, but its effective via rule is <diameter>:<drill> um", so a net
whose locked vias come in two sizes could not be exported with any class setting. It now
writes such a via as fixed wiring on a padstack of its own size, one per diameter and
drill (`copperpour_locked_via_0001`, ...), as KiCad's own Specctra exporter registers a
padstack per via size. The structure's via list, each class's `use_via` and the routing
manifest keep the classes' vias alone, so Freerouting places new vias at their class's
size, and `plan_specctra_ses_import` and `apply_specctra_ses` read its session as before,
since Freerouting leaves fixed vias out of the session. No call changes. A locked via on
a net the DSN does not route is still refused.

When `native_bridge_mode` `"prefer"` or `"require"` adopts KiCad's DSN, nothing changes:
KiCad lists such a via's padstack among the structure's vias, Freerouting writes it to the
session's `library_out`, and the import refuses it as an unknown via padstack. Export such
a board with `"disable"`.
