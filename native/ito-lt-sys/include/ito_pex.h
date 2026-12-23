#ifndef ITO_PEX_H
#define ITO_PEX_H

/* PEX supplies hints only. The caller must reauthorize and submit them
 * separately. Only complete, bounded pages are copied to the caller. */
#include "ito_lt.h"
#ifdef __cplusplus
#define ITO_PEX_NOEXCEPT noexcept
extern "C" {
#else
#define ITO_PEX_NOEXCEPT
#endif

enum { ITO_PEX_PEERS = 128 };

typedef struct ito_pex_page {
    uint32_t count;
    ito_lt_endpoint peers[ITO_PEX_PEERS];
} ito_pex_page;

/* Caller supplies an aligned, writable output. Zero peers means no
 * suggestions. A revoked or unconfirmed grant cannot consume a page. */
uint32_t ito_lt_torrent_poll_pex(uint64_t session, ito_pex_page* page) ITO_PEX_NOEXCEPT;

#ifdef __cplusplus
}
#endif
#undef ITO_PEX_NOEXCEPT
#endif
