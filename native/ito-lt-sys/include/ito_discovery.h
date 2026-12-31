#ifndef ITO_DISCOVERY_H
#define ITO_DISCOVERY_H

/* A separate discovery owner holds one immutable network configuration.
 * Read-only grants can return individual topics before closing the owner. */
#include "ito_lt.h"
#ifdef __cplusplus
#define ITO_DISCOVERY_NOEXCEPT noexcept
extern "C" {
#else
#define ITO_DISCOVERY_NOEXCEPT
#endif

enum { ITO_DHT_BOOTSTRAP = 16, ITO_DHT_PEERS = 128, ITO_DHT_TOPICS = 8 };

typedef struct ito_dht_status {
    uint64_t sent;
    uint64_t dropped;
    uint32_t running;
    uint32_t read_only;
    uint32_t port;
    uint32_t lost;
    uint32_t bootstrapped;
    uint32_t reserved;
} ito_dht_status;

typedef struct ito_dht_reply {
    uint8_t topic[20];
    uint32_t count;
    ito_lt_endpoint peers[ITO_DHT_PEERS];
} ito_dht_reply;

/* A worker owns one IPv4 or IPv6 routing table. The local endpoint must
 * have port zero. Nodes must match that family and have ports >= 1024.
 * Only a read-only local bind may use an RFC 1918 or RFC 6598 address. All remote
 * addresses must be public unicast. Inputs must be aligned and
 * disjoint from outputs. No pointer is retained. */
uint32_t ito_lt_dht_open(ito_lt_endpoint local, ito_lt_endpoint const* nodes, uint32_t count,
                         uint32_t read_only, uint64_t* session) ITO_DISCOVERY_NOEXCEPT;
/* Zero port requests a lookup. Nonzero advertises the transfer listener,
 * never the implicit discovery port. Supply exactly 20 topic bytes and
 * a disjoint scalar output for the topic grant. Keep it with its session.
 * Repeated queries of the same active topic use the same grant. */
uint32_t ito_lt_dht_query(uint64_t session, uint8_t const* topic, uint32_t length,
                          uint32_t port, uint64_t* grant) ITO_DISCOVERY_NOEXCEPT;
/* Return one read-only topic. Stop further sends before returning and
 * discard old replies. Announcing workers require complete closure. */
uint32_t ito_lt_dht_release(uint64_t session, uint64_t grant) ITO_DISCOVERY_NOEXCEPT;
/* Zero count means no available reply. Loss retires the network worker
 * and invalidates all buffered replies. Inspect status before reopening. */
uint32_t ito_lt_dht_poll(uint64_t session, ito_dht_reply* reply) ITO_DISCOVERY_NOEXCEPT;
uint32_t ito_lt_dht_inspect(uint64_t session, ito_dht_status* status) ITO_DISCOVERY_NOEXCEPT;
uint32_t ito_lt_dht_close(uint64_t session) ITO_DISCOVERY_NOEXCEPT;

#ifdef __cplusplus
}
#endif
#undef ITO_DISCOVERY_NOEXCEPT
#endif
