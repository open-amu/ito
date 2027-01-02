# Run checks and build the native part

Run what your change needs while you work. The full `./tools/check.sh` has to pass locally before a
push (B1). The maintainer often runs it: ask, or run it yourself, and say in the PR who did.

## Smallest useful check

| You changed | Run |
|---|---|
| Domain, ports, engine or runtime | `cargo test -p <crate> --locked`, then the matching target in `tests/` |
| SQLite | `cargo test -p ito-sqlite --locked`, `python3 -B tools/migrations/check_migrations.py` |
| Contracts or fault tests | `cargo test --manifest-path tests/Cargo.toml --locked --test <target> <filter>` |
| Driver or bridge | `./tools/check.sh native`, add `--sanitizer address` for memory or lifetime changes |
| Network policy or sessions | also `./tools/check.sh network wan` (Linux with network namespaces) |
| Python tools or benchmarks | `python3 -B -m unittest discover -s <directory>` |
| Only `.agent/` or `docs/` | `python3 -B tools/documents/check_documents.py` |

`./tools/check.sh` covers style, documents, tool tests,
migrations, architecture, format, Clippy, tests and docs for both workspaces, but not the
native driver.

On Windows x64 use `python -X utf8 -B tools/check.py` with the pinned MSVC toolchain.
This runs the [default members](../../Cargo.toml) and [contracts](../../tests/Cargo.toml)
without the native driver. The full workspace check still needs Linux or macOS.
Do not count a cfg-disabled adapter as a tested backend.

For Windows directory durability run `python -X utf8 -B tools/check.py windows-volume NTFS DIRECTORY`
as an ordinary user in an existing writable local NTFS directory. The
[test](../../adapters/ito-winfs-sys/src/directory/tests.rs) creates a temporary subdirectory
and removes it before reporting success. Require an `ITO_DIRECTORY_FLUSH_OK NTFS` receipt.
The default CI run cannot supply this evidence.

For managed file cases use [windows-files](../../docs/platforms/windows.md#文件测试).
Keep the local and elevated CI groups separate. Run each external check only against a
dedicated fixture of the requested kind. Require one named receipt per test.
Compilation and an empty filtered run cannot establish coverage.

For [CI changes](../../.github/workflows/ci.yml), run `python3 -B -m unittest discover -s tools/native`
on Unix. The Bash planner fixture needs its temporary Git first on PATH.
Check each job and step against the [gate](../../tools/native/gate.py), including drafts,
manual runs and pushes to main. For MSVC also run `python3 -B tools/windows/test_native_cache.py`.
Record [hosted results](../evidence/parallel-ci.md) separately from local checks.

## Native prerequisites

CMake 3.20 or newer, Python 3.11, a C++17 compiler, and the Rust toolchain from
[rust-toolchain.toml](../../rust-toolchain.toml). Fetch everything once while online:

```sh
rustup toolchain install
cargo fetch --locked
cargo fetch --locked --manifest-path tests/Cargo.toml
python3 -B tools/native/fetch.py
python3 -B tools/native/verify.py
```

After that the native build works offline. It refuses changed sources, extra libtorrent copies
and unexpected build flags.

The [address sanitizer](../../native/ito-lt-sys/build.rs) requires Linux GCC or Windows MSVC.
In a Linux container, check the filesystem holding the test directories with `stat -f -c %T`.
If the default is OverlayFS, set `TMPDIR` to a private writable directory on a
[supported volume](../../adapters/ito-volume-sys/src/linux.rs) before running the suite.
Otherwise managed tests fail at root registration before the driver can run.

For Windows use an x64 VS developer shell with Ninja and the x64 AddressSanitizer
component. Use the active Python for fetch and verification. Set `PYTHON3` to its
absolute path when calling Cargo directly. The [Windows instructions](../../docs/platforms/windows.md#原生桥)
cover both commands. Run `python -X utf8 -B tools/check.py native --release`, then
repeat with `--sanitizer address`. Keep loopback tests serial on Windows because
the peers need matching TCP and UDP ports. Keep the map beside each executable.
If a seed reports 10013, compare both protocols' excluded ranges with its
reported port. Leave system reservations intact.

To reproduce one Windows job, append `--windows-suite workspace` or
`--windows-suite contracts` to `native --release` or `native --release --sanitizer address`.
Each builds and audits its own inputs. Only the plain Release workspace job also invokes
[both file groups](../../docs/platforms/windows.md#文件测试) separately. Omit the selector
to check [both suites](../evidence/parallel-ci.md#windows-workloads) locally in either mode.

## Common traps

- Sanitizer builds and normal builds use separate directories. Do not mix their artifacts.
- `cargo build` without the `native` feature compiles the driver crates without libtorrent.
- `cargo clean` deletes everything under the build directory, including raw measurement data.
- Two native builds or a build and a benchmark at the same time distort each other's results.
