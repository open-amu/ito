// Exercise the same session and source admission as a managed owner.
// A read is observational. Drift must not be repaired or echoed as proof.
#pragma once

#include "../torrent/fixture.hpp"
#include "../../../cpp/torrent/source.hpp"
#include "../../../cpp/torrent/transport.hpp"
#include <libtorrent/torrent.hpp>
#include <libtorrent/torrent_status.hpp>

namespace contract::torrent {
inline void tracker_identity_rejects_send_limit_drift()
{
    using namespace ito::native::torrent;
    using sp = lt::settings_pack;
    ito::native::ManagedDisk disk;
    auto peers = PeerTransport::tracked();
    lt::session backend(peers.settings(disk, 128));
    peers.activate(backend);
    Transport transport;
    transport.register_identity(backend);
    ito_lt_identity identity{};
    auto const policy = backend.get_settings();
    verify(transport.identify(backend, identity)
           && policy.get_int(sp::send_buffer_low_watermark) == 2 * ITO_LT_BLOCK
           && policy.get_int(sp::send_buffer_watermark) == 2 * ITO_LT_BLOCK
           && policy.get_int(sp::max_allowed_in_request_queue) == ITO_LT_UPLOAD_JOBS,
           "wrong initial tracker send window");
    for (auto key : {sp::send_buffer_low_watermark, sp::send_buffer_watermark,
                     sp::max_allowed_in_request_queue}) {
        sp drift;
        int const value = key == sp::send_buffer_low_watermark ? ITO_LT_BLOCK : policy.get_int(key) + 1;
        drift.set_int(key, value);
        backend.apply_settings(drift);
        verify(!transport.identify(backend, identity) && backend.get_settings().get_int(key) == value,
               "tracker send limit drift accepted or repaired");
        drift.set_int(key, policy.get_int(key));
        backend.apply_settings(drift);
        verify(transport.identify(backend, identity), "restored send limits rejected");
    }
}

inline void reject_physical_drift()
{
    using sp = lt::settings_pack;
    using ito::native::torrent::Transport;
    ito::native::ManagedDisk disk;
    ito::native::torrent::PeerTransport offline(0);
    std::optional<lt::session> session(std::in_place, offline.settings(disk, 32));
    auto& backend = *session;
    struct Cancel {
        ito::native::ManagedDisk& disk;
        ~Cancel() { disk.cancel(); }
    } cancel{disk};
    offline.activate(backend);
    Transport::initialize(backend);
    ito::native::torrent::Source source;
    auto const bytes = metadata();
    verify(source.add(backend, offline, disk, false, reinterpret_cast<uint8_t const*>(bytes.data()),
                      static_cast<uint32_t>(bytes.size())) == ITO_LT_OK, "failed drift fixture");
    auto const& handle = source.handle();
    Transport transport;
    auto const reject = [&](auto alter, ito_lt_transport request = {4, 128, 64}) {
        verify(transport.configure(backend, handle, request) == ITO_LT_OK, "failed drift setup");
        alter();
        ito_lt_transport actual{19, 23, 29};
        for (unsigned repeat = 0; repeat < 2; ++repeat)
            verify(transport.inspect(backend, handle, actual) == ITO_LT_FAILED
                   && actual.connections == 19 && actual.download == 23 && actual.upload == 29,
                   "inspection accepted or repaired a physical mismatch");
        verify(transport.configure(backend, handle, {5, 128, 64}) == ITO_LT_FAILED,
               "opened with incomplete physical evidence");
        verify(!backend.get_settings().get_bool(sp::enable_outgoing_tcp), "failed assignment left TCP on");
        verify(transport.configure(backend, handle, {}) == ITO_LT_OK, "could not withdraw");
    };

    for (auto address : {"198.51.100.137", "2001:db8:ab21::44"}) {
        reject([&] {
            auto hole = backend.get_ip_filter();
            auto const ip = lt::make_address(address);
            hole.add_rule(ip, ip, 0);
            backend.set_ip_filter(hole);
        });
    }
    for (uint16_t port : {uint16_t{0}, uint16_t{443}, uint16_t{37897}, uint16_t{65535}}) {
        reject([&] {
            lt::port_filter hole;
            hole.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
            hole.add_rule(port, port, 0);
            backend.set_port_filter(hole);
        });
    }
    for (auto key : {sp::connections_limit, sp::connections_slack, sp::max_peer_recv_buffer_size,
                     sp::download_rate_limit, sp::upload_rate_limit}) {
        reject([&] {
            sp drift;
            drift.set_int(key, backend.get_settings().get_int(key) + 1);
            backend.apply_settings(drift);
        });
    }
    for (auto key : {sp::enable_outgoing_tcp, sp::enable_incoming_tcp,
                     sp::enable_outgoing_utp, sp::ssrf_mitigation}) {
        reject([&] {
            sp drift;
            drift.set_bool(key, !backend.get_settings().get_bool(key));
            backend.apply_settings(drift);
        });
    }

    for (auto key : {sp::download_rate_limit, sp::upload_rate_limit}) {
        reject([&] {
            sp drift;
            drift.set_int(key, 0);
            backend.apply_settings(drift);
        });
        reject([&] {
            auto const global = lt::session::global_peer_class_id;
            auto limits = backend.get_peer_class(global);
            (key == sp::download_rate_limit ? limits.download_limit : limits.upload_limit) = 37;
            backend.set_peer_class(global, limits);
            verify(!backend.get_settings().get_int(key), "failed to isolate unlimited channel drift");
        }, {4, ITO_LT_UNLIMITED_RATE, ITO_LT_UNLIMITED_RATE});
    }
    reject([&] { backend.set_peer_class_filter({}); });
    reject([&] {
        auto const global = lt::session::global_peer_class_id;
        auto limits = backend.get_peer_class(global);
        limits.connection_limit_factor = 150;
        backend.set_peer_class(global, limits);
    });
    reject([&] {
        // A reapplication of unchanged settings skips the callback that
        // normally updates the physical channel. Closure must fix it too.
        sp minimum;
        minimum.set_int(sp::download_rate_limit, 1);
        backend.apply_settings(minimum);
        auto const global = lt::session::global_peer_class_id;
        auto limits = backend.get_peer_class(global);
        limits.download_limit = 73;
        backend.set_peer_class(global, limits);
    });
    reject([&] {
        auto const global = lt::session::global_peer_class_id;
        lt::peer_class_type_filter drift;
        drift.disallow(lt::peer_class_type_filter::tcp_socket, global);
        backend.set_peer_class_type_filter(drift);
    });
    reject([&] {
        auto const global = lt::session::global_peer_class_id;
        auto limits = backend.get_peer_class(global);
        limits.upload_limit = 100;
        backend.set_peer_class(global, limits);
        verify(backend.get_settings().get_int(sp::upload_rate_limit) == 64,
               "test failed to isolate channel drift");
    });

    // Exercise libtorrent's actual pause-on-disk-error path on its owner
    // thread. A failed torrent must still be able to prove revocation.
    verify(transport.configure(backend, handle, {4, 128, 64}) == ITO_LT_OK, "disk error setup");
    lt::post(backend.get_context(), [handle] {
        auto const error = boost::system::errc::make_error_code(boost::system::errc::io_error);
        handle.native_handle()->handle_disk_error("read",
            {error, lt::file_index_t{0}, lt::operation_t::file_read});
    });
    auto const failed = handle.status({});
    verify(failed.errc && bool(failed.flags & lt::torrent_flags::paused), "missing disk error");
    ito_lt_transport result{13, 17, 19};
    verify(transport.inspect(backend, handle, result) == ITO_LT_FAILED && result.connections == 13,
           "error state confirmed a live transport");
    verify(transport.configure(backend, handle, {}) == ITO_LT_OK, "error state blocked withdrawal");
    verify(transport.inspect(backend, handle, result) == ITO_LT_OK
           && !result.connections && !result.download && !result.upload,
           "could not confirm closure while paused with an error");
    verify(transport.configure(backend, handle, {4, 128, 64}) == ITO_LT_FAILED
           && !backend.get_settings().get_bool(sp::enable_outgoing_tcp),
           "reopened an errored torrent");
    transport.withdraw_or_retire(session, disk, offline, handle);
    verify(session && handle.is_valid() && transport.inspect(*session, handle, result) == ITO_LT_OK,
           "a provably closed disk failure retired the backend");
    backend.set_ip_filter({});
    verify(transport.inspect(backend, handle, result) == ITO_LT_FAILED,
           "disk error masked a broken IP filter");
}
}
