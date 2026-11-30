### `open_board` rechecks IPC when a previous editor closes (patch release)

During an unanswered board probe, `open_board` periodically checks whether
the endpoint still accepts NNG connections. Once a fresh connection is refused
because there is no listener, the old request can stop delaying launch. The tool
can then open the requested board if its KiCad lock is absent and the other
endpoints allow it. An inconclusive connection check leaves the probe pending.
Continue using `requested_open` to confirm that the exact board is ready.
