### Incomplete packages and JLCPCB upload failures return structured errors (minor release)

These error results now carry `message` and `error` beside their existing
fields. Every existing field keeps its name and meaning.

- `export_manufacturing_package` returns `handler_error` for an incomplete
  package. Any package files that were written stay in `output_dir`, and
  `complete: false`, `files`, `warnings` and `next_steps` still describe them.
  Resolve every warning and export again.
- `generate_jlcpcb_order_link` returns `handler_error` when the upload request
  failed before anything was sent (`uploaded: false`,
  `upload_outcome: "not_sent"`). Correct the failure and retry.
- `generate_jlcpcb_order_link` returns `mutation_outcome_uncertain` when the
  order endpoint received the files, or may have, but returned no usable quote
  link. This covers an HTTP error status, a lost or unreadable response, and an
  answer without a valid JLCPCB link. Whether EasyEDA stored the files is
  unverified. `uploaded` and `upload_outcome` still say whether the files were
  sent. `error.operation` is `generate_jlcpcb_order_link`, and `error.path` is
  the attempted upload URL, which contains `order_id`. A missing link now also
  includes `recovery` text. Do not retry automatically: EasyEDA may already
  hold the files. Keep `order_id` and inspect the earlier upload first.

Both kinds remain reportable when issue-report capture is on. Repeats of one
kind of upload failure add to one pending report's count, whatever the
transport, operating system or EasyEDA text in `reason`. A lost response, an
unreadable response body, a 4xx status, a 5xx status, another non-success
status, and an answer without a usable link each keep their own report.
