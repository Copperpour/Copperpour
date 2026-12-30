### `route_specctra_dsn` refuses unwritable SES folders before routing (patch release)

`route_specctra_dsn` now checks that the `ses_output_path` folder is writable before
starting Freerouting. Permission or read-only file system errors on an existing folder
return `invalid_argument` on `ses_output_path` rather than `handler_error` after
routing. The refusal now says `cannot write to SES output directory` instead of
`create SES output directory`; full-disk and other errors still return `handler_error`.
Choose a writable folder and call again. Arguments and successful responses are unchanged.
