// Exercise the real alert queue on its owner thread. No host interface
// or free port is needed to model the boundary between two attempts.
#pragma once

#include "endpoint.hpp"
#include "../torrent/collection.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <future>

namespace contract::listener_test {
using Operation = lt::operation_t;
using Socket = lt::socket_type_t;

inline void inject(lt::session& backend, lt::address address, int port,
                   Socket socket = Socket::tcp, Operation op = Operation::sock_bind,
                   lt::error_code error = boost::asio::error::address_in_use,
                   bool session_failure = false)
{
    std::packaged_task<void()> post([=, session = backend.native_handle()] {
        auto& queue = session->alerts();
        queue.emplace_alert<lt::listen_failed_alert>("", address, port, op, error, socket);
        if (session_failure) queue.emplace_alert<lt::session_error_alert>(error, "session");
    });
    auto done = post.get_future();
    lt::post(backend.get_context(), [task = std::move(post)]() mutable { task(); });
    done.get();
}

inline void an_old_bind_error_cannot_certify_a_replacement()
{
    using namespace contract::torrent;
    auto request = dual_listener();
    request.interface_index = UINT32_MAX; // Valid input, no matching assignment.
    for (bool stale : {false, true}) {
        uint64_t owner = 0;
        verify(ito_lt_torrent_open_trackers(128, &owner) == ITO_LT_OK
               && load(owner, metadata()) == ITO_LT_OK
               && ito_lt_torrent_tracker_route(owner, 4, 128, 256, 1) == ITO_LT_OK,
               "failed to install initial route");
        if (stale) {
            CollectionProbe::upstream(owner, [&](lt::session& backend) {
                inject(backend, lt::address_v4(request.address), int(request.port));
            });
        }
        ito_lt_route closed{};
        verify(ito_lt_torrent_listen_route(owner, 4, 128, 256, 1, request) == ITO_LT_FAILED
               && ito_lt_torrent_inspect_route(owner, &closed) == ITO_LT_OK
               && !closed.transport.connections && !closed.protocols && !closed.listener.port,
               "unsatisfied listener retained its predecessor");
        auto const next = ito_lt_torrent_tracker_route(owner, 4, 128, 256, 1);
        verify(ito_lt_torrent_close(owner) == ITO_LT_OK, "failed to join after refused listener");
        uint32_t const expected = stale ? ITO_LT_FAILED : ITO_LT_OK;
        verify(next == expected,
               "old bind alert excused or clean interface loss killed the writer");
    }
}

inline void only_one_expected_bind_failure_per_family_survives_rollback()
{
    using namespace ito::native::torrent;
    using Batch = Observations::Batch;
    ito::native::Offline worker(128);
    ito::native::ManagedDisk disk;
    Source source;
    Observations observations;
    auto& backend = worker.backend;
    observations.verify_startup(backend, source, disk);
    auto const bound = contract::torrent::dual_listener();
    auto const v4 = lt::address_v4(bound.address);
    auto const v6 = tracker::binding(bound).ipv6;
    int const port = int(bound.port);
    auto const busy = boost::asio::error::address_in_use;
    auto const batch = [&] { return observations.collect(backend, source, disk, &bound); };

    inject(backend, v4, port, Socket::tcp, Operation::sock_listen);
    inject(backend, lt::address_v6(v6), port, Socket::utp);
    verify(batch() == Batch::changed, "the two families must be independent");
    inject(backend, v4, port);
    verify(observations.collect(backend, source, disk) == Batch::failed,
           "late reply borrowed an earlier rollback");
    inject(backend, v4, port + 1);
    verify(batch() == Batch::failed, "another port accepted");
    inject(backend, lt::address_v4(bound.address + 1), port);
    verify(batch() == Batch::failed, "another IPv4 address accepted");
    inject(backend, lt::address_v6(v6, 1), port);
    verify(batch() == Batch::failed, "scoped IPv6 address accepted");
    inject(backend, v4, port, Socket::tcp, Operation::sock_bind, busy, true);
    verify(batch() == Batch::failed, "bind failure hid a session error");
    for (auto op : {Operation::sock_open, Operation::sock_accept, Operation::getname}) {
        inject(backend, v4, port, Socket::tcp, op);
        verify(batch() == Batch::failed, "unrelated operation accepted");
    }
    inject(backend, v4, port, Socket::tcp_ssl);
    verify(batch() == Batch::failed, "another transport accepted");
    inject(backend, v4, port, Socket::utp, Operation::sock_listen);
    verify(batch() == Batch::failed, "UDP listen failure accepted");
    inject(backend, v4, port, Socket::tcp, Operation::sock_bind, boost::asio::error::no_buffer_space);
    verify(batch() == Batch::failed, "resource failure treated as a busy port");
    inject(backend, v4, port, Socket::tcp, Operation::sock_bind, boost::asio::error::access_denied);
#ifdef _WIN32
    verify(batch() == Batch::changed, "Windows exclusive bind conflict killed the writer");
#else
    verify(batch() == Batch::failed, "permission error treated as a busy port");
#endif
    inject(backend, v4, port, Socket::tcp, Operation::sock_bind,
           boost::system::errc::make_error_code(boost::system::errc::address_not_available));
    verify(batch() == Batch::changed, "address loss killed the writer");
    for (auto address : {lt::address(v4), lt::address(lt::address_v6(v6))}) {
        inject(backend, address, port);
        inject(backend, address, port, Socket::utp);
        verify(batch() == Batch::failed, "same family failed twice in one attempt");
    }
}
}
