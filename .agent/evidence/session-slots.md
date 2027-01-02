# Download admission and native role isolation

2026-12-31, changes for `f881ca01` based on `a96625eb`.
The [decision](../decisions/session-slots.md) covers capacity only.

## Failures before the change

- Registering eight writers, retiring the first and returning its old epoch
  twice after replacement first failed to compile with E0599 on
  `Session::MAX_DOWNLOADS`.
- The native session test reported "stats reused a generation reserved
  for the fourth role". A missing MSVC dependency for the limit was
  accepted even when the bridge header was present.
- A trial at seven failed with `invalid control evidence`. After updating
  the parser, real operations still failed at the pause check. Four lanes
  of unequal size had advanced their endpoints independently. Operation
  14 should pause the first task again.

## After the change

macOS arm64 debug. All 36 process lock tests passed, including process
termination, an old epoch after replacement, a refused shutdown and clean
reopen. Eight managed tests covered announcement exhaustion, cancellation,
a full native table, recovery and simultaneous retirement. Five native
Rust tests covered admission, reservation and slots.

The [session contract](../../native/ito-lt-sys/tests/native/session/slots.hpp)
passed ten consecutive trials. Eight simultaneous torrent owners and one
seeding owner used stand-ins. Both other roles were full. No cross-role
call, copied cancellation after revocation or repeated close was accepted.
A blocked join kept the only place until return. C11 read the limit from
the public header. All 43 build, linkage and input selection checks and
nine control report tests passed. The host simulated the Ninja dependency
list. It did not run MSVC.

Isolated Linux arm64 Btrfs, optimized build, Rust 1.99.1 and Python 3.11.16.
Set `NETWORK_CONTROL` to the compiled `network_control` benchmark executable.
From the repository root run [the checker](../../bench/network/control/check.py)
with `python -B bench/network/control/check.py --binary "$NETWORK_CONTROL" --mode real --smoke`.
First vary only the client at seven with the original native ceiling. Then run the complete
change at eight and again after setting only the [limit](../../limits/bt_session_slots.inc)
to seven in a disposable checkout. All three observed exactly as many
active writers as requested, 200 acceptances, 400 events, no refusals
and no timeouts. No long-run latency or seeding throughput claim.
