// Fence the native worker only in tests. A completed settings query means
// all preceding posts reached the upstream queue before the first pull.
#pragma once

#include "../length.hpp"
#include "../../../cpp/session/offline.hpp"
#include "check.hpp"
#include "network.hpp"

namespace contract {
inline void offline_policy()
{
    using sp = lt::settings_pack;
    ito::native::Offline session(ITO_LT_MAX_QUEUE);
    auto const settings = session.backend.get_settings();
    verify_closed_settings(settings, session.backend.get_ip_filter());
    verify(!session.backend.is_listening() && !session.backend.listen_port()
           && !session.backend.ssl_listen_port() && !session.backend.is_dht_running()
           && session.backend.get_torrents().empty(), "unexpected offline session activity");
    verify(settings.get_int(sp::disk_io_write_mode) == sp::enable_os_cache,
           "open session inherited per-piece write-through");
    verify(settings.get_int(sp::alert_mask) == 0, "unexpected alert source");
}

inline void lost_alerts()
{
    ito::native::Offline session(1);
    auto& alerts = session.alerts;
    auto& backend = session.backend;
    for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i)
        verify(alerts.post(backend) == ITO_LT_OK, "stats request failed");
    verify(alerts.post(backend) == ITO_LT_BUSY, "unbounded posts");
    verify(backend.get_settings().get_int(lt::settings_pack::alert_queue_size) == 1,
           "upstream threshold changed");

    ito_lt_batch batch{};
    ito_lt_alert record{};
    uint64_t expected = 1;
    bool dropped = false;
    do {
        verify(alerts.poll(backend, &record, 1, batch) == ITO_LT_OK, "failed loss page");
        verify(batch.count == 1 && batch.loss_epoch == 1 && batch.more <= 1,
               "lost batch appeared complete");
        verify(alerts.post(backend) == ITO_LT_FAILED, "posting after loss");
        verify(record.sequence == expected++ && record.payload_bytes == 0 && !record.reserved,
               "invalid ordered notice");
        if (record.kind == ITO_LT_DROPPED) {
            verify(record.sequence > 1 && !batch.more, "loss must follow the first page");
            dropped = true;
        } else {
            verify(record.kind == ITO_LT_STATS && batch.more, "missing trailing loss notice");
        }
    } while (batch.more);
    verify(dropped, "no upstream drop");
    verify(alerts.poll(backend, &record, 1, batch) == ITO_LT_OK
           && !batch.count && !batch.more && batch.loss_epoch == 1, "lost epoch was cleared");
    verify(alerts.post(backend) == ITO_LT_FAILED, "drain silently reactivated posting");

    // Simulate an already queued upstream burst completing after retirement.
    // No bridge request is accepted to manufacture these late notifications.
    for (unsigned i = 0; i < 8; ++i) backend.post_session_stats();
    backend.get_settings();
    std::array<ito_lt_alert, ITO_LT_MAX_PAGE> late{};
    verify(alerts.poll(backend, late.data(), contract::abi_length(late.size()), batch) == ITO_LT_OK
           && batch.count > 1 && !batch.more && batch.loss_epoch == 2,
           "second loss was hidden");
    verify(late.front().sequence == expected && late[batch.count - 1].kind == ITO_LT_DROPPED
           && alerts.post(backend) == ITO_LT_FAILED, "late samples reset the retired stream");
}

inline void owned_pages()
{
    ito::native::Offline session(ITO_LT_MAX_QUEUE);
    auto& alerts = session.alerts;
    auto& backend = session.backend;
    for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i)
        verify(alerts.post(backend) == ITO_LT_OK, "post at capacity");
    verify(backend.get_settings().get_int(lt::settings_pack::alert_queue_size) == ITO_LT_MAX_QUEUE,
           "queue limit changed");
    ito_lt_batch batch{};
    ito_lt_alert first{};
    verify(alerts.poll(backend, &first, 1, batch) == ITO_LT_OK
           && batch.count == 1 && batch.more == 1 && !batch.loss_epoch, "missing first page");
    verify(alerts.post(backend) == ITO_LT_OK && alerts.post(backend) == ITO_LT_BUSY,
           "undelivered copies escaped request budget");

    // Recycle upstream storage before reading the rest of the owned batch.
    backend.get_settings();
    {
        std::vector<lt::alert*> discarded;
        backend.pop_alerts(&discarded);
        verify(!discarded.empty(), "missing second native batch");
    }
    std::array<ito_lt_alert, ITO_LT_MAX_PAGE> tail{};
    verify(alerts.poll(backend, tail.data(), contract::abi_length(tail.size()), batch) == ITO_LT_OK
           && batch.count == ITO_LT_MAX_REQUESTS - 1 && !batch.more && !batch.loss_epoch,
           "native storage invalidated pending copies");
    for (uint32_t i = 0; i < batch.count; ++i)
        verify(tail[i].sequence == i + 2 && tail[i].kind == ITO_LT_STATS
               && !tail[i].payload_bytes && !tail[i].reserved, "damaged alert copy");
    verify(first.sequence == 1 && first.kind == ITO_LT_STATS, "prior page was overwritten");
}
}
