/* Verify the public C layout and the actual session entry points. */
#include "ito_lt.h"
#include <stddef.h>

_Static_assert(ITO_LT_UNLIMITED_RATE == UINT32_C(0x80000000)
               && ITO_LT_UNLIMITED_RATE > INT32_MAX, "unlimited rate encoding");

_Static_assert(sizeof(ito_lt_connected_peer) == 104
               && offsetof(ito_lt_connected_peer, progress_ppm) == 24
               && offsetof(ito_lt_connected_peer, client) == 40, "connected peer layout");
_Static_assert(sizeof(ito_lt_connected_peers) == 4 + 104 * ITO_LT_MAX_CONNECTED_PEERS
               && offsetof(ito_lt_connected_peers, rows) == 4, "connected peers layout");
_Static_assert(sizeof(ito_lt_disk_stats) == 152
               && offsetof(ito_lt_disk_stats, read_requests) == 88
               && offsetof(ito_lt_disk_stats, playback_drain_ns) == 128
               && offsetof(ito_lt_disk_stats, inspections) == 136
               && offsetof(ito_lt_disk_stats, collections) == 144, "disk statistics layout");

_Static_assert(sizeof(ito_lt_identity) == 72 && offsetof(ito_lt_identity, peer_id) == 44,
               "tracker identity layout");
_Static_assert(sizeof(ito_lt_endpoint) == 24 && offsetof(ito_lt_endpoint, address) == 4
               && offsetof(ito_lt_endpoint, port) == 20, "numeric endpoint layout");
_Static_assert(sizeof(ito_lt_route) == 104 && sizeof(ito_lt_listener) == 36, "tracker route layout");
_Static_assert(sizeof(ito_lt_alert) == 24, "alert size");
_Static_assert(offsetof(ito_lt_alert, sequence) == 0, "sequence offset");
_Static_assert(offsetof(ito_lt_alert, payload_bytes) == 8, "payload offset");
_Static_assert(offsetof(ito_lt_alert, kind) == 16, "kind offset");
_Static_assert(offsetof(ito_lt_alert, reserved) == 20, "reserved offset");
_Static_assert(sizeof(ito_lt_batch) == 16, "batch size");
_Static_assert(offsetof(ito_lt_batch, loss_epoch) == 0, "loss epoch offset");
_Static_assert(offsetof(ito_lt_batch, count) == 8, "count offset");
_Static_assert(offsetof(ito_lt_batch, more) == 12, "more offset");
_Static_assert(sizeof(ito_lt_snapshot) == 56, "snapshot size");
_Static_assert(offsetof(ito_lt_snapshot, transferring) == 44, "network gate offset");
_Static_assert(offsetof(ito_lt_snapshot, needs_recheck) == 48, "read health offset");
_Static_assert(sizeof(ito_lt_metainfo_file) == 48 && offsetof(ito_lt_metainfo_file, root) == 16,
               "session-free file layout");
_Static_assert(sizeof(ito_lt_piece_hashes) == 64 && offsetof(ito_lt_piece_hashes, v2) == 20
               && offsetof(ito_lt_piece_hashes, has_v1) == 52
               && offsetof(ito_lt_piece_hashes, payload) == 56
               && offsetof(ito_lt_piece_hashes, width) == 60, "piece hash layout");

int main(void)
{
    if (ito_lt_abi_version() != ITO_LT_ABI_VERSION) return 1;
    if (ito_lt_library_version() != 20016) return 2;
    uint64_t session = 0;
    if (ito_lt_session_open(64, &session) != ITO_LT_OK || !session) return 3;
    ito_lt_batch page = { 0 };
    ito_lt_alert output = { 0 };
    if (ito_lt_session_post_stats(session) != ITO_LT_OK) return 4;
    if (ito_lt_session_poll(session, &output, 1, &page) != ITO_LT_OK) return 5;
    if (page.count > 1 || page.more || page.loss_epoch) return 6;
    if (page.count && (output.kind != ITO_LT_STATS || output.sequence != 1
                       || output.payload_bytes || output.reserved)) return 7;
    if (ito_lt_session_close(session) != ITO_LT_OK) return 8;
    return ito_lt_session_close(session) == ITO_LT_STALE ? 0 : 9;
}
