### `import_jlcpcb_part` returns structured preflight errors (minor release)

Decode the MCP error text as JSON and match `error.kind`. Read `message` for the
diagnostic.

- `invalid_argument` identifies `project_dir` if neither the request nor server
  config supplies it, or `lcsc_id` if the part number is blank after trimming.
- `file_not_found` includes `path` and `absolute_path` if the project directory
  cannot be found at the supplied or configured path.
- `plan_blocked` includes `operation: "import_jlcpcb_part"` and `reasons` when the
  part cannot be fetched or its EasyEDA bundle yields no symbol pins or footprint
  pads. A failed download creates no cache entry. Check the part ID or retry when
  EasyEDA is reachable.

The importer reuses a cached EasyEDA bundle even if it yielded no pins or pads.
To fetch corrected data, delete only the affected part's cache file before
retrying. The path is `cache/easyeda/<lcsc_id>.json` under the server user's
Copperpour data directory (`~/.copperpour` on Linux and macOS or
`%APPDATA%\copperpour` on Windows). Use the trimmed part ID in the filename.

These refusals occur before project files are changed.
