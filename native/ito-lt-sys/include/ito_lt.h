#ifndef ITO_LT_H
#define ITO_LT_H

#include <stdint.h>

#ifdef __cplusplus
#define ITO_LT_NOEXCEPT noexcept
extern "C" {
#else
#define ITO_LT_NOEXCEPT
#endif

/* Compare the linked bridge with this header before any other entry point. */
enum { ITO_LT_ABI_VERSION = 29 };
uint32_t ito_lt_abi_version(void) ITO_LT_NOEXCEPT;

/* The linked libtorrent version in MMmmtt form, or zero on inconsistency. */
uint32_t ito_lt_library_version(void) ITO_LT_NOEXCEPT;

enum {
    ITO_LT_OK = 0,
    ITO_LT_INVALID = 1,
    ITO_LT_STALE = 2,
    ITO_LT_BUSY = 3,
    ITO_LT_FAILED = 4,
    ITO_LT_PIECE_RECHECK_REQUIRED = 5,
    ITO_LT_ROSTER_FULL = 6
};

enum { ITO_LT_STATS = 1, ITO_LT_DROPPED = 2 };

enum {
    ITO_LT_MAX_QUEUE = 1024,
    ITO_LT_MAX_REQUESTS = 64,
    ITO_LT_MAX_PAGE = 64,
    /* Writer slots. Standalone C consumers use the same limit as Rust. */
    ITO_LT_MAX_SESSIONS =
#include "../../../limits/bt_session_slots.inc"
};

typedef struct ito_lt_alert {
    uint64_t sequence;      /* Starts at one within a session. */
    uint64_t payload_bytes; /* Cumulative net.recv_payload_bytes, zero on loss. */
    uint32_t kind;
    uint32_t reserved;      /* Always zero. */
} ito_lt_alert;

typedef struct ito_lt_batch {
    uint64_t loss_epoch; /* Starts at zero, advances per upstream loss report. */
    uint32_t count;
    uint32_t more;       /* One if more copied alerts await the next page. */
} ito_lt_batch;

/* All output pointers must denote aligned, writable, disjoint storage for
 * the entire call. No caller pointer is retained. Errors leave outputs intact.
 * An offline session owns its native worker until close. queue_limit is the
 * upstream alert threshold in [1,1024]. BUSY means all eight slots are held. */
uint32_t ito_lt_session_open(uint32_t queue_limit, uint64_t* session) ITO_LT_NOEXCEPT;

/* Revoke the handle, wait for any admitted call, discard undelivered alerts
 * and join the native worker. Subsequent uses return STALE, including close. */
uint32_t ito_lt_session_close(uint64_t session) ITO_LT_NOEXCEPT;

/* Request a snapshot without waiting for it. BUSY means another operation
 * owns this session or 64 replies are outstanding. After loss, posting fails
 * permanently. Drain available alerts and close the session. */
uint32_t ito_lt_session_post_stats(uint64_t session) ITO_LT_NOEXCEPT;

/* Copy up to capacity alerts (1..64 items) without waiting for new alerts.
 * An empty page is valid. BUSY means another operation owns this session.
 * The sticky loss epoch covers every page of the captured batch, including
 * pages preceding the loss notice. A nonzero epoch invalidates completeness. */
uint32_t ito_lt_session_poll(uint64_t session, ito_lt_alert* alerts, uint32_t capacity,
                             ito_lt_batch* batch) ITO_LT_NOEXCEPT;

/* One isolated torrent per session. The optional loopback mode accepts
 * only info hashes. No paths, URLs, plugins or resume data are inherited. */
enum {
    ITO_LT_MAX_META =
#include "../../../limits/bt_metainfo_bytes.inc"
    ,
    ITO_LT_MAX_MAGNET = 4096,
    ITO_LT_MAX_TOKENS =
#include "../../../limits/bt_bencode_tokens.inc"
    ,
    ITO_LT_FILE_PAGE = 256,
    ITO_LT_BLOCK = 16384,
    ITO_LT_MAX_TRANSFER = 1048576,
    ITO_LT_CACHED_PIECE = 4194304,
    ITO_LT_MAX_PIECE =
#include "../../../limits/bt_piece_bytes.inc"
    , ITO_LT_MAX_PIECES =
#include "../../../limits/bt_piece_count.inc"
    ,
    ITO_LT_MAX_READ_REQUESTS = 8,
    ITO_LT_MAX_READ_BYTES = 8388608
};

enum { ITO_LT_READ = 1, ITO_LT_WRITE = 2, ITO_LT_CLEAR = 3, ITO_LT_FLUSH = 4,
       ITO_LT_UPLOAD_READ = 5 };
typedef struct ito_lt_request {
    uint64_t ticket;
    uint64_t offset;
    uint32_t kind;
    uint32_t length;
} ito_lt_request;

/* Replies are owned snapshots. A disabled slot can be a padding file.
 * Loss is sticky. A survey must verify a complete readback before rearming. */
typedef struct ito_lt_file {
    uint64_t bytes;
    uint32_t padding;
    uint32_t enabled;
} ito_lt_file;

/* Read the same canonical info and file order as load, without a session.
 * Missing v2 layers do not affect identity. Load still requires all layers
 * needed for offline verification. An absent hash is all zero. */
typedef struct ito_lt_metainfo {
    uint32_t piece_length;
    uint32_t file_count;
    uint8_t v1[20];
    uint8_t v2[32];
    uint32_t has_required_piece_layers; /* All required layers match the file roots. */
} ito_lt_metainfo;

/* Only metainfo inspection returns roots. The active picker keeps the
 * smaller ito_lt_file slots. V1, empty and padding slots have no root. */
typedef struct ito_lt_metainfo_file {
    ito_lt_file file;
    uint8_t root[32];
} ito_lt_metainfo_file;

/* Borrow disjoint buffers only for this call. Capacity counts file slots.
 * NULL,0 queries the immutable file count. A nonempty buffer receives all
 * file_count entries (disabled). Errors leave outputs intact. */
uint32_t ito_lt_torrent_inspect_metainfo(uint8_t const* meta, uint32_t length,
                                         ito_lt_metainfo* result, ito_lt_metainfo_file* files,
                                         uint32_t capacity) ITO_LT_NOEXCEPT;

/* V1 covers the full logical piece. V2 covers payload bytes only, with a
 * tree spanning min(file length, nominal piece length). Zero payload and
 * width mean no v2 expectation. Hybrids must supply both expectations. */
typedef struct ito_lt_piece_hashes {
    uint8_t v1[20];
    uint8_t v2[32];
    uint32_t has_v1;
    uint32_t payload;
    uint32_t width;
} ito_lt_piece_hashes;

/* Compare one borrowed piece with a trusted expectation. No session or
 * filesystem access. Only a mismatch returns PIECE_RECHECK_REQUIRED. */
uint32_t ito_lt_torrent_verify_piece(ito_lt_piece_hashes const* expected,
                                      uint8_t const* bytes, uint32_t length) ITO_LT_NOEXCEPT;

/* Synchronous reads from the original pins. Fill every requested byte
 * at a piece-relative offset and return 1, or return 0 to abort. Calls
 * are serial on the caller's thread. Never retain a buffer or unwind. */
typedef uint32_t (*ito_lt_piece_read)(void* context, uint32_t offset,
                                     uint8_t* bytes, uint32_t length);
/* Disjoint caller buffers stay borrowed for one call. count is exactly
 * ceil((payload or length) / ITO_LT_BLOCK), each entry is 32 bytes.
 * Publish nothing on failure. Keep the proof with its original pins only. */
uint32_t ito_lt_torrent_scan_piece(ito_lt_piece_hashes const* expected, uint32_t length,
    ito_lt_piece_read read, void* context, uint8_t* leaves, uint32_t count) ITO_LT_NOEXCEPT;
/* Supply the exact leaves, length and v2 payload from a successful scan.
 * Discard on read failure or mismatch. Output at most ITO_LT_MAX_READ_BYTES. */
uint32_t ito_lt_torrent_copy_piece(uint32_t length, uint32_t payload,
    uint8_t const* leaves, uint32_t count, ito_lt_piece_read read, void* context,
    uint32_t offset, uint8_t* output, uint32_t size) ITO_LT_NOEXCEPT;

typedef struct ito_lt_snapshot {
    uint64_t loss_epoch;
    uint64_t payload_bytes;
    uint32_t piece_length;
    uint32_t file_count;
    uint32_t checked;
    uint32_t paused;
    uint32_t priorities;
    uint32_t idle;
    uint32_t ingest;
    uint32_t transferring;  /* Network payload enabled and not paused. */
    uint32_t needs_recheck; /* A read invalidated possession since the last picker reset. */
} ito_lt_snapshot;

/* All pointers must be aligned and valid for the stated sizes, outputs
 * disjoint. The bridge never retains caller memory. Lengths are in bytes
 * except for the slot counts of inspect and select. */
uint32_t ito_lt_torrent_open(uint32_t queue_limit, uint64_t* session) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_load(uint64_t session, uint8_t const* meta, uint32_t length) ITO_LT_NOEXCEPT;
/* Loaded, non-loopback owners only. This setting never admits an address,
 * port or peer. All zeroes revoke transport. Otherwise connections must be
 * 1..ITO_LT_SESSION_CONNECTIONS. Specify 1..ITO_LT_SESSION_RATE bytes/s or
 * ITO_LT_UNLIMITED_RATE independently per direction. Zero and UINT32_MAX
 * cannot open a channel. Readback uses the same encoding, checks the
 * applied limits and leaves actual intact on error. */
#define ITO_LT_UNLIMITED_RATE UINT32_C(0x80000000)
typedef struct ito_lt_transport {
    uint32_t connections;
    uint32_t download;
    uint32_t upload;
} ito_lt_transport;
uint32_t ito_lt_torrent_configure_transport(uint64_t session, uint32_t connections,
    uint32_t download, uint32_t upload) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_inspect_transport(uint64_t session, ito_lt_transport* actual) ITO_LT_NOEXCEPT;

/* Bound metainfo only. Private metadata requires HTTPS. Opting in admits no endpoints. Protocols is a bit
 * mask (HTTP = 1, UDP = 2, HTTPS = 4, DHT = 8, PEX = 16, multicast = 32) for grants, a single origin
 * bit for a batch. The listener sets bit 64. Without a listener or proxy, bit 128 permits outbound TCP
 * to IPv6 peers in addition to IPv4. It is never a peer origin or permission to start. The host
 * supplies family 4 or 6, then 4 or 16 bytes in network order (unused
 * tail zero), and a host-order port. Never retain caller-owned buffers. */
enum { ITO_LT_OUTBOUND_IPV6 = 128 };
typedef struct ito_lt_endpoint {
    uint32_t family;
    uint8_t address[16];
    uint32_t port;
} ito_lt_endpoint;
// IPv4, IPv6 or both, same port. A zero address means the family is absent.
// flags: bit 0 enables uTP, bit 1 permits outbound TCP. A zero prefix
// denies all private peers. Addresses are not inferred from the host.
typedef struct ito_lt_listener {
    uint32_t address, port, flags, prefix, interface_index;
    uint8_t ipv6[16];
} ito_lt_listener;

typedef struct ito_lt_route {
    ito_lt_transport transport;
    uint32_t protocols;
    uint32_t http;
    uint32_t udp;
    uint32_t https;
    uint32_t dht;
    uint32_t pex;
    uint32_t candidates;
    uint32_t proxy_port;
    ito_lt_listener listener;
    uint32_t inbound, utp_in, utp_out, ipv6, local, multicast;
} ito_lt_route;
typedef struct ito_lt_identity {
    uint64_t downloaded;
    uint64_t uploaded;
    uint64_t left;
    uint8_t info_hash[20]; /* Wire topic: v1 when present, otherwise the v2 prefix. */
    uint8_t peer_id[20];
    uint32_t key;
    uint32_t reserved;
} ito_lt_identity;
uint32_t ito_lt_torrent_open_trackers(uint32_t queue_limit, uint64_t* session) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_tracker_route(uint64_t session, uint32_t connections,
    uint32_t download, uint32_t upload, uint32_t protocols) ITO_LT_NOEXCEPT;
/* SOCKS5 is fixed to a host-provisioned local service. No UDP or DNS. */
uint32_t ito_lt_torrent_proxy_route(uint64_t session, uint32_t connections,
    uint32_t download, uint32_t upload, uint32_t protocols, uint32_t port) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_listen_route(uint64_t session, uint32_t count, uint32_t download,
    uint32_t upload, uint32_t protocols, ito_lt_listener listener) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_inspect_route(uint64_t session, ito_lt_route* actual) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_tracker_identity(uint64_t session, ito_lt_identity* actual) ITO_LT_NOEXCEPT;
/* Validate the entire page. OK may retain only a prefix of its new
 * endpoints if active connections cannot be evicted. */
uint32_t ito_lt_torrent_connect_peers(uint64_t session, uint32_t origin,
    ito_lt_endpoint const* peers, uint32_t count) ITO_LT_NOEXCEPT;
/* Withdraw retry rights for one origin without closing live peers. */
uint32_t ito_lt_torrent_discard_candidates(uint64_t session, uint32_t origin) ITO_LT_NOEXCEPT;
uint32_t ito_lt_tracker_peer_allowed(ito_lt_endpoint peer) ITO_LT_NOEXCEPT;

/* Only outgoing TCP to 127.0.0.1:port. Magnet queries accept one hex btih,
 * one btmh (1220 + hex) or both. Inspect returns BUSY until metadata arrives.
 * Start grants payload only for the observed selection. A pause retains
 * this grant. A reset revokes it. Local piece injection is offline only. */
uint32_t ito_lt_torrent_open_loopback(uint32_t queue_limit, uint32_t port,
                                      uint64_t* session) ITO_LT_NOEXCEPT;
/* A controlled swarm is exclusively IPv4 loopback. Grant 1..8 distinct
 * seed ports and nonzero per-torrent limits in bytes per second. Neither
 * tracker URLs nor incoming connections confer upload authorization.
 * Encrypted by default. plaintext=1 explicitly opts into local measurements. */
enum { ITO_LT_MAX_SEEDS = 8, ITO_LT_UPLOAD_JOBS = 32 };
typedef struct ito_lt_swarm {
    uint64_t uploaded_bytes;
    uint64_t upload_rejected;
    uint32_t listen_port;
    uint32_t encrypted_peers;
    uint32_t incoming_peers;
    uint32_t upload_enabled;
    uint32_t eligible;
    uint32_t upload_pending;
    uint32_t upload_fault;
    /* Physical ceilings, including ITO_LT_UNLIMITED_RATE on managed routes. */
    uint32_t download_limit;
    uint32_t upload_limit;
    uint32_t plaintext_peers;
    uint64_t accepted_bytes;
    /* Outgoing peers with an active ticket and negotiated ut_pex. */
    uint32_t pex_peers;
} ito_lt_swarm;
/* One optional snapshot of completed handshakes, never the candidate list.
 * A client name is untrusted display text, empty when absent or too long.
 * It occupies client_size bytes, without a trailing NUL. Rates count payload
 * bytes per second. Progress is parts per million of the peer's piece count. */
enum {
    ITO_LT_MAX_CONNECTED_PEERS =
#include "../../../limits/bt_session_connections.inc"
};
typedef struct ito_lt_connected_peer {
    ito_lt_endpoint address;
    uint32_t progress_ppm;
    uint32_t download_bytes_per_second;
    uint32_t upload_bytes_per_second;
    uint32_t client_size;
    uint8_t client[64];
} ito_lt_connected_peer;
typedef struct ito_lt_connected_peers {
    uint32_t count;
    ito_lt_connected_peer rows[ITO_LT_MAX_CONNECTED_PEERS];
} ito_lt_connected_peers;
/* BUSY while the transfer gate is closed. Errors leave the page intact. */
uint32_t ito_lt_torrent_connected_peers(uint64_t session, ito_lt_connected_peers* page) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_open_swarm(uint32_t queue_limit, uint16_t const* ports, uint32_t count,
    uint32_t download_limit, uint32_t upload_limit, uint32_t plaintext, uint64_t* session) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_swarm(uint64_t session, ito_lt_swarm* observation) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_set_upload(uint64_t session, uint32_t enabled) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_load_magnet(uint64_t session, uint8_t const* magnet,
                                    uint32_t length) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_start(uint64_t session) ITO_LT_NOEXCEPT;
/* Motion remains observable while waiting for metadata. BUSY while pending. */
uint32_t ito_lt_torrent_paused(uint64_t session, uint32_t* paused) ITO_LT_NOEXCEPT;
/* Reset only a paused, idle torrent. Wait for checked and idle before
 * selecting again. Recheck accepts one copy per previously verified piece
 * until resume. Pump and query have() for each individual verification. */
uint32_t ito_lt_torrent_reset(uint64_t session) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_recheck(uint64_t session, uint32_t piece,
                                uint8_t const* data, uint32_t length) ITO_LT_NOEXCEPT;
/* Query availability of the expected hash for this candidate while
 * magnet discovery is still running. No transfer rights are granted. */
uint32_t ito_lt_torrent_restart_ready(uint64_t session, uint32_t piece,
                                      uint32_t* available) ITO_LT_NOEXCEPT;
/* Rehash each pinned checkpoint candidate at most once while
 * paused under the first selection, before authorizing transfer. Inspect
 * after each submission. A failed hash or missing v2 proof consumes the
 * candidate with a rejection. Reacquire that piece after resuming. */
uint32_t ito_lt_torrent_restart_piece(uint64_t session, uint32_t piece,
                                      uint8_t const* data, uint32_t length) ITO_LT_NOEXCEPT;
/* Query immutable piece count with NULL,0. Supply exactly count bytes on
 * the next call to copy one 0/1 flag per piece, excluding suspect pieces.
 * Requires a settled selection. Errors leave both outputs untouched. */
uint32_t ito_lt_torrent_capture(uint64_t session, uint8_t* candidates,
                                uint32_t capacity, uint32_t* count) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_close(uint64_t session) ITO_LT_NOEXCEPT;
/* NULL,0 queries file_count only. A complete readback uses one observation
 * for every page and exposes no result before the last page is checked. */
uint32_t ito_lt_torrent_inspect(uint64_t session, ito_lt_snapshot* snapshot, ito_lt_file* files,
                                uint32_t capacity) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_select(uint64_t session, uint8_t const* enabled,
                               uint32_t count) ITO_LT_NOEXCEPT;
/* One 0/1 byte per native file slot. Only selected payloads may be preferred.
 * The query never mutates the picker. Errors leave matches untouched. */
uint32_t ito_lt_torrent_prefer_files(uint64_t session, uint8_t const* preferred,
                                    uint32_t count) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_inspect_preferences(uint64_t session, uint8_t const* preferred,
                                           uint32_t count, uint32_t* matches) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_pause(uint64_t session, uint32_t paused) ITO_LT_NOEXCEPT;
/* A suspect piece reports have=0 but cannot be overwritten in the old
 * picker. PIECE_RECHECK_REQUIRED rejects the submission without writing.
 * Pause, reset and install the selection before downloading it again. */
uint32_t ito_lt_torrent_piece(uint64_t session, uint32_t piece, uint8_t const* data,
                              uint32_t length) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_have(uint64_t session, uint32_t piece, uint32_t* have) ITO_LT_NOEXCEPT;
/* Collect read replies without a session fence. A 1 preserves only the
 * last complete readback's playback authority. On 0, inspect again before
 * trusting checked, paused or priorities. This call never grants authority.
 * Discard cached layouts across paused and capture, which can also read
 * back the session. INVALID before loading. Errors leave output untouched. */
uint32_t ito_lt_torrent_collect(uint64_t session, uint32_t* current) ITO_LT_NOEXCEPT;
/* Each new request must increase from one or higher. Updating a live
 * request changes only its deadline (0..INT32_MAX ms). BUSY consumes no
 * ID. Keep inspecting and servicing disk tickets. A lost batch, pause or
 * change of selection revokes the requests. Cancellation is idempotent.
 * A zero start and length requests a whole cacheable piece. Otherwise
 * request one nonempty interval within this piece, at most 8 MiB. */
uint32_t ito_lt_torrent_request_read(uint64_t session, uint64_t request, uint32_t piece,
                                     uint32_t start, uint32_t length, uint32_t deadline_ms) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_cancel_read(uint64_t session, uint64_t request) ITO_LT_NOEXCEPT;
/* Query with NULL,0 for the exact reply length, zero if pending.
 * Copy once with exactly that capacity. A successful copy writes every byte,
 * zeroing any synthetic padding, and consumes the result.
 * A local verification or upload fault can revoke even a probed reply.
 * PIECE_RECHECK_REQUIRED consumes one failed read without writing outputs.
 * Pause and reset the picker before restoring possession of that piece.
 * STALE means cancelled, revoked or already consumed. The caller must clip
 * boundary pieces to the requested file. Errors leave outputs untouched. */
uint32_t ito_lt_torrent_poll_read(uint64_t session, uint64_t request, uint8_t* bytes,
                                  uint32_t capacity, uint32_t* length) ITO_LT_NOEXCEPT;

/* The capacity is exactly ITO_LT_MAX_TRANSFER. A read or write spans
 * contiguous bytes within one piece, and a write starts on a block.
 * Adjacent queued blocks may share one request, and an upload read fills
 * a piece in requests of up to the capacity, so a length is not a block
 * count. */
uint32_t ito_lt_torrent_poll(uint64_t session, ito_lt_request* request, uint8_t* data,
                             uint32_t capacity) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_complete(uint64_t session, uint64_t ticket, uint32_t success,
                                 uint8_t const* data, uint32_t length) ITO_LT_NOEXCEPT;
uint32_t ito_lt_torrent_post_stats(uint64_t session) ITO_LT_NOEXCEPT;
/* Block for at most timeout_us until an undelivered request has a ticket
 * greater than after, then store that ticket. Otherwise store zero. Tickets
 * only grow, so passing the last stored ticket misses no request, even one
 * published before the call. Delivery still requires poll. Any thread may
 * wait: the call is never serialized with, and never blocks, the session's
 * other calls. STALE once the session closes, which releases a blocked wait.
 * INVALID for a null ticket. */
uint32_t ito_lt_torrent_wait_disk(uint64_t session, uint64_t after, uint32_t timeout_us,
                                  uint64_t* ticket) ITO_LT_NOEXCEPT;

/* First read enables cumulative disk diagnostics for this session only.
 * Counts saturate. Queue depth excludes execution and callback delivery.
 * Byte counts are issued host requests, not proof of successful storage. */
typedef struct ito_lt_disk_stats {
    uint64_t queued;
    uint64_t queue_peak;
    uint64_t jobs;
    uint64_t queue_ns;
    uint64_t throttles;
    uint64_t throttled_ns;
    uint64_t upload_hits;
    uint64_t upload_misses;
    uint64_t write_bytes;
    uint64_t read_bytes;
    uint64_t upload_bytes;
    uint64_t read_requests;
    uint64_t v1_hashes;
    uint64_t v2_leaf_hashes;
    uint64_t v2_proof_hashes;
    uint64_t playback_drains;
    uint64_t playback_drain_ns;
    uint64_t inspections;
    uint64_t collections;
} ito_lt_disk_stats;
uint32_t ito_lt_torrent_disk_stats(uint64_t session, ito_lt_disk_stats* stats) ITO_LT_NOEXCEPT;

#ifdef __cplusplus
}
#endif
#undef ITO_LT_NOEXCEPT

#endif
