### The Specctra round trip can route a subset of nets (minor release)

`export_specctra_dsn` takes two new optional arguments, which can't be
combined:

- `nets_to_route` routes only the named nets;
- `nets_not_to_route` routes every net except the named ones.

A net left out stays in the DSN with its pins, planes and locked copper, in a
class of its own, `copperpour_unrouted_NNNN`, with the same rules as its rule
group's `copperpour_class_NNNN`. Its pins stay because without them a net's
locked tracks would be fragments, joined only through its pads, which the
router would reconnect. The response lists the nets in `unrouted_nets`. Each
named net must be on a pad, and at least one net must be left to route. Net
selection works with the Rust writer only: with `native_bridge_mode` `prefer`
or `require` it is refused.

`route_specctra_dsn` finds the `copperpour_unrouted_*` classes in the DSN and
adds them to Freerouting's `autorouter.ignore_net_classes`, after any classes
the caller lists there. It sends them as if the caller had set them, so a
Freerouting that does not apply the setting refuses the run. A caller's
`router_settings.autorouter` that is not an object, or an `ignore_net_classes`
that is not an array of names, is refused with `invalid_argument` when the DSN
has such classes, as is such a DSN that is not UTF-8 or does not parse. Classes
are read only from the DSN's `(network (class …))` declarations. A finished
run's response names them in `ignored_net_classes`, empty when the DSN has none.
It doesn't list classes the caller ignores through `router_settings`, and an
error response doesn't carry the field.

A Freerouting older than 2.6.0 skips ignored classes only in its routing
passes: its fanout and optimizer still put copper on those nets
([freerouting#952](https://github.com/freerouting/freerouting/issues/952)),
and it accepts the setting without complaint. `route_specctra_dsn` refuses a
DSN with left-out nets with `plan_blocked` on a release it knows is older,
before a job is created. A release that does not name its version is
routed, and the import still refuses any copper on a left-out net.

Freerouting still counts the open connections of the nets it ignores, so
`unrouted_connections` is the board's count, and `success` is `false` while
any connection is open, left-out nets included. When nets were left out and
the count is not zero, the message says it can include their connections.
As before this change, when Freerouting's log can't be read the count is
`null` and `success` can be `true` though completeness wasn't checked; the
message says so. Don't take `success` alone as proof the board is complete.

The reverse manifest moves to schema 11, which lists the nets as
`unrouted_nets` and names their class in each net's `class_name`.
`plan_specctra_ses_import` and `apply_specctra_ses` refuse a session that adds
a wire or via on one of those nets. A Copperpour release from before this
change refuses a schema 11 manifest: export and import with the same release.
A manifest of an earlier schema still imports.

Typical uses:

- **Copper pours already connect a net.** Freerouting sees a pour as its plane
  outline rather than its fill, so it can add tracks and vias KiCad's
  connectivity doesn't need. Leave the net out, for example
  `nets_not_to_route: ["GND"]`.
- **Re-routing a few nets.** Clear them with `delete_routing`, lock the rest
  with `set_routing_lock`, and export with `nets_to_route` naming them.
