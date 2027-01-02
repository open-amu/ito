// A session owns exactly one torrent. No host operation waits for an
// alert. A complete, independent inspect is the only way to recover loss.
#pragma once

#include "observations.hpp"
#include "../disk/upload.hpp"
#include "source.hpp"
#include "recheck.hpp"
#include "restart.hpp"
#include "transport.hpp"

namespace ito::native::torrent {

class Owner {
    // Only the native contract fixture injects asynchronous changes
    // between collection and delivery without a public mutation hook.
    friend struct CollectionProbe;
    // Keep the rendezvous alive until libtorrent has joined its worker.
    ManagedDisk disk_;
    PeerTransport network_;
    Transport transport_;
    // Empty only once a failed withdrawal has joined the worker.
    std::optional<lt::session> backend_;
    Source source_;
    Observations observations_;
    Selection selection_;
    // Store exact file flags even for empty and overlapping files. Only
    // the session owner may replace them after a complete picker check.
    std::vector<uint8_t> preferred_;
    std::optional<lt::settings_pack> ordinary_;
    Recheck recheck_;
    Restart restart_;
    Ingest ingest_;
    Motion motion_;
    bool checked_ = false;
    bool current_ = false;
    bool failed_ = false;

    bool ready() const { return checked_ && !observations_.incomplete(); }
    bool idle() const
    {
        return ready() && motion_.stable() && !selection_.pending() && !ingest_.pending()
            && !observations_.reading() && disk_.idle();
    }

    bool readback(Priorities& actual);
    void revoke();
    void fail();

    void clear_preferences()
    {
        if (!ordinary_) return;
        // force_recheck retains piece ranks. libtorrent skips rebuilding
        // them for an unchanged file mask. Restore only promoted ranks
        // before submitting the next mask, with no file update in flight.
        auto const& handle = source_.handle();
        lt::aux::vector<lt::download_priority_t, lt::piece_index_t> ranks(handle.get_piece_priorities());
        std::replace(ranks.begin(), ranks.end(), Reads::first, lt::default_priority);
        handle.prioritize_pieces(ranks);
        backend_->apply_settings(*ordinary_);
        ordinary_.reset();
        preferred_.clear();
        observations_.reads().prefer({});
    }

public:
    explicit Owner(uint32_t limit, uint16_t port = 0)
        : Owner(limit, PeerTransport(port)) {}
    Owner(uint32_t limit, PeerTransport network)
        : network_(std::move(network)), backend_(std::in_place, network_.settings(disk_, limit))
    {
        network_.activate(*backend_);
        if (network_.tracked_transfer()) transport_.register_identity(*backend_);
        if (!network_.loopback()) Transport::initialize(*backend_);
        observations_.verify_startup(*backend_, source_, disk_);
    }
    ~Owner() { disk_.cancel(); }

    void invalidate_readback() { current_ = false; }
    uint32_t collect(uint32_t& current);

    template <class Operation>
    uint32_t call(Operation operation)
    {
        if (!failed_ && disk_.failed()) fail();
        if (failed_ || !backend_) return ITO_LT_FAILED;
        try {
            auto const result = operation(*this);
            if (result == ITO_LT_FAILED) fail();
            return result;
        } catch (...) {
            // A mutator may already have reached the network thread.
            fail();
            return ITO_LT_FAILED;
        }
    }

    uint32_t load(uint8_t const* data, uint32_t length)
    {
        return source_.add(*backend_, network_, disk_, false, data, length, transport_.pex());
    }

    uint32_t magnet(uint8_t const* data, uint32_t length)
    {
        return source_.add(*backend_, network_, disk_, true, data, length);
    }

    uint32_t inspect(ito_lt_snapshot& snapshot, ito_lt_file* files, uint32_t capacity)
    {
        if (!source_.loaded()) return ITO_LT_INVALID;
        Priorities actual;
        if (!readback(actual)) return ITO_LT_FAILED;
        if (!source_.known()) return ITO_LT_BUSY;
        if (!capacity && !files) {
            // A caller that only learned the length has no authority
            // to collect against a previously cached snapshot.
            current_ = false;
            snapshot = {};
            snapshot.file_count = static_cast<uint32_t>(actual.size());
            return ITO_LT_OK;
        }
        if (actual.size() > capacity) {
            // The readback succeeded but its layout never reached the caller.
            current_ = false;
            return ITO_LT_INVALID;
        }
        auto const& layout = source_.metadata().files();
        if (ready() && selection_.confirmed()
            && (motion_.running() || (motion_.paused() && restart_.scanning())))
            observations_.reads().advance(source_.handle(), *backend_, source_.share_metadata(), disk_);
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
        auto const result = selection_.submit(source_.handle(), source_.members(), enabled, count,
            [&] {
                observations_.reads().cancel(source_.handle());
                clear_preferences();
            });
        if (result == ITO_LT_OK) restart_.select(source_.metadata().num_pieces());
        return result;
    }

    uint32_t preferences(uint8_t const* flags, uint32_t count, uint32_t* matches);

    uint32_t start();
    uint32_t pause(bool paused);

    uint32_t paused(uint32_t& value)
    {
        if (!source_.loaded()) return ITO_LT_INVALID;
        Priorities actual;
        if (!readback(actual)) return ITO_LT_FAILED;
        if (!motion_.stable() || observations_.incomplete()) return ITO_LT_BUSY;
        value = motion_.paused();
        return ITO_LT_OK;
    }

    uint32_t configure_transport(ito_lt_transport request, uint32_t protocols = 0, uint16_t proxy = 0, ito_lt_listener listener = {});
    uint32_t inspect_route(ito_lt_route& actual);
    uint32_t tracker_identity(ito_lt_identity& actual);
    uint32_t poll_pex(ito_pex_page& output);
    uint32_t connect_peers(uint32_t origin, ito_lt_endpoint const* peers, uint32_t count);
    uint32_t discard_candidates(uint32_t origin);
    uint32_t inspect_transport(ito_lt_transport& actual);
    uint32_t reset();
    uint32_t swarm(ito_lt_swarm& observation);
    uint32_t connected_peers(ito_lt_connected_peers& page);
    uint32_t set_upload(bool enabled);

    enum class Ingress { offline, retained, restart };
    uint32_t piece(Ingress ingress, uint32_t index, uint8_t const* data, uint32_t length);
    uint32_t restart_ready(uint32_t index, uint32_t& available);
    uint32_t capture(uint8_t* candidates, uint32_t capacity, uint32_t& count);

    uint32_t have(uint32_t index, uint32_t& have) const
    {
        if (!source_.contains(index)) return ITO_LT_INVALID;
        if (!ready()) return ITO_LT_BUSY;
        auto const piece = lt::piece_index_t{static_cast<int>(index)};
        have = !observations_.health().suspect(piece) && source_.handle().have_piece(piece)
            && disk_.upload().status().suspect != static_cast<int>(piece);
        return ITO_LT_OK;
    }

    uint32_t request_read(uint64_t request, uint32_t index, uint32_t start, uint32_t length, int deadline)
    {
        if (!source_.contains(index)) return ITO_LT_INVALID;
        if (!ready() || !selection_.confirmed()) return ITO_LT_BUSY;
        if (!motion_.running()) {
            // Never create a deadline for a missing piece while paused.
            // Only this scan's consumed and verified pieces may be read.
            uint32_t present = 0;
            if (!motion_.paused() || !restart_.scanning() || restart_.accepts(index)
                || have(index, present) != ITO_LT_OK || !present) return ITO_LT_BUSY;
        }
        auto const piece = lt::piece_index_t{static_cast<int>(index)};
        auto const& files = source_.metadata().files();
        if (!selection_.covers(files, piece)) return ITO_LT_INVALID;
        return observations_.reads().request(source_.handle(), request, piece,
                                              files.piece_size(piece), deadline, start, length);
    }

    uint32_t cancel_read(uint64_t request)
    {
        observations_.reads().cancel(source_.handle(), request);
        return ITO_LT_OK;
    }

    uint32_t poll_read(uint64_t request, uint8_t* bytes, uint32_t capacity, uint32_t& length)
    {
        return observations_.reads().poll(request, bytes, capacity, length, disk_, source_.handle());
    }

    uint32_t post()
    {
        if (!source_.loaded()) return ITO_LT_INVALID;
        return observations_.post(*backend_);
    }

    ito_lt_disk_stats disk_stats()
    {
        return observations_.reads().statistics().snapshot(disk_.statistics());
    }
    uint32_t poll(ito_lt_request& request, uint8_t* data) { return disk_.poll(request, data); }
    // Copies a member the owner never reassigns, so any thread may call it.
    std::shared_ptr<disk::Exchange> exchange() const { return disk_.exchange(); }
    uint32_t complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length)
    {
        return disk_.complete(ticket, success, data, length);
    }
};
}
