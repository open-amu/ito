# Platform status

State: 2026-12-25. "Engine" means managed files, native bridge and driver together.

| Platform | Engine | System TLS for trackers | Key store |
|---|---|---|---|
| macOS arm64 | Tested | Tested | Tested in a process test |
| Linux arm64 | Tested in containers and a virtual machine | Tested | Secret Service, process test |
| Linux x86-64 | Tested in CI | Tested in CI | Secret Service, process test |
| Windows 11 x64 | Not built yet | Tested on one real machine | DPAPI, tested on one real machine |
| Android arm64 | Not accepted | Refusals tested on one phone, a trusted announce is not | Keystore, tested on one phone except reboot and backup |
| iOS | Not accepted | Simulator only | Simulator only |

Windows 11 x64, 2026-12-25, `97ce34b`: `python -X utf8 -B tools/check.py` with Rust
1.99.1 MSVC passed Clippy, 591 Rust tests including doctests, documentation and the
ignored-test check for domain, ports, engine, runtime and SQLite. This local result
excludes managed files, Windows-specific SQLite file guarantees and the driver.

## Open before a feature may be enabled

- **First listen prompt**, macOS and Linux firewalls: not observed with a signed release package.
- **Proxy together with an HTTPS tracker**, macOS, iOS and Android: the system certificate check may fetch
  revocation data or intermediates outside the proxy. Do not enable both together until this is ruled out.
- **Local peer discovery**, iOS and Android: needs permissions and a device test.
- **Android**: a device with 16 KiB pages and the final app package.
- **Exit survey of the embedding app**, all platforms: recovery after both processes died needs one, see
  [exit-needs-independent-proof](../decisions/exit-needs-independent-proof.md).
- **iOS key store**: behaviour while locked and after a forced restart needs a device.
- **Windows engine**: scope in [windows-scope](../decisions/windows-scope.md).

Commands: `./tools/check.sh platform TARGET [--exercise]`. For Android, `--exercise` creates an emulator and
runs only on a hosted CI runner. Code:
[platforms.py](../../tools/network/platforms.py).
