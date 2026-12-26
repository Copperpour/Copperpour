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

`route_specctra_dsn` finds the `copperpour_unrouted_NNNN` classes in the DSN and
puts them first in Freerouting's `autorouter.ignore_net_classes`, before any
classes the caller lists there: Freerouting joins a name that matches no class
with the names after it (KiCad's composite `A,B` classes), so a caller's name
listed before them could take one of them. It sends them as if the caller had
set them, so a Freerouting that does not apply the setting refuses the run. A
caller's `router_settings.autorouter` that is not an object, or an
`ignore_net_classes` that is not an array of names, is refused with
`invalid_argument` when the DSN has such classes.

Classes are read only from the DSN's `(network (class …))` declarations, with
keywords and class names in any case, as Freerouting reads them. Comments are
skipped as Freerouting skips them: `#` to the end of the line and `/* … */`
(not `/**` unless only `*`s follow up to the `/`), where a token starts, so
parentheses in a comment can't move a class out of `network`. A `#` or `/*`
inside a quoted string, inside a token, in the name after a keyword such as
`net`, or in the nets of a class or the pins of a net is part of a name, as in
Freerouting. So a net KiCad names `/*RST` can be left out of routing. A DSN
that names the prefix but does not parse is refused with `invalid_argument` on
`dsn_path`, as is one that is not UTF-8 and declares such a class, and one that
writes such a class anywhere else: commented out, in a string, outside
`network`, or in a list Copperpour does not know, where Freerouting may still
read it. A DSN path
that is not a regular file is not read and is refused as before. A finished
run's response names the classes in `ignored_net_classes`, empty when the DSN
has none. It doesn't list classes the caller ignores through `router_settings`,
and an error response doesn't carry the field.

KiCad's own DSN export keeps the user's net class names. A class that only starts
like an unrouted class, such as `copperpour_unrouted_signals`, is routed like any
other, and so is `copperpour_unrouted_0001,Default`, as KiCad writes a net class
that takes a value from Default. A name that goes on after the exact form with a
space, a quote or a parenthesis, such as `copperpour_unrouted_0001 x`, is refused
with `invalid_argument` on `dsn_path`. The exact form, the prefix and a number
from 1 up, padded with zeros to four digits, is reserved. When KiCad's DSN has a
class with such a name, `export_specctra_dsn` with `native_bridge_mode`
`require` returns `plan_blocked` with the class to rename, and `prefer` falls
back to the Rust writer, which does not use KiCad's class names. A DSN exported
from KiCad itself is not checked for this: `route_specctra_dsn` leaves that class
out of routing and names it in `ignored_net_classes`.

A Freerouting older than 2.6.0 skips ignored classes only in its routing passes:
its fanout and optimizer still put copper on those nets
([freerouting#952](https://github.com/freerouting/freerouting/issues/952)), and
it accepts the setting without complaint. `route_specctra_dsn` refuses a DSN
with left-out nets with `plan_blocked` on a release it knows is older, before a
job is created. A caller's ignored class with a name of the reserved form is
refused there too. The release comes from `serverInfo.version` in Freerouting's
`initialize` answer, else `serverVersion`. A release that does not name its
version is routed, and the import still refuses any copper on a left-out net. A
refusal before routing writes no Freerouting log, so the same call can be
repeated on a newer Freerouting.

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
a wire or via on one of those nets. The list must be exactly the nets whose
`class_name` is an unrouted class, so a manifest edited to drop, empty or swap
it is refused. A Copperpour release from before this change refuses a schema
11 manifest: export and import with the same release. A manifest of an earlier
schema still imports, but not with an `unrouted_nets` field, even an empty one.

The manifest is bound to the board revision, not to one export. Two exports of
the same unchanged board, one with nets left out and one without, have the same
source hash, so the unrestricted export's manifest with the selected export's
SES imports with no net left out. Import a session with the manifest written
beside its DSN.

Typical uses:

- **Copper pours already connect a net.** Freerouting sees a pour as its plane
  outline rather than its fill, so it can add tracks and vias KiCad's
  connectivity doesn't need. Leave the net out, for example
  `nets_not_to_route: ["GND"]`.
- **Re-routing a few nets.** Clear them with `delete_routing`, lock the rest
  with `set_routing_lock`, and export with `nets_to_route` naming them.
