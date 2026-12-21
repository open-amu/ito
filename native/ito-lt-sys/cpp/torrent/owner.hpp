// A session owns exactly one torrent. No host operation waits for an
// alert. A complete, independent inspect is the only way to recover loss.
#pragma once

#include "observations.hpp"
#include "source.hpp"
#include "recheck.hpp"

namespace ito::native::torrent {

class Owner {
    // Keep the rendezvous alive until libtorrent has joined its worker.
    ManagedDisk disk_;
    Loopback network_;
    lt::session backend_;
    Source source_;
    Observations observations_;
    Selection selection_;
    Recheck recheck_;
    Ingest ingest_;
    Motion motion_;
    bool checked_ = false;
    bool failed_ = false;

    bool ready() const { return checked_ && !observations_.incomplete(); }
    bool idle() const
    {
        return ready() && motion_.stable() && !selection_.pending() && !ingest_.pending()
            && !observations_.reading() && disk_.idle();
    }

    bool readback(Priorities& actual);

public:
    explicit Owner(uint32_t limit, uint16_t port = 0)
        : network_(port), backend_(network_.settings(disk_, limit))
    {
        network_.restrict_ports(backend_);
    }
    ~Owner() { disk_.cancel(); }

    template <class Operation>
    uint32_t call(Operation operation)
    {
        if (failed_ || disk_.failed()) return ITO_LT_FAILED;
        try {
            auto const result = operation(*this);
            if (result == ITO_LT_FAILED) failed_ = true;
            return result;
        } catch (...) {
            // A mutator may already have reached the network thread.
            failed_ = true;
            return ITO_LT_FAILED;
        }
    }

    uint32_t load(uint8_t const* data, uint32_t length)
    {
        return source_.add(backend_, network_, false, data, length);
    }

    uint32_t magnet(uint8_t const* data, uint32_t length)
    {
        return source_.add(backend_, network_, true, data, length);
    }

    uint32_t inspect(ito_lt_snapshot& snapshot, ito_lt_file* files, uint32_t capacity)
    {
        if (!source_.loaded()) return ITO_LT_INVALID;
        Priorities actual;
        if (!readback(actual)) return ITO_LT_FAILED;
        if (!source_.known()) return ITO_LT_BUSY;
        if (actual.size() > capacity) return ITO_LT_INVALID;
        auto const& layout = source_.metadata().files();
        if (ready() && motion_.running() && selection_.confirmed())
            observations_.reads().advance(source_.handle());
        snapshot = {observations_.loss_epoch(), network_.payload(),
                    static_cast<uint32_t>(layout.piece_length()),
                    static_cast<uint32_t>(layout.num_files()), ready(), motion_.paused(),
                    selection_.evidence(), idle(), ingest_.status(), network_.open() && motion_.running(),
                    observations_.health().needs_recheck()};
        source_.describe(files, actual);
        return ITO_LT_OK;
    }

    uint32_t select(uint8_t const* enabled, uint32_t count)
    {
        if (!source_.known()) return ITO_LT_INVALID;
        if (!ready() || !motion_.stable() || selection_.pending() || ingest_.pending()
            || network_.granted()) return ITO_LT_BUSY;
        return selection_.submit(source_.handle(), source_.metadata().files(), enabled, count,
            [&] { observations_.reads().cancel(source_.handle()); });
    }

    uint32_t start()
    {
        if (!network_.enabled() || !source_.loaded()) return ITO_LT_INVALID;
        if (!ready() || !motion_.running() || !selection_.confirmed()
            || observations_.diagnostics_pending()) return ITO_LT_BUSY;
        network_.start(source_.handle());
        return ITO_LT_OK;
    }

    uint32_t pause(bool paused)
    {
        if (!source_.loaded()) return ITO_LT_INVALID;
        if (observations_.incomplete() || (source_.known() && !ready())) return ITO_LT_BUSY;
        bool const resume = motion_.paused() && !paused;
        if (resume && (ingest_.pending() || selection_.pending())) return ITO_LT_BUSY;
        auto const result = motion_.request(source_.handle(), paused);
        if (paused && result == ITO_LT_OK) observations_.reads().cancel(source_.handle());
        if (resume && result == ITO_LT_OK) {
            recheck_.finish();
            network_.resume(source_.handle());
        }
        return result;
    }

    uint32_t paused(uint32_t& value)
    {
        if (!source_.loaded()) return ITO_LT_INVALID;
        Priorities actual;
        if (!readback(actual)) return ITO_LT_FAILED;
        if (!motion_.stable() || observations_.incomplete()) return ITO_LT_BUSY;
        value = motion_.paused();
        return ITO_LT_OK;
    }

    uint32_t reset()
    {
        if (!source_.known() || !selection_.confirmed()) return ITO_LT_INVALID;
        if (!motion_.paused() || !idle()) return ITO_LT_BUSY;
        auto const result = recheck_.reset(source_.handle(), disk_, network_, selection_, ingest_,
                                           source_.metadata().num_pieces(), observations_.health());
        if (result == ITO_LT_OK) checked_ = false;
        return result;
    }

    uint32_t piece(uint32_t index, uint8_t const* data, uint32_t length, bool recheck = false)
    {
        if (!source_.contains(index)) return ITO_LT_INVALID;
        auto const piece = lt::piece_index_t{static_cast<int>(index)};
        if (recheck ? !recheck_.accepts(piece) : network_.enabled()) return ITO_LT_INVALID;
        if (!idle() || motion_.paused() != recheck || !selection_.confirmed()
            || observations_.diagnostics_pending()) return ITO_LT_BUSY;
        auto const result = ingest_.submit(source_.handle(), source_.metadata(), selection_,
                                           disk_, piece, data, length, observations_.health());
        if (recheck && result == ITO_LT_OK) recheck_.consume(piece);
        return result;
    }

    uint32_t have(uint32_t index, uint32_t& have) const
    {
        if (!source_.contains(index)) return ITO_LT_INVALID;
        if (!ready()) return ITO_LT_BUSY;
        auto const piece = lt::piece_index_t{static_cast<int>(index)};
        have = !observations_.health().suspect(piece) && source_.handle().have_piece(piece);
        return ITO_LT_OK;
    }

    uint32_t request_read(uint64_t request, uint32_t index, int deadline)
    {
        if (!source_.contains(index)) return ITO_LT_INVALID;
        if (!ready() || !motion_.running() || !selection_.confirmed()) return ITO_LT_BUSY;
        auto const piece = lt::piece_index_t{static_cast<int>(index)};
        auto const& files = source_.metadata().files();
        if (!selection_.covers(files, piece)) return ITO_LT_INVALID;
        return observations_.reads().request(source_.handle(), request, piece,
                                              files.piece_size(piece), deadline);
    }

    uint32_t cancel_read(uint64_t request)
    {
        observations_.reads().cancel(source_.handle(), request);
        return ITO_LT_OK;
    }

    uint32_t poll_read(uint64_t request, uint8_t* bytes, uint32_t capacity, uint32_t& length)
    {
        return observations_.reads().poll(request, bytes, capacity, length);
    }

    uint32_t post()
    {
        if (!source_.loaded()) return ITO_LT_INVALID;
        return observations_.post(backend_);
    }

    uint32_t poll(ito_lt_request& request, uint8_t* data) { return disk_.poll(request, data); }
    uint32_t complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length)
    {
        return disk_.complete(ticket, success, data, length);
    }
};
}
