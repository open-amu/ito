// libtorrent 2.0.16 does not accrue credit for a channel with no queued
// request. Keep the normal rate, scheduler and per-connection accounting.
#include "startup.hpp"
#include "rates.hpp"
#include <libtorrent/aux_/bandwidth_manager.hpp>
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <future>
#include <stdexcept>

namespace ito::native::torrent {
namespace {
using Channel = lt::aux::bandwidth_channel;
constexpr auto download = lt::peer_connection::download_channel;
constexpr auto upload = lt::peer_connection::upload_channel;

// The owner waits for this single operation. No channel, connection or
// other borrowed libtorrent object escapes the network thread.
template <class Work>
void on_network(lt::session& backend, Work work)
{
    std::packaged_task<void()> apply([session = backend.native_handle(), work] {
        if (!session) throw std::runtime_error("missing bandwidth owner");
        work(*session);
    });
    auto done = apply.get_future();
    lt::post(backend.get_context(), [task = std::move(apply)]() mutable { task(); });
    done.get();
}

int allowance(int rate)
{
    // need_queueing retains one second before issuing an immediate grant.
    // Keep the stock scheduler when half a second cannot cover one block.
    auto const bytes = int64_t(rate) * 3 / 2;
    return rate / 2 >= ITO_LT_BLOCK && bytes < Channel::inf ? int(bytes) : 0;
}

void offer(lt::aux::session_impl& session, lt::peer_class* group, int down, int up)
{
    if (!group || group->channel[download].throttle() != down
        || group->channel[upload].throttle() != up || down < 0 || up < 0)
        throw std::runtime_error("unverified startup rates");
    // A pending inbound handshake can predate torrent admission. Never
    // top up a live class or interfere with an existing request.
    if (session.num_connections() || session.get_bandwidth_manager(download)->queue_size()
        || session.get_bandwidth_manager(upload)->queue_size()
        || (down && group->channel[download].quota_left())
        || (up && group->channel[upload].quota_left())) return;
    // quota_left() reports INT_MAX for a bypassed channel. It has no
    // startup credit of its own and must not suppress the finite side.
    if (down) group->channel[download].return_quota(allowance(down));
    if (up) group->channel[upload].return_quota(allowance(up));
}

void discard(lt::aux::session_impl& session, lt::peer_class& global, int direction)
{
    // With no live peers all remaining requests are disconnecting. Settle
    // their partial refunds now, before discarding the old grant. Passing
    // zero elapsed time cannot accrue another tick of bandwidth.
    auto& manager = *session.get_bandwidth_manager(direction);
    if (manager.queue_size()) manager.update_quotas(lt::milliseconds{0});
    if (manager.queue_size()) throw std::runtime_error("pending peer bandwidth");
    auto& channel = global.channel[direction];
    if (!channel.throttle()) return;
    // A returned quota can exceed int. Normalize before quota_left narrows
    // to int, then consume only a positive balance and preserve any debt.
    channel.update_quota(0);
    channel.use_quota(channel.quota_left());
}
}

void StartupQuota::swarm(lt::session& backend, lt::torrent_handle const& handle, int down, int up)
{
    on_network(backend, [handle, down, up](lt::aux::session_impl& session) {
        auto const torrent = handle.native_handle();
        if (down <= 0 || up <= 0 || !torrent || &torrent->session() != &session
            || torrent->peer_class() == lt::session::global_peer_class_id)
            throw std::runtime_error("missing swarm bandwidth class");
        offer(session, session.peer_classes().at(torrent->peer_class()), down, up);
    });
}

void StartupQuota::configure(lt::session& backend, ito_lt_transport previous, ito_lt_transport next)
{
    bool const first = next.connections && !used_;
    bool const down = !next.connections || !previous.connections || next.download < previous.download;
    bool const up = !next.connections || !previous.connections || next.upload < previous.upload;
    if (!first && !down && !up) return;
    if (first) used_ = true;
    on_network(backend, [first, down, up, next](lt::aux::session_impl& session) {
        auto* global = session.peer_classes().at(lt::session::global_peer_class_id);
        if (!global) throw std::runtime_error("missing global bandwidth class");
        if (first) return offer(session, global, rates::throttle(next.download), rates::throttle(next.upload));
        if (session.num_connections()) throw std::runtime_error("live peer during rate change");
        if (down) discard(session, *global, download);
        if (up) discard(session, *global, upload);
    });
}
}
