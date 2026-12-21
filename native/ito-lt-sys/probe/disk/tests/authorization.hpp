// Stop must drain a private descriptor even if the host has not published it.
#pragma once

#include "fixture.hpp"
#include "../jobs.hpp"

namespace probe::tests {
inline void stop_survives_a_partial_open()
{
    Fixture test;
    auto const& root = test.workspace.root;
    // Fail the second open after the payload and directory lock were acquired.
    fs::create_directory(root / "boundary.bin");
    try {
        test.host.authorize(root, lt::file_index_t{1});
        require(false, "authorized partial open");
    } catch (std::system_error const&) {}
    require(fs::is_regular_file(root / "payload.bin") && !test.workspace.locked(),
            "partial open did not unwind");
    bool stopped = false;
    test.disk->async_stop_torrent(test.storage, [&] { stopped = true; });
    test.next();
    require(stopped && test.host.snapshot().closed, "failed open stranded stop");
}

inline void stop_waits_for_authorization()
{
    stop_survives_a_partial_open();
    Workspace workspace;
    lt::io_context network;
    auto session = std::make_shared<disk::Session>();
    session->layout = std::make_unique<lt::file_storage>();
    session->layout->add_file("fixture/payload", block);
    session->layout->set_piece_length(block);
    session->layout->set_num_pieces(1);
    session->access = disk::Access::authorizing;
    auto candidate = std::make_unique<disk::Files>(workspace.root, lt::file_index_t{0});
    require(workspace.locked(), "missing provisional directory lock");

    bool completed = false;
    disk::Jobs jobs(network, session);
    jobs.submit(lt::storage_index_t{}, {disk::Work::stop, {}, [&](auto const& error) {
        require(!error && !workspace.locked(), "stop preceded provisional close");
        completed = true;
    }, {}});

    // Wait for the worker itself to reach the fence. Always resolve the open
    // attempt before asserting so a failed test can still join the worker.
    std::unique_lock lock(session->gate);
    bool const waiting = session->authorization.wait_for(lock, std::chrono::seconds(5), [&] {
        return session->access == disk::Access::cancelling && session->facts.sealed;
    });
    lock.unlock();
    bool const published = session->finish_authorization(std::move(candidate));
    require(waiting && !published && !workspace.locked(), "sealed authorization escaped");
    require(network.run_one_for(std::chrono::seconds(5)) && completed, "missing stop");
    lock.lock();
    require(!session->files && session->access == disk::Access::denied
            && session->facts.closed && !session->facts.pending && !session->facts.failures,
            "stop did not drain provisional handles");
    lock.unlock();
}
}
