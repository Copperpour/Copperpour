### `pending_reports` notices move from `initialize` to tool results and track resolved IDs (patch release)

Pending crash and error reports from previous sessions are no longer embedded in static
MCP `initialize` instructions, where they could outlive the report across conversations
on a long-lived connection. Instead:

- When `issue_reporting.automatic = true` (and `enabled = true`, `capture = true`),
  reports already on disk are sent automatically on `initialize` (and on tool dispatch)
  rather than prompting the user.
- Otherwise, pending reports are read live from disk and attached as `pending_reports` to
  the first non-issue-reporting tool result in the session (at most once per session).
- The pending-report store keeps a bounded, 30-day history (`.resolved.json`, `0600` on
  Unix, up to 100 entries) of recently sent (with Sentry `event_id`) and discarded IDs.
- `report_issue` and `discard_pending_reports` now include `already_sent` (entries with
  `pending_id` and `event_id`) and `already_discarded` (ID list) in their JSON responses.
  Calling `report_issue(pending_ids: [...])` with previously sent or discarded IDs now
  returns success with those fields instead of `invalid_argument`, while still returning
  `invalid_argument` when none of the requested IDs exist or appear in resolved history.
