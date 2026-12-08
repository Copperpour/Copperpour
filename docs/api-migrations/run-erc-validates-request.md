### `run_erc` refuses unknown severities and missing output directories (patch release)

Use the lowercase `severity` values `error`, `warning`, or `info`. Omit the
argument to use `warning`. Unknown strings now return `invalid_argument` instead
of being treated like `info`.

If you provide `output`, create its parent directory before calling `run_erc`.
A missing parent returns `file_not_found`, and a parent that is a file returns
`invalid_argument`. None of these refusals starts `kicad-cli`.
