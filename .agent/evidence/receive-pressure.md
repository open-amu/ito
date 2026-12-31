# Receive pressure

2026-12-30, macOS arm64, local CMake targets in the native debug
workspace. The C++ build uses optimization and disables upstream asserts.
These are correctness checks. The [one-worker decision](../decisions/one-disk-worker.md)
and the [disk budget](../../native/ito-lt-sys/cpp/disk/budget.hpp) remain in force.

## Failures

At `23eec2e5` the pinned compile command for the torrent contract with
only the candidate connection count set to 100 failed at the burst
assertion, `3400 <= 1024`. The checked-in limit was unchanged.

The same base at 16 connections also failed
[one_receive_pauses_between_short_v2_pieces_and_resumes_in_order](../../native/ito-lt-sys/tests/native/torrent/short_pieces.hpp)
with `short pieces exceeded the receive watermark`. One loopback peer sent
96 valid v2 blocks of one byte each in one write. The host withheld
the first disk reply. A later synchronous call on the network thread
fenced admission of that receive. Dividing a 512 KiB buffer by the
ordinary 16 KiB block width misses short blocks at file ends.

During implementation the 100-waiter test reported
`lost or duplicated an existing write notification`. Replacing the
subscription by a callback for the pending input lost the earlier
obligation to clear the peer's disk flag.

An earlier write completing partway through a receive also called
`setup_receive` before the buffer was normalized. In a disposable copy
of the generated peer at `cab527b7`, checking the upstream precondition
at the bandwidth query stopped the loopback case with
`packet_bytes_remaining() with m_recv_start != 0`. The projection test
found no guard before reserve or quota. Both checks passed at `12c1704c` after making
reentrant setup return whenever the read cursor has not reached the end.
That includes a peer parked before the first message with start offset zero.

## Bound and checks

At `7bdfcc3f` the 100-connection syntax check passed. On the single
network thread, each peer message can start one write and one hash.
At most 63 download jobs can be pending when a message starts. A
completion waking that peer can still own one credit. This gives a
conservative bound of 66 for that path. Rechecking before the next
message also covers bytes read by other sockets before the stall.
The independent hard check still precedes the picker.

The following CTest targets passed locally.

- `managed_torrent_contract` held exactly 32 writes and 32 hashes at
  each of two controlled stalls. Every byte was written and read back in order,
  with no clears. Two more runs paused the torrent or cancelled the
  disk at that point. Pause disconnected the sender and the pending
  suffix stayed unverified. Cancellation rejected a late ticket
  completion and drained without another transfer.
- `managed_disk_contract` [filled 100 weak slots](../../native/ito-lt-sys/tests/native/disk/backpressure.hpp).
  On drain the first peer refilled the queue, the
  others waited again. Each retained its own suffix and one prior
  notification. An empty disk could not park a peer. The separate
  [capacity tests](../../native/ito-lt-sys/tests/native/disk/burst.hpp)
  still exercised all 1,024 writes, playback, failed hashes, clears
  and a stop fence.
- `managed_transport_contract` and `disk_pressure_restart` passed.

The Python projection, compile command, archive and linkage suites
passed 70 cases. The generated peer object's continuation was private
in the Mach-O symbol table. Build dependencies included the generators,
the original peer header, the overlaid header and the disk hook.
No vendor edits, public swarm, throughput, 100 physical peers,
sanitizer run or other operating system are claimed by these checks.
