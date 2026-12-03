### Settings prints the session URL only with `--no-browser` (patch release)

`copperpour settings` passes the session URL to the browser. Its standard output
no longer includes the URL, which contains the session token. Use
`copperpour settings --no-browser` when you need the URL for manual opening.
If the browser opener fails to start or exits unsuccessfully, the command exits
with a nonzero status and reports how to start a manual session. A foreground
opener can keep running while the settings page is in use and after the session ends.
