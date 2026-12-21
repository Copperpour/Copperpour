#!/bin/sh
# Copperpour server launcher for the dual-arch Linux PCM package (#1712; retains
# macOS dispatch for existing 3-OS installs).
#
# merge-pcm.py installs this as plugins/bin/copperpour, the documented path MCP
# clients point at on Linux (layout: docs/KICAD_INTEGRATION.md). It execs
# plugins/bin-<platform>/copperpour, so stdin, stdout, stderr, the arguments,
# the PID and the exit status are the server's own. It never writes to stdout,
# which carries MCP.

self=$0
hops=0
# Follow symlinks to this file, so a link on PATH still finds the package.
while [ -L "$self" ]; do
    hops=$((hops + 1))
    if [ "$hops" -gt 40 ]; then
        echo "copperpour: too many levels of symbolic links: $0" >&2
        exit 126
    fi
    link=$(readlink -- "$self") || exit 126
    case $link in
        /*) self=$link ;;
        *) self=$(dirname -- "$self")/$link ;;
    esac
done
plugins=$(CDPATH='' cd -P -- "$(dirname -- "$self")/.." && pwd) || exit 126

case $(uname -s) in
    Linux)
        case $(uname -m) in
            x86_64 | amd64) platform=linux-x86_64 ;;
            aarch64 | arm64) platform=linux-aarch64 ;;
            *)
                echo "copperpour: no server for Linux $(uname -m) in this package" >&2
                exit 126
                ;;
        esac
        ;;
    Darwin) platform=macos ;;
    *)
        echo "copperpour: no server for $(uname -s) in this package" >&2
        exit 126
        ;;
esac

exec "$plugins/bin-$platform/copperpour" "$@"
