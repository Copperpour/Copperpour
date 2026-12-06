### `route_specctra_dsn` refuses bad paths and a missing engine by kind (minor release)

`route_specctra_dsn` used to return a generic `handler_error` for these refusals, which
all happen before Freerouting starts and write nothing:

- `dsn_path` does not exist: `file_not_found`.
- `dsn_path` is not a `.dsn` file, or `ses_output_path` lacks the `.ses` extension:
  `invalid_argument` on that field.
- `ses_output_path`, or the Freerouting diagnostics log beside it, already exists, for
  example from an earlier run: `conflict` with the existing file in `error.paths`.
  Choose a new SES path, or move the old files away.
- No Freerouting JAR was found and `jar_path` was not given: `plan_blocked` with
  `error.operation` `route_specctra_dsn`. Install Freerouting or pass `jar_path`;
  `check_freerouting` lists every location searched.

The messages are unchanged, except that a refused path now ends with
`Nothing was routed.` Failures after Freerouting starts keep `handler_error`.
