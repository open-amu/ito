// Every v2 file can end in a short block. A single receive can hold far
// more writes than its size divided by the ordinary block width.
#pragma once

#include "receive.hpp"
#include "../../../cpp/disk/pressure.hpp"
#include <libtorrent/hasher.hpp>

namespace contract::torrent {
namespace receive {
enum class Stop { drain, pause, cancel };

inline void short_pieces(Stop stop)
{
    using namespace std::chrono;
    using ito::native::disk::DownloadPressure;
    constexpr int count = 96;
    std::string raw = "d4:infod9:file treed";
    for (int i = 0; i < count; ++i) {
        auto const byte = static_cast<char>(i);
        raw += "3:" + std::to_string(i + 100)
            + "d0:d6:lengthi1e11:pieces root32:" + lt::hasher256(&byte, 1).final().to_string() + "ee";
    }
    raw += "e12:meta versioni2e4:name1:x12:piece lengthi16384eee";
    auto params = ito::native::torrent::admission(ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(raw.data()), contract::abi_length(raw.size())));
    verify(params.ti && params.ti->num_pieces() == count, "missing short v2 pieces");
    params.file_priorities.assign(params.ti->num_files(), lt::default_priority);
    params.flags &= ~(lt::torrent_flags::upload_mode | lt::torrent_flags::default_dont_download);
    Receiver receiver;
    auto const handle = receiver.backend.add_torrent(params);
    receiver.until([&] {
        return receiver.backend.listen_port() && handle.status({}).state == lt::torrent_status::downloading;
    }, "short v2 receiver not ready");
    receiver.disk.statistics();
    lt::io_context context;
    lt::tcp::socket socket(context);
    socket.connect({lt::make_address("127.0.0.1"), receiver.backend.listen_port()});
    auto wire = "\x13" "BitTorrent protocol" + std::string(8, '\0')
        + handle.info_hashes().get_best().to_string() + std::string(20, 'v')
        + std::string("\0\0\0\x0d\x05", 5) + std::string(count / 8, '\xff')
        + std::string("\0\0\0\x01\x01", 5);
    for (int i = 0; i < count; ++i) {
        wire += std::string("\0\0\0\x0a\x07\0\0\0", 8) + static_cast<char>(i)
            + std::string(4, '\0') + static_cast<char>(i);
    }
    boost::asio::write(socket, boost::asio::buffer(wire));
    auto const deadline = steady_clock::now() + seconds(8);
    while (!receiver.disk.statistics().throttles) {
        verify(!receiver.disk.failed() && steady_clock::now() < deadline, "short pieces never throttled");
        std::this_thread::yield();
    }
    // Fence the network thread. No disk callback can complete before we
    // return the first ticket. Each of these blocks schedules a hash.
    receiver.backend.get_torrents();
    constexpr auto mark = DownloadPressure::watermark;
    auto const held = receiver.disk.statistics();
    verify(held.queued + held.jobs == mark, "short pieces exceeded the receive watermark");
    if (stop == Stop::cancel) {
        ito_lt_request first{};
        do {
            verify(steady_clock::now() < deadline
                   && receiver.disk.poll(first, receiver.bytes.data()) == ITO_LT_OK,
                   "missing short piece at cancellation");
        } while (!first.ticket);
        receiver.disk.cancel();
        verify(first.kind == ITO_LT_WRITE
               && receiver.disk.complete(first.ticket, 1, nullptr, 0) == ITO_LT_STALE,
               "late short piece completion accepted");
        while (!receiver.disk.idle()) {
            verify(steady_clock::now() < deadline, "cancelled download did not drain");
            std::this_thread::yield();
        }
        receiver.backend.get_torrents();
        auto const cancelled = receiver.disk.statistics();
        verify(cancelled.jobs == mark && !cancelled.queued && cancelled.write_bytes == 1
               && !cancelled.read_bytes, "cancellation restarted a parked receive");
        return;
    }
    auto const paused = stop == Stop::pause;
    if (paused) {
        handle.pause();
        auto const status = handle.status({});
        verify(!status.num_peers && (status.flags & lt::torrent_flags::paused),
               "pause retained a blocked connection");
    }
    int const expected = paused ? int(mark / 2) : count;
    int writes = 0;
    int reads = 0;
    while (reads != expected || !receiver.disk.idle() || (!paused && !handle.status({}).is_seeding)) {
        verify(steady_clock::now() < deadline, "short pieces did not resume");
        // A loopback write may be split between kernel reads. Hold the
        // second batch too, so even a split must reach the same mark.
        if (!paused && reads == int(mark / 2) && writes == reads) {
            if (receiver.disk.statistics().throttles < 2) {
                std::this_thread::yield();
                continue;
            }
            receiver.backend.get_torrents();
            auto const again = receiver.disk.statistics();
            verify(again.queued + again.jobs == 2 * mark, "second receive ignored the watermark");
        }
        ito_lt_request job{};
        auto& bytes = receiver.bytes;
        verify(receiver.disk.poll(job, bytes.data()) == ITO_LT_OK, "short piece disk poisoned");
        if (!job.ticket) {
            std::this_thread::yield();
            continue;
        }
        bool const read = job.kind == ITO_LT_READ;
        if (job.kind != ITO_LT_FLUSH) {
            verify(job.length == 1 && job.offset == uint64_t(reads) * ITO_LT_BLOCK,
                   "wrong short piece or out of order");
            if (read) {
                verify(writes == reads + 1, "short hash did not follow its write");
                bytes[0] = static_cast<uint8_t>(reads++);
            } else {
                verify(job.kind == ITO_LT_WRITE && writes == reads && bytes[0] == writes,
                       "lost or duplicate short piece");
                ++writes;
            }
        }
        verify(receiver.disk.complete(job.ticket, 1, read ? bytes.data() : nullptr, read ? 1 : 0)
               == ITO_LT_OK, "short piece completion rejected");
    }
    receiver.backend.get_torrents();
    auto const drained = receiver.disk.statistics();
    verify(writes == expected && !receiver.disk.clear_epoch() && drained.queue_peak <= mark + unsigned(paused)
           && drained.throttles >= (paused ? 1u : 2u),
           "short piece burst broke the disk bound");
    if (paused)
        verify(!handle.have_piece(lt::piece_index_t{expected}) && !handle.status({}).num_peers,
               "a disconnected peer revived its input");
}
}

inline void one_receive_pauses_between_short_v2_pieces_and_resumes_in_order()
{
    receive::short_pieces(receive::Stop::drain);
}

inline void pausing_or_cancelling_discards_the_unread_suffix()
{
    receive::short_pieces(receive::Stop::pause);
    receive::short_pieces(receive::Stop::cancel);
}
}
