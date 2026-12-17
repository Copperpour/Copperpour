### `plan_specctra_ses_import` and `apply_specctra_ses` type manifest, session and stale-board refusals (patch release)

`plan_specctra_ses_import` and `apply_specctra_ses` returned a generic `handler_error`,
captured as an issue report when issue reporting was on, when they refused the reverse
manifest, the session or the board they were given (#1621). These are now typed refusals,
and nothing is applied:

- A manifest that is malformed or that the import cannot use (an unsupported schema, a
  padstack named twice, recorded custom rules, pins that do not match the board it was
  exported from) returns `malformed_file` with the manifest as `path`.
- A session that does not parse or does not fit its manifest (a moved component, an
  unknown net, a route through a keep-out) returns `malformed_file` with the session as
  `path`.
- A manifest the live board or its project no longer matches (another revision or board,
  changed locked routing or zones, a changed or missing custom rules file) returns
  `stale_target` with the board as `target`.

Each `reason` is the refusal's text as before, and each message is "Specctra SES import
refused: " and that text. A live board whose text does not parse, or one that changes
during the call, still returns `handler_error`. Successful responses are unchanged.
