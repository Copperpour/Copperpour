### `route_specctra_dsn` tells a job in its fanout from one that is routing (patch release)

Issue #1852. `last_activity` and the progress messages of `route_specctra_dsn` read only
the lines Freerouting logs at the end of a routing pass and in the optimizer. Until the
first pass ended, `last_activity` was `null`, whether the job was still fanning out pins
or already routing. It now also takes these values:

- `fanout started, 2307 to fan out`
- `fanout pass 1: 354 fanned out, 8 not routed`
- `routing started`

Freerouting's fallback attempts log these lines again, so they can come after routing
passes; `unrouted_connections` then still holds the last count. A routing pass with
exactly one violation was skipped and is now read, as `pass 1: 9 unrouted, 1 violation`.

- While the log gives no activity, a progress message now gives the job's stage and pass.
  It looked for the pass before and never found it in Freerouting's answer. The stage is
  `ROUTING` in the fanout too; the pass is 0 until the first routing pass starts.
- At the overall timeout, when the log gave an activity but no unrouted count, `message`
  says that it showed no finished routing pass and quotes `last_activity`;
  `unrouted_connections` is still `null`.
- When no board was held at the overall timeout, the `plan_blocked` reason also gives the
  job as the last answered poll saw it, if there was one: its state, then its activity, or
  its stage and pass.

Callers that took a `null` `last_activity` to mean that no pass had ended should read
`unrouted_connections` instead.
