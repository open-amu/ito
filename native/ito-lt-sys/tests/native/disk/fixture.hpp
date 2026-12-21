// Drive libtorrent's disk vtable directly, keeping the host and network
// thread deterministic while the real disk worker runs independently.
#pragma once

#include "../../../cpp/disk/disk.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/file_storage.hpp>
#include <libtorrent/peer_request.hpp>
#include <libtorrent/performance_counters.hpp>
#include <libtorrent/session_params.hpp>
#include <array>
#include <chrono>
#include <stdexcept>
#include <thread>

namespace contract::disk {
constexpr int block = ITO_LT_BLOCK;
constexpr lt::piece_index_t first{0};
constexpr lt::piece_index_t last{1};

inline void verify(bool condition, char const* message)
{
    if (!condition) throw std::runtime_error(message);
}

inline lt::file_storage padded()
{
    lt::file_storage layout;
    layout.add_file("tree/first", block + 7);
    layout.add_file("tree/pad", block - 7, lt::file_storage::flag_pad_file);
    layout.add_file("tree/last", 9);
    layout.set_piece_length(block * 2);
    layout.set_num_pieces(2);
    return layout;
}

struct Fixture {
    lt::io_context network;
    lt::session_params params;
    lt::counters counters;
    ito::native::ManagedDisk host;
    std::unique_ptr<lt::disk_interface> disk;
    lt::storage_holder storage;
    std::array<uint8_t, block> data{};
    uint64_t previous = 0;

    explicit Fixture(lt::file_storage const& layout = padded(), bool check = true)
    {
        host.configure(params);
        disk = params.disk_io_constructor(network, params.settings, counters);
        storage = attach(layout);
        if (check) {
            disk->async_check_files(storage, nullptr, {}, [](auto status, auto const& error) {
                verify(status == lt::status_t::no_error && !error, "fresh storage rejected");
            });
            next();
            verify(host.checked() && host.idle() && !host.failed(), "initial state");
        }
    }

    lt::storage_holder attach(lt::file_storage const& layout)
    {
        return disk->new_torrent({layout, nullptr, "", lt::storage_mode_sparse, {}, {}}, {});
    }

    void next()
    {
        verify(network.run_one_for(std::chrono::seconds(5)) == 1, "missing network completion");
    }

    void empty()
    {
        ito_lt_request request{1, 2, 3, 4};
        verify(host.poll(request, data.data()) == ITO_LT_OK && !request.ticket && !request.kind
               && !request.offset && !request.length, "poll duplicated or invented a request");
    }

    void retired()
    {
        ito_lt_request request{7, 8, 9, 10};
        verify(host.poll(request, data.data()) == ITO_LT_FAILED && request.ticket == 7,
               "failed session published new work");
    }

    uint64_t take(uint32_t kind, uint64_t offset, uint32_t length)
    {
        using namespace std::chrono;
        auto const deadline = steady_clock::now() + seconds(5);
        ito_lt_request request{};
        do {
            verify(host.poll(request, data.data()) == ITO_LT_OK, "request poll failed");
            verify(steady_clock::now() < deadline, "request deadline");
            if (!request.ticket) std::this_thread::yield();
        } while (!request.ticket);
        verify(!host.idle() && request.ticket > previous && request.kind == kind
               && request.offset == offset && request.length == length, "incorrect request");
        previous = request.ticket;
        empty();
        return request.ticket;
    }

    void supply(uint64_t offset, std::string const& bytes, uint32_t kind = ITO_LT_READ)
    {
        auto const ticket = take(kind, offset, bytes.size());
        verify(host.complete(ticket, 1, reinterpret_cast<uint8_t const*>(bytes.data()),
                             bytes.size()) == ITO_LT_OK, "valid read rejected");
    }

    void acknowledge(uint32_t kind, uint64_t offset = 0, uint32_t length = 0)
    {
        auto const ticket = take(kind, offset, length);
        verify(host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "acknowledgment rejected");
    }
};
}
