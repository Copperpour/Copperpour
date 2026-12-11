### Concurrent live PCB IPC calls serialize commit windows per endpoint (patch release)

Over Streamable HTTP or mixed stdio+HTTP transports, concurrent tool calls against the
same KiCad PCB IPC endpoint previously shared the server's `copperpour-<pid>` client
name with no coordination. Overlapping a commit-based PCB mutation (including
`update_pcb_from_schematic`, `set_via_positions`, `transform_pcb_items`,
`apply_specctra_ses`, `set_routing_lock`, and all other live-IPC commit tools) with
another IPC call could stage writes into the first call's open commit, fail
`BeginCommit` with KiCad's "commit already in progress" error, or read half-staged
commit state.

Copperpour now serializes commit windows per normalized KiCad IPC endpoint within the
server process: while a commit window is open (from pre-commit snapshot or commit begin
through publish, drop, or late-reply recovery), other commits and outside-commit
requests on that same endpoint wait. Bounded probe, layer-name, or standalone save
requests whose deadline expires while waiting for an active commit fail before sending
(never as `mutation_outcome_uncertain` or `editor_unavailable`; `run_drc` with
`refill_zones=true` remains `mutation_outcome_uncertain` if a refill was already sent).

No argument or response schema changes are required. Callers should still await
state-changing calls before dependent reads or applies: a second revision-bound apply
planned before an overlapping commit landed will wait for the first commit to finish and
then refuse with `stale_target`, prompting a fresh dry run.
