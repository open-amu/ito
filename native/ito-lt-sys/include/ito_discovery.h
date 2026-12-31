#ifndef ITO_DISCOVERY_H
#define ITO_DISCOVERY_H

/* A separate discovery owner holds one immutable network configuration.
 * Only a node handles inbound queries. Both client modes set ro on the wire. */
#include "ito_lt.h"
#ifdef __cplusplus
#define ITO_DISCOVERY_NOEXCEPT noexcept
extern "C" {
#else
#define ITO_DISCOVERY_NOEXCEPT
#endif

enum { ITO_DHT_BOOTSTRAP = 16, ITO_DHT_PEERS = 128, ITO_DHT_TOPICS = 8 };
enum { ITO_DHT_NODE = 0, ITO_DHT_READ_ONLY = 1, ITO_DHT_CLIENT = 2 };

typedef struct ito_dht_status {
    uint64_t sent;
    uint64_t dropped;
    uint32_t running;
    uint32_t mode;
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
 * Only ITO_DHT_READ_ONLY may bind an RFC 1918 or RFC 6598 address. All remote
 * addresses must be public unicast. Inputs must be aligned and
 * disjoint from outputs. No pointer is retained. */
uint32_t ito_lt_dht_open(ito_lt_endpoint local, ito_lt_endpoint const* nodes, uint32_t count,
                         uint32_t mode, uint64_t* session) ITO_DISCOVERY_NOEXCEPT;
/* Zero port requests a lookup. Nonzero advertises the transfer listener,
 * never the implicit discovery port. Supply exactly 20 topic bytes and
 * a disjoint scalar output for the topic grant. Keep it with its session.
 * ITO_DHT_CLIENT grants one lookup and distinct announcements per port.
 * Only lookups supply peers in this mode. Each key retains its grant and
 * 30 s interval. At most eight topics and eight announcements coexist.
 * ITO_DHT_READ_ONLY permits only lookups. A node has one grant per topic. */
uint32_t ito_lt_dht_query(uint64_t session, uint8_t const* topic, uint32_t length,
                          uint32_t port, uint64_t* grant) ITO_DISCOVERY_NOEXCEPT;
/* Return one client grant. Stop further sends before returning and
 * discard old replies. Nodes require complete closure. */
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
