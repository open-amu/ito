# Piece hashing

| Case | Before µs | After µs | Commit |
|---|---:|---:|---|
| macOS, v1, 4 MiB piece | 1,342 | 1,249 | `42109e3` |
| macOS, v2, 4 MiB piece | 1,347 | 1,252 | `42109e3` |
| Linux arm64, v2, 1 MiB piece | 2,657 | 356 | `8f3eda7` |

- `42109e3` reads the next MiB while the previous one is hashed, with two buffers of 1 MiB. Pieces of 1 MiB
  gain about 2%.
- `8f3eda7` hashes v2 leaves on Linux through RustCrypto, which uses the CPU's SHA-256 instructions. 4 MiB v2
  pieces are 8.2 times faster, hybrid pieces 2.85 times, v1 is unchanged. libtorrent's own
  software version was used before.
- macOS uses the system implementation. Linux x86-64 has the same code path but no measurement here.

Measured on 2026-12-24 on an Apple M5 Pro, Linux in an arm64 virtual machine. Code:
[hash_buffers.hpp](../../native/ito-lt-sys/cpp/disk/hash_buffers.hpp),
[leaf.rs](../../native/ito-lt-sys/src/leaf.rs).
