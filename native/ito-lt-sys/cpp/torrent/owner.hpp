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
            && disk_.idle();
    }

    bool readback(Priorities& actual)
    {
        Notices seen;
        if (!observations_.capture(backend_, source_.handle(), seen)) return false;
        if (seen.loss) {
            selection_.invalidate();
            network_.interrupt(source_.handle());
        }
        auto const status = source_.handle().status({});
        if (status.errc || status.handle != source_.handle() || !network_.observe(status)
            || (status.flags & lt::torrent_flags::auto_managed)
            || disk_.failed() || disk_.detached()) return false;
        if (!source_.observe(status.has_metadata)) return false;
        checked_ = source_.known() && disk_.checked() && status.state != lt::torrent_status::checking_files
            && status.state != lt::torrent_status::checking_resume_data;
        if (checked_ && !recheck_.verify_empty(source_.handle())) return false;
        ingest_.observe(source_.handle(), disk_);
        bool const settled = disk_.idle() && !ingest_.pending();
        bool const survey = observations_.incomplete() && !seen.loss && settled
            && (!source_.known() || checked_);
        if (source_.known()) {
            actual = source_.handle().get_file_priorities();
            if (actual.size() != static_cast<std::size_t>(source_.metadata().num_files())
                || !selection_.observe(actual, seen.priority && !observations_.incomplete(), survey))
                return false;
        }
        if (!motion_.observe(bool(status.flags & lt::torrent_flags::paused), settled,
                             seen.paused && !seen.loss, survey)) return false;
        if (survey && !selection_.pending() && motion_.stable()) {
            observations_.verified();
            network_.verified(source_.handle(), motion_.running());
        }
        return true;
    }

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
        snapshot = {observations_.loss_epoch(), network_.payload(),
                    static_cast<uint32_t>(layout.piece_length()),
                    static_cast<uint32_t>(layout.num_files()), ready(), motion_.paused(),
                    selection_.evidence(), idle(), ingest_.status(), network_.open() && motion_.running()};
        source_.describe(files, actual);
        return ITO_LT_OK;
    }

    uint32_t select(uint8_t const* enabled, uint32_t count)
    {
        if (!source_.known()) return ITO_LT_INVALID;
        if (!ready() || !motion_.stable() || selection_.pending() || ingest_.pending()
            || network_.granted()) return ITO_LT_BUSY;
        return selection_.submit(source_.handle(), source_.metadata().files(), enabled, count);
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
                                           source_.metadata().num_pieces());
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
                                           disk_, piece, data, length);
        if (recheck && result == ITO_LT_OK) recheck_.consume(piece);
        return result;
    }

    uint32_t have(uint32_t index, uint32_t& have) const
    {
        if (!source_.contains(index)) return ITO_LT_INVALID;
        if (!ready()) return ITO_LT_BUSY;
        have = source_.handle().have_piece(lt::piece_index_t{static_cast<int>(index)});
        return ITO_LT_OK;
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
