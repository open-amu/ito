#!/bin/sh
# Resolve the actual wrapper even when invoked through a chain of symlinks.
set -eu
entry=$(python3 -I -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().with_suffix(".py"))' "$0")
exec python3 -B "$entry" "$@"
