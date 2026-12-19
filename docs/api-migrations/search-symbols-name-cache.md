### `search_symbols` keeps library symbol names between calls (patch release)

`search_symbols` used to read and scan every library in the searched tables on each
call. It now keeps each library's top-level symbol names between calls and reuses them
while the file's modified time and length are unchanged and that time was at least 2 s
older than the read. Results are the same, and a repeated search reads no library that
has not changed.

A library changed between calls, by Copperpour or another program, is read again on
the next search; one changed in the last 2 s is read on every search until it has
settled, so a same-length rewrite within a step of the file system's clock is found.
A file whose modified time is set back, or that becomes unreadable without a new time
or length, is still answered from the names read before. A library that cannot be read
or does not parse is skipped as before and tried again on the next call. Each search
drops the cached libraries its tables do not list.
