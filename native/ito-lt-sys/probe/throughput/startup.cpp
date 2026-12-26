// The channels are internal to the pinned library. Touch them only on the
// network thread, and mirror the allowance independently of the bridge.
#include "startup.hpp"
#include "../fixture/network.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/aux_/bandwidth_manager.hpp>
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/disabled_disk_io.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <cstdint>
#include <filesystem>
#include <future>
#include <iostream>

namespace throughput {
namespace {
using Channel = lt::aux::bandwidth_channel;
constexpr int block = lt::default_block_size;

template <class Work>
void on_channels(lt::session& session, lt::torrent_handle const& handle, Work work)
{
    std::packaged_task<void()> apply([owner = session.native_handle(), handle, work] {
        auto const torrent = handle.native_handle();
        // A live peer may already have a queued request or a balance.
        if (!owner || !torrent || owner->num_connections())
            throw std::runtime_error("late start credit");
        auto* group = owner->peer_classes().at(torrent->peer_class());
        if (!group || torrent->peer_class() == lt::session::global_peer_class_id)
            throw std::runtime_error("missing bandwidth class");
        work(group->channel[lt::peer_connection::download_channel],
             group->channel[lt::peer_connection::upload_channel]);
    });
    auto done = apply.get_future();
    lt::post(session.get_context(), [task = std::move(apply)]() mutable { task(); });
    done.get();
}

void offer(Channel& channel, int rate)
{
    // The limiter keeps one second in reserve before it grants immediately.
    auto const bytes = std::int64_t(rate) * 3 / 2;
    if (channel.throttle() != rate || channel.quota_left() || rate / 2 < block || bytes >= Channel::inf)
        throw std::runtime_error("unexpected start balance");
    channel.return_quota(static_cast<int>(bytes));
}

void ensure(bool ok, char const* message)
{
    if (!ok) throw std::runtime_error(message);
}
}

void offer_start(lt::session& session, lt::torrent_handle const& handle, Limits rates)
{
    if (!rates.upload && !rates.download) return;
    on_channels(session, handle, [rates](Channel& down, Channel& up) {
        if (rates.download) offer(down, rates.download);
        if (rates.upload) offer(up, rates.upload);
    });
}

// No peer ever connects, so nothing but the assertions consumes a balance.
int startup_check()
try {
    auto params = probe::loopback(probe::Role::client);
    params.disk_io_constructor = lt::disabled_disk_io_constructor;
    lt::session session(std::move(params));
    auto add = [&](char digit, Limits rates) {
        lt::add_torrent_params torrent;
        torrent.info_hashes.v1.assign(std::string(lt::sha1_hash::size(), digit));
        torrent.save_path = std::filesystem::current_path().u8string();
        torrent.flags = lt::torrent_flags::upload_mode;
        torrent.upload_limit = rates.upload;
        torrent.download_limit = rates.download;
        return session.add_torrent(torrent);
    };
    Limits const capped{rate, rate};
    auto const stock = add('1', capped);
    on_channels(session, stock, [](Channel& down, Channel& up) {
        ensure(down.need_queueing(block) && up.need_queueing(block), "stock limiter granted the first block");
    });
    auto const primed = add('2', capped);
    offer_start(session, primed, capped);
    on_channels(session, primed, [](Channel& down, Channel& up) {
        for (int bytes = 0; bytes < length; bytes += block)
            ensure(!down.need_queueing(block) && !up.need_queueing(block), "payload waits for the limiter");
    });
    try {
        offer_start(session, primed, capped);
    } catch (std::runtime_error const&) {
        offer_start(session, add('3', {0, 0}), {0, 0});
        return 0;
    }
    throw std::runtime_error("credit offered twice");
} catch (std::exception const& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
}
