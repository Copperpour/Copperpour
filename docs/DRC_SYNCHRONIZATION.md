# DRC source synchronization ([#58](https://github.com/Copperpour/Copperpour/issues/58))

Both DRC tools share `tools::drc` for source selection, execution ordering,
provenance and coverage. `run_drc` adds per-rule counts and a rule filter.
`cli::run_drc` owns KiCad report parsing, parity and UUID ownership enrichment.

```json
{"board":"/absolute/path/clock.kicad_pcb","sync_live_board":true,"refill_zones":true}
```

Finish placement/routing/deletion calls before this request. Do not launch more
mutations or saves concurrently: this is a synchronization barrier, not an
editor-wide transaction/lock. The same exact-target IPC binding is reobserved
before each operation; another open board is never substituted.

| Case | Behavior / evidence |
|---|---|
| Options omitted | Saved-file CLI DRC; no IPC/save; synchronization and refill false. |
| `refill_zones` only | CLI fills for analysis; `zone_refill_source: kicad_cli`; live state is not saved. |
| `sync_live_board` | Exact target -> save -> native snapshot/persisted comparison -> CLI -> saved-source stability check. |
| Both options | Exact target -> refill -> read-only readiness barrier -> save -> verification -> CLI. One refill and one save, no mutation retries. |
| `live_board` | Exact target -> KiCad 11's DRC on the open board; no save, refill or CLI. See below. |
| Wrong/ambiguous/stale target before mutation | Existing structured target error; no other document touched and no CLI invocation. |
| Unavailable/rejected initial IPC observation | `editor_unavailable`; no mutation and no CLI invocation. |
| Failed refill/save or unprovable persistence | `mutation_outcome_uncertain`; stop before CLI; inspect/reconcile editor and file before retry. |
| CLI failure after save or source changed during synchronized DRC | No accepted DRC result; structured uncertainty with recovery instructions. Already applied work is not replayed. |
| Source changed during saved-file DRC | `conflict`; no accepted DRC result or published report. Retry when the saved board is stable. |
| Wrong-typed/unknown options | Served schema validation rejects before the handler; no write. |
| Optional report output | The destination cannot replace the board, its project, custom rules, or a schematic sheet, or create parents at their paths. It is checked before the folder is created and again before replacement. A folder that cannot take a file returns `invalid_argument` before any refill, save, or DRC starts. Reports publish by atomic sibling-file replacement with readback. On a later error, `report_publication` distinguishes refusal from unverified publication; the DRC source receipt survives. |
| Standalone refill | Exact target -> refill -> readiness; success does not mean saved. Failure is an MCP error, not a success containing `success:false`. |

KiCad explicitly acknowledges `RefillZones` immediately and returns `AS_BUSY`
to subsequent requests while filling. Only that typed status is retried (read
requests, never refill/save). The readiness polling budget is 60 seconds, with
50 ms between busy responses; a pending transport receive retains the client's
existing 30-second per-request timeout. Other errors fail immediately. The error
says which it was: KiCad was still busy when the limit ran out, or the probe's
own error.

Native snapshot comparison uses parsed S-expressions, not byte formatting or
requested values echoed as proof. Only direct footprint `version`, `generator`
and `generator_version` metadata are normalized: KiCad's IPC serializer includes
standalone-footprint metadata which the saved board omits. Board version and all
geometry, connectivity, model and UUID fields remain checked.

Both modes compare the PCB's saved bytes before and after the CLI check.
`sources` identifies the saved board and `kicad_cli` analysis, and
`source_evidence.board_sha256` identifies the stable PCB bytes in the tool
summary and optional report. The digest covers the PCB. When parity was checked,
`source_evidence.schematic` identifies its separate saved root. The CLI always
reads from disk; changes outside the verified
save are excluded even when `sync_live_board` succeeds. This comparison
detects changed final bytes and cannot prove that a concurrent rewrite did not
restore the original bytes. Finish other edits before running DRC.
See [KiCad integration](KICAD_INTEGRATION.md#board-state-source-contract) for
the shared provenance vocabulary.

`outcome` counts the three reported categories plus report publication when
requested. `partial` identifies missing categories, skipped creepage, unavailable
ownership enrichment, a malformed `ignored_checks` list, or failed report
publication. Ownership and the ignored-checks list do not change the category counts.
`complete` means the configured check completed, regardless of how many
violations it found. Checks disabled by the project's rules are not run; see
`ignored_checks`. `failed` means no DRC result was accepted and no live change
is in doubt. `uncertain` means live work may have occurred and
the caller must inspect the board before retrying. `zone_refill_requested`
records a request KiCad accepted before synchronization failed; it is not
a verified fill. When save verification
succeeded before the failure, `last_verified_save` identifies that snapshot
and whether live refill completed. If the saved file still matches, the caller
can run a new saved-file DRC against the current project files without repeating
the live steps. A matching PCB digest does not pin the rules or schematic to
their earlier contents.

## Checking the open board without saving

With `live_board: true`, KiCad 11 checks the board it has open, unsaved changes
included (`StartDrcTask`, #1896). Nothing is saved, and `sources` names `ipc`.
KiCad 10 has no such command and gives `unsupported_capability`.

- As after a run from its DRC dialog, the editor shows the markers of this run in
  place of the earlier ones.
- Zone fills are checked as they are. Call `refill_zones` first after moving copper.
- Schematic parity is not run and stays `null`, so `outcome` is `partial`. For it, the
  editor fetches a netlist from the Schematic Editor and can stop at a dialog.
- KiCad reads custom rules from the saved `.kicad_dru`; the other rules are the open
  board's.
- A finding's `pos` is that of its marker. KiCad's API gives each item as a UUID only, so
  its `description` is Copperpour's, from the open board, and its `pos` is `null`.
- Findings of a custom rule of severity `ignore` are left out, as kicad-cli does.
- A board that differs before and after the DRC gives `conflict` and no result.
- `sync_live_board`, `refill_zones` and `skip_creepage` belong to the kicad-cli check and
  are refused with `invalid_argument`.

## Bounded responses and complete reports

Both DRC tools display at most `limit` severity-filtered violations (default 50;
0 for counts only). `shown` equals the returned list length; `truncated` means
`filtered_count` exceeds `shown`. Filtering and bounding include every reported
category, in the existing order: design-rule violations, unconnected items, then
schematic parity. Existing totals and `run_drc` error/warning counts are computed
before bounding. Missing categories remain `null` and appear in
`categories_not_reported`. A present malformed findings category fails the check,
even when that category could have been omitted. This keeps other DRC consumers
from accepting a partial list as a clean check.

The optional `output` report includes every reported category and severity,
regardless of `limit` or `severity`. Bounding does not reduce the checks KiCad runs
or alter synchronization, refill, report publication, or source evidence. Raise
`limit` for a larger sample or inspect the full report; there is no pagination.
This limits row counts, not bytes or nested violation items.

KiCad 10.0.6 and later keep at most 499 violations of `clearance` and of
`unconnected_items` in a DRC run, and 199 of any other rule; before 10.0.6 a
run can record more. `rules_at_kicad_limit` names each rule whose count
in the report reached its limit, with that count, which is then a floor, as is
every total that includes it. It counts every reported category and severity,
whatever `severity`, `rules` and `limit` select. KiCad spends the limit on
excluded violations too, which its report leaves out by default, so a rule
with exclusions can stop below its limit without being named.

## Rule summaries and selection

`run_drc` adds `by_rule`, an object keyed by the exact rule names in the complete
filtered result. Each value has `errors` and `warnings`, counted before `limit`
is applied, even with `limit: 0`. The buckets count those two severities, matching
the global error/warning counters. With `severity: "info"`, informational rows
still contribute to `filtered_count` and the displayed list; a rule with only
informational rows appears with zero errors and zero warnings.

The optional `rules` array selects exact, case-sensitive rule names for the
response. Omit it for all rules; an empty array selects none. Duplicate names
are coalesced. `rules_filter` reports the sorted, distinct effective selection,
or `null` when all rules are included. Unknown names produce no matching rows.
`filtered_count`, `errors`, `warnings`, `by_rule`, `shown`, `truncated`, and
`violations` all describe the set after both severity and rule selection.

The category counts and `total_violations` still count the whole report, a
floor where `rules_at_kicad_limit` names a rule, and `output` still contains
every reported category and severity. Rule selection changes presentation
only: KiCad still runs the complete configured DRC ruleset.
Use a rule name returned in `by_rule` to inspect a less common rule without the
response's display limit being spent on another rule's repeated findings.

## Evidence

Core's `tools::drc_host_tests` use the served `tools/call` dispatch, the shared
lifecycle-owned NNG mock, native KiCad fixtures, and a CLI stand-in which copies
the input it actually sees. They cover both DRC surfaces, exact two-board
binding, busy completion, failed save, unproven persistence, file-only control,
standalone refill and a readiness deadline without replay.

The ignored live regression requires a **disposable copy**, already open in
KiCad, with a named net. For each tool, it saves a new via, deletes it without
saving, and adds a new unfilled zone. Saved-only DRC still reports that via's
UUID. Synchronized DRC omits it and persists copper fill on the exact new
zone. The fixture needs a line-based board outline and named-net
copper inside that outline. Set `COPPERPOUR_LIVE_KICAD_BOARD`, `KICAD_API_SOCKET`,
and `COPPERPOUR_TEST_KICAD_CLI`, then run:

```text
cargo test -p copperpour-core --locked --lib live_drc_drops_deleted_via_uuid_after_refill_and_save -- --ignored --nocapture --test-threads=1
```

Never point that test at a tracked fixture or working project. Tests do not own
the GUI; the operator must close the disposable KiCad instance afterwards.

Historical evidence: the Windows KiCad 10.0.6 run used the disposable native J1
ownership fixture and one stale deletion. The second synchronized call inherited
the first call's save; that run does not cover the independent trials above.
