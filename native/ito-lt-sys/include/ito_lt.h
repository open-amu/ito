#ifndef ITO_LT_H
#define ITO_LT_H

#include <stdint.h>

#ifdef __cplusplus
#define ITO_LT_NOEXCEPT noexcept
extern "C" {
#else
#define ITO_LT_NOEXCEPT
#endif

/* Check this before any other entry point. */
uint32_t ito_lt_abi_version(void) ITO_LT_NOEXCEPT;

/* The linked libtorrent version in MMmmtt form, or zero on inconsistency. */
uint32_t ito_lt_library_version(void) ITO_LT_NOEXCEPT;

enum {
    ITO_LT_OK = 0,
    ITO_LT_INVALID = 1,
    ITO_LT_STALE = 2,
    ITO_LT_BUSY = 3,
    ITO_LT_FAILED = 4
};

enum { ITO_LT_STATS = 1, ITO_LT_DROPPED = 2 };

enum {
    ITO_LT_MAX_SESSIONS = 8,
    ITO_LT_MAX_QUEUE = 1024,
    ITO_LT_MAX_REQUESTS = 64,
    ITO_LT_MAX_PAGE = 64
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

#ifdef __cplusplus
}
#endif
#undef ITO_LT_NOEXCEPT

#endif
