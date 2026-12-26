## Summary

<!--
The definition of done is CONTRIBUTING.md's pull request checklist:
https://github.com/Copperpour/Copperpour/blob/main/CONTRIBUTING.md#pull-request-checklist
What user-visible problem does this solve? Keep the scope to one reviewable outcome.
Use "Part of #N" for a partial PR. Use "Closes #N" only for the terminal PR that
satisfies every current acceptance criterion. Keep it on a line of its own: a
prose "Issue: #N" line does not link the issue, and the PR shape check fails.
A mechanical change says "No issue: <reason>" instead.
-->

Closes # (or Part of #)

## Approach

<!-- Explain the root cause, design, and important alternatives or trade-offs. -->

### Architectural fit

<!--
Does this change extend an existing KiCad capability or shared Copperpour module?
If it introduces a workaround or duplicates behavior, explain why and when it
can be retired. Keep the answer short; documentation-only changes may say N/A.
This is a design review signal, not a requirement to migrate unrelated legacy behavior.
For scope expansion, identify the smallest fix and explicit exclusions under
GOVERNANCE.md#proportionate-scope-review; a short answer is sufficient.
-->

## Branch and dependencies

<!--
Base branch:
Depends on:
Series order, if any:
Unique commits/acceptance criteria owned by this PR:
Next PR to promote after this one, if any:

Follow docs/BRANCH_AND_PULL_REQUEST_WORKFLOW.md. Do not open a cumulative PR
against main that repeats unmerged prerequisite commits.
-->

## Compatibility and safety

<!--
List public API/config/schema changes and their migration path, and add a
note in docs/api-migrations/ for each.
For file or IPC mutations, explain target validation, atomicity/rollback, and failure behavior.
Write "No public compatibility impact" when applicable.
When tool code changes but no caller can see it, keep the line below with a
reason; otherwise delete it and add the note.
-->

API migration: none — <reason>

## Validation

### Changed tool behavior

<!-- Complete for affected tool behavior using docs/RELIABILITY_CONTRACT.md.
Keep answers short. Remove this table for documentation-only/mechanical changes;
mark individual inapplicable rows with a reason. Do not invent runtime evidence.
For new or changed failure paths, cite the test and result under
"Invalid/unsupported inputs and structured errors": served for a failure the
handler returns as `Err`, or from a handler that overrides report capture.
Include the stable kind and diagnostic, and the isolated report-store check for
an expected refusal dispatch classifies. When
unexpected-failure classification changes, cite a test that verifies an
unexpected failure is still captured. Record any affected partial or
uncertain outcome evidence in the mutation/recovery rows.
-->

| Behavior | Contract and evidence for this change |
|---|---|
| Accepted inputs and declared defaults | |
| Invalid/unsupported inputs and structured errors | |
| Target, data source and prerequisite state | |
| Observed changes and preserved unrelated objects | |
| Failure before/after mutation, including applied work | |
| Recovery from partial/uncertain results without repeating applied work | |

<!-- Paste the exact commands and results. Note environment-dependent checks not run and why. -->

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo test --workspace --locked --lib --tests` (what CI runs)
- [ ] `cargo test --workspace --locked --doc`
- [ ] `cargo clippy --workspace --locked --all-targets -- -D warnings`
- [ ] Relevant viewer, plugin, packaging, and real-KiCad checks

## Review checklist

- [ ] The diff is focused and contains no generated output, personal data, or unrelated cleanup.
- [ ] The branch includes current `upstream/main`, has no merge conflicts, and CI passed on this exact head.
- [ ] For a fork PR, maintainer edits are enabled, or the author accepts
  responsibility for the final current-main refresh.
- [ ] The branch was based on latest `upstream/main`, not a release tag (unless this is an approved backport).
- [ ] The PR shows only its unique commits and diff; dependencies and series position are explicit.
- [ ] Every review conversation is resolved; any post-review push or base refresh
  has been reviewed on the new exact head. An unchanged unique diff may use a
  focused refresh review; changed behavior received substantive re-review.
- [ ] New names follow `docs/NAMING_CONVENTIONS.md`; public renames include compatibility handling.
- [ ] Each changed behavior and each new refusal has a test ([Tests and fixtures](https://github.com/Copperpour/Copperpour/blob/main/CONTRIBUTING.md#tests-and-fixtures)).
- [ ] New or changed failure paths include the evidence required by the
  [failure reporting contract](https://github.com/Copperpour/Copperpour/blob/main/docs/RELIABILITY_CONTRACT.md#failure-classification-and-reporting).
- [ ] File mutations are atomic and preserve unrelated content.
- [ ] IPC mutations verify the requested board; atomic/partial behavior and safe recovery are explicit under the reliability contract.
- [ ] If tools were added/removed: `tool-directory.md` entries updated; tool counts left for the release (CONTRIBUTING.md).

## Maintainer merge state

<!-- Maintainers complete this section. -->

- [ ] A maintainer approved this exact head SHA, or a maintainer authored the PR.
- [ ] All required checks and review conversations satisfy the `main` ruleset.
- [ ] The PR has the other maintainer's review when CODEOWNERS gives them the decision.
- [ ] It will be merged with `gh pr merge N --squash` (or `--merge`), and the issues it closes are identified.
