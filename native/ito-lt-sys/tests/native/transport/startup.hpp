// Inspect the actual 2.0.16 channels on their owner thread. Both fixtures
// leave every IP blocked so no handshake can consume the observed balance.
#pragma once

#include "../torrent/fixture.hpp"
#include "../../../cpp/torrent/source.hpp"
#include "../../../cpp/torrent/transport.hpp"
#include <libtorrent/aux_/bandwidth_manager.hpp>
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <future>

namespace contract::torrent::startup {
using namespace ito::native::torrent;
constexpr auto down = lt::peer_connection::download_channel;
constexpr auto up = lt::peer_connection::upload_channel;
constexpr int maximum = 1431655764;

struct Fixture {
    ito::native::ManagedDisk disk;
    PeerTransport network;
    lt::session backend;
    Transport transport;
    Source source;

    explicit Fixture(PeerTransport peers)
        : network(std::move(peers)), backend(network.settings(disk, 128))
    {
        if (!network.loopback()) {
            network.activate(backend);
            transport.register_identity(backend);
            Transport::initialize(backend);
        }
    }
    ~Fixture() { disk.cancel(); }

    uint32_t add()
    {
        bool const magnet = network.loopback();
        auto const data = magnet ? "magnet:?xt=urn:btih:" + std::string(40, '4') : metadata();
        return source.add(backend, network, disk, magnet, reinterpret_cast<uint8_t const*>(data.data()),
                          static_cast<uint32_t>(data.size()));
    }

    void configure(ito_lt_transport expected)
    {
        auto const& handle = source.handle();
        verify(transport.configure(backend, handle, expected) == ITO_LT_OK, "rate change failed");
        ito_lt_transport actual{};
        verify(transport.inspect(backend, handle, actual) == ITO_LT_OK
               && actual.connections == expected.connections && actual.download == expected.download
               && actual.upload == expected.upload, "rate change altered the grant");
    }

    template <class Work>
    void inspect(Work work)
    {
        std::packaged_task<void()> check([session = backend.native_handle(), handle = source.handle(), work] {
            auto const torrent = handle.native_handle();
            verify(session && torrent && !session->num_connections(), "unexpected live peer");
            auto& classes = session->peer_classes();
            auto* global = classes.at(lt::session::global_peer_class_id);
            auto* local = classes.at(torrent->peer_class());
            verify(global && local, "missing bandwidth class");
            work(*session, *global, *local);
        });
        auto done = check.get_future();
        lt::post(backend.get_context(), [task = std::move(check)]() mutable { task(); });
        done.get();
        verify(!network.granted() && !disk.upload().status().enabled && !backend.is_dht_running(),
               "quota granted payload, upload or discovery");
    }

    void global_balance(int download, int upload)
    {
        inspect([=](auto&, auto& global, auto& local) {
            verify(&global == &local && global.channel[down].quota_left() == download
                   && global.channel[up].quota_left() == upload, "unexpected managed balance");
        });
    }
};

inline void only_the_swarm_class_gets_one_initial_credit_before_connecting()
{
    for (auto mode : {loopback::Mode::encrypted, loopback::Mode::plaintext}) {
        Fixture f(PeerTransport({1}, maximum, 32769, mode));
        verify(f.add() == ITO_LT_OK, "swarm setup failed");
        f.inspect([](auto&, auto& global, auto& local) {
            verify(&global != &local && !global.channel[down].throttle() && !global.channel[up].throttle(),
                   "swarm replaced global limits");
            auto& receive = local.channel[down];
            auto& send = local.channel[up];
            verify(receive.throttle() == maximum && receive.quota_left() == INT32_MAX - 1
                   && send.throttle() == 32769 && send.quota_left() == 49153, "wrong swarm startup quota");
            verify(!send.need_queueing(16384) && send.need_queueing(1) && send.quota_left() == 32769,
                   "first burst crossed the immediate grant boundary");
        });
        verify(f.add() == ITO_LT_INVALID, "second magnet accepted");
        f.network.connect(f.source.handle());
        f.inspect([](auto&, auto&, auto& local) {
            verify(local.channel[up].quota_left() == 32769, "reconnect replenished initial allowance");
        });
    }
}

inline void low_rates_and_uncapped_metadata_keep_the_original_scheduler()
{
    Fixture limited(PeerTransport({1}, 1, 32767));
    verify(limited.add() == ITO_LT_OK, "limited swarm setup failed");
    limited.inspect([](auto&, auto& global, auto& local) {
        verify(&global != &local && !local.channel[down].quota_left() && !local.channel[up].quota_left()
               && local.channel[down].need_queueing(1) && local.channel[up].need_queueing(1),
               "slow channel bypassed the scheduler");
    });
    Fixture metadata_peer(PeerTransport(1));
    verify(metadata_peer.add() == ITO_LT_OK, "metadata setup failed");
    metadata_peer.inspect([](auto&, auto& global, auto& local) {
        verify(&global == &local && !global.channel[down].throttle() && !global.channel[up].throttle(),
               "metadata installed a finite class");
    });
}

inline void reapplying_or_reopening_a_grant_cannot_mint_more_bandwidth()
{
    Fixture f(PeerTransport::tracked());
    verify(f.add() == ITO_LT_OK, "managed setup failed");
    f.configure({});
    f.global_balance(0, 0);
    ito_lt_transport const grant{4, 65536, 32768};
    f.configure(grant);
    f.global_balance(98304, 49152);
    f.inspect([](auto&, auto& global, auto&) {
        verify(!global.channel[down].need_queueing(32768), "first request queued");
    });
    f.configure(grant);
    f.global_balance(65536, 49152);
    f.configure({3, 131072, 32768});
    f.global_balance(65536, 49152);
    f.configure({3, 32768, 32768});
    f.global_balance(0, 49152);
    f.configure({});
    f.global_balance(0, 0);
    f.configure(grant);
    f.global_balance(0, 0);
}

inline void a_free_direction_preserves_the_other_allowance()
{
    constexpr uint32_t unlimited = ITO_LT_UNLIMITED_RATE;
    {
        Fixture f(PeerTransport::tracked());
        verify(f.add() == ITO_LT_OK, "unlimited setup failed");
        f.configure({4, unlimited, unlimited});
        f.global_balance(INT32_MAX, INT32_MAX);
        f.configure({4, 32768, 32768});
        f.global_balance(0, 0);
    }
    for (bool free_upload : {false, true}) {
        Fixture f(PeerTransport::tracked());
        verify(f.add() == ITO_LT_OK, "asymmetric setup failed");
        ito_lt_transport const grant{4, free_upload ? 32768u : unlimited, free_upload ? unlimited : 32768u};
        f.configure(grant);
        f.global_balance(free_upload ? 49152 : INT32_MAX, free_upload ? INT32_MAX : 49152);
        f.inspect([=](auto& session, auto& global, auto&) {
            auto& limited = global.channel[free_upload ? down : up];
            auto& bypass = global.channel[free_upload ? up : down];
            lt::peer_class_set peer;
            peer.add_class(session.peer_classes(), lt::session::global_peer_class_id);
            lt::aux::bandwidth_channel* channel = nullptr;
            auto const skip = session.copy_pertinent_channels(peer, free_upload ? up : down, &channel, 1);
            auto const count = session.copy_pertinent_channels(peer, free_upload ? down : up, &channel, 1);
            peer.remove_class(session.peer_classes(), lt::session::global_peer_class_id);
            verify(!bypass.throttle() && !skip && count == 1 && channel == &limited && limited.throttle() == 32768
                   && !limited.need_queueing(16384), "incorrect asymmetric throttle");
        });
        f.configure(grant);
        f.global_balance(free_upload ? 32768 : INT32_MAX, free_upload ? INT32_MAX : 32768);
        f.configure({4, unlimited, unlimited});
        f.global_balance(INT32_MAX, INT32_MAX);
        f.configure({4, 65536, 65536});
        f.global_balance(0, 0);
        f.configure({4, unlimited, unlimited});
        f.configure({});
        f.global_balance(0, 0);
        f.configure({4, 65536, 65536});
        f.global_balance(0, 0);
    }
}

struct Disconnecting final : lt::aux::bandwidth_socket {
    bool closed = false;
    bool cancelled = false;
    int callbacks = 0;
    bool is_disconnecting() const override { return closed; }
    void assign_bandwidth(int channel, int bytes) override
    {
        cancelled = closed && channel == down && !bytes;
        ++callbacks;
    }
};

inline void withdrawal_settles_disconnected_requests_before_reopening(bool unlimited_upload)
{
    Fixture f(PeerTransport::tracked());
    verify(f.add() == ITO_LT_OK, "refund setup failed");
    f.configure({1, 16384, unlimited_upload ? ITO_LT_UNLIMITED_RATE : uint32_t(maximum)});
    f.global_balance(0, unlimited_upload ? INT32_MAX : INT32_MAX - 1);
    auto const peer = std::make_shared<Disconnecting>();
    f.inspect([peer](auto& session, auto& global, auto&) {
        auto* channel = &global.channel[down];
        auto* manager = session.get_bandwidth_manager(down);
        verify(!manager->request_bandwidth(peer, 16384, 1, &channel, 1), "expected pending read");
        manager->update_quotas(lt::milliseconds{1});
        verify(manager->queued_bytes() == 16368, "missing partial assignment");
        peer->closed = true;
    });
    f.transport.withdraw(f.backend);
    f.global_balance(0, 0);
    f.inspect([peer](auto& session, auto&, auto&) {
        verify(!session.get_bandwidth_manager(down)->queue_size() && peer->callbacks == 1 && peer->cancelled,
               "old request still owns quota");
    });
    f.configure({1, 65536, 65536});
    f.global_balance(0, 0);
}
}
