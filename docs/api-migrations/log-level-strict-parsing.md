### `log_level` is now rejected as a whole and invalid `RUST_LOG` logs a notice (patch release)

In both the standalone MCP server and the embedded KiCad plugin, `log_level` in
`copperpour.toml` is now parsed strictly as a whole instead of through lossy directive
parsing (which called `eprintln!` and panicked when `stderr` was a broken pipe).
Previously, a partly invalid `log_level` such as `debug,foo=[` kept the valid `debug`
directive, and a wholly invalid value such as `foo=[` left errors only. Both now fall
back to `"info"` and write a non-panicking notice directly to `stderr` naming the
rejected value and its fallback.

`RUST_LOG` was already parsed strictly and still falls back to `log_level` when invalid,
but now emits the same filter-independent notice to `stderr` instead of falling back
silently. Fix any invalid directives in `log_level` or `RUST_LOG` to restore custom
filtering.
