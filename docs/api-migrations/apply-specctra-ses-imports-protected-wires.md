### `plan_specctra_ses_import` and `apply_specctra_ses` import a wire Freerouting marks `protect` (patch release)

`plan_specctra_ses_import` and `apply_specctra_ses` refused a session in which a
wire carried `(type protect)`, with "unsupported SES field 'type' inside 'wire'",
though they took the same mark on a via (#1579). Freerouting 2.6 writes it on the
exit stubs it places at fine-pitch pins until it releases them after the
optimizer, on stubs it keeps because releasing them would open a connection, and
on the BGA escapes it commits, which it does not release. Such a wire now imports
as ordinary, unlocked copper, as the via does and as KiCad's own SES import does.
A session refused for such a wire now imports; no call changes. A stub Freerouting
never connected imports as a dangling track, which KiCad's DRC reports. Any other
wire or via type is refused, and the refusal now names the net and the type.
