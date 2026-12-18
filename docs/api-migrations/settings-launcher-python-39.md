### `settings_launcher.py` defers type annotations for KiCad's Python 3.9 (patch release)

The KiCad PCM plugin action **Copperpour Settings** (`plugin/settings_launcher.py`)
previously evaluated the `list[str] | None` annotation on `main` at import time. On
macOS, KiCad 10 bundles Python 3.9, which lacks PEP 604 runtime union syntax and exited
with `TypeError: unsupported operand type(s) for |: 'types.GenericAlias' and 'NoneType'`.

`plugin/settings_launcher.py` now enables `from __future__ import annotations` so the
launcher starts cleanly on Python 3.9 as well as newer Python releases. Users on affected
installations can upgrade the PCM package; no configuration changes are required.
