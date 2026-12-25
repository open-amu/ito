// Mirror the live reader sequence with libtorrent's own deadlines and
// read_piece. A cancelled alert has no request ID, so drain it before reuse.
// Every reply is re-hashed before timing ends, as Ito does before exposure.
#include "stream.hpp"
#include "verify.hpp"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/session.hpp>
#include <iostream>
#include <vector>

namespace playback {
namespace {
using namespace std::chrono_literals;

struct Ticket {
    int pattern;
    int offset;
    Clock::time_point start;
    int64_t delay = 0;
};

void issue(lt::torrent_handle const& handle, lt::piece_index_t piece, Stream* stream = nullptr)
{
    bool const local = handle.have_piece(piece);
    require(local || stream);
    handle.set_piece_deadline(piece, 20000);
    if (local) handle.read_piece(piece);
    else stream->wait(piece);
}

void collect(lt::session& session, lt::torrent_handle const& handle, Verifier& verifier,
             int width, Ticket& first, Ticket* second = nullptr, Stream* stream = nullptr)
{
    while (!first.delay || (second && !second->delay)) {
        require(Clock::now() < first.start + 20s);
        if (stream) stream->advance(handle);
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        for (auto const* event : alerts) {
            inspect(event);
            auto const* reply = lt::alert_cast<lt::read_piece_alert>(event);
            if (!reply) continue;
            require(reply->handle == handle && !reply->error && reply->buffer && reply->size == width);
            auto const index = static_cast<int>(reply->piece);
            auto* ticket = first.offset / width == index ? &first : second;
            require(ticket && !ticket->delay && ticket->offset / width == index);
            require(verifier.matches(reply->piece, reply->buffer.get(), reply->size));
            ticket->delay = std::chrono::duration_cast<std::chrono::nanoseconds>(
                Clock::now() - ticket->start).count();
            if (ticket->pattern < 0) continue;
            auto const* cut = reply->buffer.get() + ticket->offset % width;
            for (int i = 0; i < block; ++i) require(cut[i] == expected(ticket->offset + i));
        }
        if (alerts.empty()) session.wait_for_alert(1ms);
    }
}
}

void measure(lt::session& session, lt::torrent_handle const& handle, int width, int rounds,
             int bytes, Stream* stream)
{
    std::vector<Ticket> results;
    results.reserve(5 * rounds);
    Verifier verifier(handle);
    auto const measured = Clock::now();
    for (int cycle = 0; cycle < rounds; ++cycle) {
        int const anchor = cycle * 7 % (bytes / width - 4);
        for (int pattern : {0, 1}) {
            int const piece = anchor + 3 * pattern;
            if (stream) stream->observe(handle, piece);
            Ticket ticket{pattern, piece * width, Clock::now()};
            issue(handle, lt::piece_index_t{piece}, stream);
            collect(session, handle, verifier, width, ticket, nullptr, stream);
            results.push_back(ticket);
        }
        if (stream) {
            stream->observe(handle, anchor + 1);
            stream->observe(handle, anchor + 2);
        }
        Ticket first{2, (anchor + 1) * width, Clock::now()};
        Ticket second{3, (anchor + 2) * width, first.start};
        issue(handle, lt::piece_index_t{anchor + 1}, stream);
        issue(handle, lt::piece_index_t{anchor + 2}, stream);
        collect(session, handle, verifier, width, first, &second, stream);
        results.push_back(first);
        results.push_back(second);

        auto const retired = lt::piece_index_t{anchor};
        issue(handle, retired);
        Ticket replacement{4, anchor * width + block, Clock::now()};
        handle.reset_piece_deadline(retired);
        Ticket discarded{-1, anchor * width, replacement.start};
        collect(session, handle, verifier, width, discarded);
        issue(handle, retired);
        collect(session, handle, verifier, width, replacement);
        results.push_back(replacement);
    }
    auto const elapsed = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - measured);
    signal("measured");
    if (stream) stream->report(handle, width);
    for (auto const& result : results)
        std::cout << "ticket " << result.pattern << " " << result.delay << " "
                  << result.delay << " " << result.delay << " " << block << "\n";
    std::cout << "bare " << elapsed.count() << std::endl;
}
}
