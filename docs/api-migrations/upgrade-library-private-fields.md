### `upgrade_library` compares a symbol's private fields (patch release)

A library symbol's private field, written `(property private "NAME" "VALUE" …)` as in
KiCad's stock `Device:Crystal_GND24`, was compared as a field named `private` whose text
was the field's name. An upgrade that changed a private field's text, or lost any private
field but the last, could therefore pass the check and be applied. `upgrade_library` now
compares each private field under its own name and text, and compares which fields are
private. A difference in either is reported like any other content difference and refuses
the apply as `plan_blocked`. No argument or response key changes.
