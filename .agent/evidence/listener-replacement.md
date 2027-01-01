# Replace an endpoint with the same writer

2026-12-31. Base `e29313a7`, Rust 1.99.1, pinned Boost 1.88.
[Decision and limits](../decisions/listener-replacement.md).

## A closure is necessary and not always sufficient

The first [registration](../../tests/contracts/libtorrent/network/trackers.rs)
read 8305 instead of 9855 capabilities. A bound writer could enter
the initial builder again. The new call was missing (E0599).
[Retained pieces](../../tests/contracts/libtorrent/network/trackers/registration/replacement.rs)
cover one partly complete and one complete selection. Compare the
actual piece bytes, disk counters, peer identity and tracker key.
A race between choices admits one consistent result per sequence.

The first implementation returned success on a delayed response from
a paused writer after resume. Both [control cases](../../tests/contracts/libtorrent/network/trackers/registration/replacement/proof/control.rs)
also reproduced it after the physical effect but before the first
control reply. Preserve the closure for the network barrier while
retiring the authority to change the endpoint. Check the original,
late, duplicate and conflicting response, prior epoch, lost delivery,
wrong binding, pending activation, proxy restriction and shutdown.

## Physical listener and transfer

On isolated Linux arm64, Btrfs, TCP rebind returned EADDRINUSE after
confirmed withdrawal. The listening inode was absent from the parent
and still open in the observer child. In a standalone macOS arm64
[Asio probe](../../native/ito-lt-sys/tests/native/transport/inheritance.hpp)
all five roles lacked close-on-exec with the original headers. All
five passed with the generated header. [Check](../../tools/native/asio_build.py)
the headers actually included by library and test compilation.

The [isolated contract](../../tests/contracts/libtorrent_peer/wan/inbound/replacement.rs)
checks ownership of both TCP sockets and any UDP companion in the
parent and two children. Keep the observer alive across rebind.
Download 4 of 16 pieces via incoming IPv4. Verify zero rereads with
native counters and an [inode watch](../../tests/contracts/libtorrent_peer/wan/inbound/reads.py)
with a one-byte positive control. Retain the binding, execution and
selection. Receive the last 12 pieces via incoming IPv6. Compare all
262,144 bytes. Require the listener_replacement marker in unshaped WAN.

This tests an address change in one network namespace. It cannot
establish a physical adapter handoff, mobile use or inbound reachability
through a public firewall.
