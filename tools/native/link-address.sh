#!/bin/sh
# Rust may emit libc before the native dependency that requests ASan.
# Retain the runtime as the first DSO only for instrumented Linux targets.
set -eu
for argument do
    if [ "$argument" = "-lasan" ]; then
        exec gcc -Wl,--push-state,--no-as-needed -lasan -Wl,--pop-state "$@"
    fi
done
exec gcc "$@"
