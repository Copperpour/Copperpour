### `route_specctra_dsn` runs beside another Freerouting and types three errors (patch release)

Copperpour started every Freerouting on ports 37864 and 37964. With another one
running, `route_specctra_dsn` failed with `handler_error`, or its job ran in the other
process and was lost when that one ended, and `check_freerouting` reported the bridge
as unavailable. Each launch now picks two loopback ports that are free at that
moment. They are not reserved: a program that takes one before Freerouting does still
fails the launch. A firewall rule or script that relied on the fixed ports no longer
matches.

Three failures no longer return `handler_error`:

- A DSN file that cannot be read for lack of permission returns `file_not_found`.
- A `ses_output_path` whose folder cannot be created (permission, read-only file system,
  or a file in its place) returns `invalid_argument` on `ses_output_path`.
- A job that Freerouting ends as `TIMED_OUT`, as when it reaches `job_timeout_seconds`,
  returns `plan_blocked`. Raise the limit and retry with a new `ses_output_path`.

Freerouting's own startup failures and failed jobs still return `handler_error`.
