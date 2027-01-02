// Only a complete observation after the loss batch may reopen transfer.
// Keep alert reconciliation and the pause fence on the same owner turn.
#include "owner.hpp"

namespace ito::native::torrent {
bool Owner::readback(Priorities& actual)
{
    current_ = false;
    observations_.reads().statistics().inspected();
    Notices seen;
    if (!observations_.capture(*backend_, source_, disk_, seen)) return false;
    auto const fault = disk_.upload().status().suspect;
    if (fault >= 0 && source_.known())
        observations_.reads().invalidate(lt::piece_index_t{fault}, source_.metadata().num_pieces());
    if (seen.loss || observations_.health().needs_recheck()) revoke();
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
    // The picker can finish its empty check before the reset flush has
    // completed. Refuse new work until both fences have been observed.
    if (recheck_.clearing() && !disk_.idle()) checked_ = false;
    if (checked_ && recheck_.clearing()) {
        if (!recheck_.verify_empty(source_.handle())) return false;
        // Dispatching a reset alone cannot prove that the old picker is gone.
        observations_.reads().reset_health();
    }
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
    current_ = source_.known() && ready() && motion_.running() && selection_.confirmed()
        && !selection_.pending() && !ingest_.pending() && !recheck_.clearing()
        && !observations_.health().needs_recheck();
    return true;
}

uint32_t Owner::collect(uint32_t& current)
{
    if (!source_.loaded()) return ITO_LT_INVALID;
    observations_.reads().statistics().collected();
    if (current_) {
        auto const batch = observations_.collect(*backend_, source_, disk_);
        if (batch == Observations::Batch::failed || disk_.failed() || disk_.detached())
            return ITO_LT_FAILED;
        if (batch == Observations::Batch::changed || !disk_.checked()
            || disk_.upload().status().suspect >= 0) current_ = false;
    }
    current = current_;
    return ITO_LT_OK;
}

uint32_t Owner::reset()
{
    if (!source_.known() || !selection_.confirmed()) return ITO_LT_INVALID;
    if (!motion_.paused() || !idle()) return ITO_LT_BUSY;
    auto const result = recheck_.reset(source_.handle(), disk_, network_, selection_, ingest_,
                                       source_.metadata().num_pieces(), observations_.health());
    if (result == ITO_LT_OK) {
        // Idle excludes running disk work. Completed replies and a slice
        // waiting for its first inspect still belong to the old picker.
        observations_.reads().cancel(source_.handle());
        restart_.finish();
        checked_ = false;
    }
    return result;
}

uint32_t Owner::capture(uint8_t* candidates, uint32_t capacity, uint32_t& count)
{
    if (!source_.loaded()) return ITO_LT_INVALID;
    // Paused captures require the complete disk fence. While running,
    // outstanding reads and queued network writes need not starve a
    // sample: the owner services no disk request across this call.
    auto const observable = [&] {
        return ready() && selection_.confirmed() && !selection_.pending()
            && !ingest_.pending() && (motion_.running() || idle());
    };
    if (!source_.known() || !observable()) return ITO_LT_BUSY;
    auto const expected = source_.metadata().num_pieces();
    if (!capacity) {
        count = static_cast<uint32_t>(expected);
        return ITO_LT_OK;
    }
    if (capacity != static_cast<uint32_t>(expected)) return ITO_LT_INVALID;

    // The pinned libtorrent builds query_pieces from the same per-piece
    // predicate as have_piece(), in one network-thread turn. Fence that
    // copy with another alert drain so no observed damage is missed.
    auto status = source_.handle().status(lt::torrent_handle::query_pieces);
    Priorities actual;
    if (status.errc || status.handle != source_.handle()
        || status.pieces.size() != expected || !readback(actual)) return ITO_LT_FAILED;
    if (!observable()) return ITO_LT_BUSY;
    observations_.health().filter(status.pieces);
    for (auto piece : status.pieces.range())
        candidates[static_cast<int>(piece)] = status.pieces[piece];
    count = static_cast<uint32_t>(expected);
    return ITO_LT_OK;
}

uint32_t Owner::restart_ready(uint32_t index, uint32_t& available)
{
    if (!source_.contains(index) || restart_.closed()) return ITO_LT_INVALID;
    if (!ready() || !motion_.stable()) return ITO_LT_BUSY;
    auto const piece = lt::piece_index_t{static_cast<int>(index)};
    available = restart_.hashes().ready(source_.handle(), source_.metadata(), piece, motion_.paused());
    return ITO_LT_OK;
}

uint32_t Owner::piece(Ingress ingress, uint32_t index, uint8_t const* data, uint32_t length)
{
    if (!source_.contains(index)) return ITO_LT_INVALID;
    auto const piece = lt::piece_index_t{static_cast<int>(index)};
    switch (ingress) {
    case Ingress::offline:
        if (network_.loopback() || network_.tracked_transfer()) return ITO_LT_INVALID;
        break;
    case Ingress::retained:
        if (!recheck_.accepts(piece)) return ITO_LT_INVALID;
        break;
    case Ingress::restart:
        if (!restart_.accepts(index) || network_.granted()) return ITO_LT_INVALID;
        break;
    }
    if (!idle() || motion_.paused() != (ingress != Ingress::offline)
        || !selection_.confirmed() || observations_.diagnostics_pending()) return ITO_LT_BUSY;
    if (ingress == Ingress::restart
        && !restart_.hashes().ready(source_.handle(), source_.metadata(), piece, true)) {
        if (!selection_.accepts(source_.metadata().files(), piece, data, length))
            return ITO_LT_INVALID;
        restart_.consume(index);
        ingest_.reject();
        return ITO_LT_OK;
    }
    auto const result = ingest_.submit(source_.handle(), source_.metadata(), selection_,
                                       disk_, piece, data, length, observations_.health());
    if (result != ITO_LT_OK) return result;
    switch (ingress) {
    case Ingress::offline: restart_.finish(); break;
    case Ingress::retained: recheck_.consume(piece); break;
    case Ingress::restart: restart_.consume(index); break;
    }
    return result;
}

uint32_t Owner::start()
{
    if (!source_.loaded() || (!network_.loopback() && !transport_.protocols()))
        return ITO_LT_INVALID;
    if (!ready() || !motion_.running() || !selection_.confirmed()
        || observations_.diagnostics_pending()) return ITO_LT_BUSY;
    restart_.finish();
    network_.start(source_.handle());
    return ITO_LT_OK;
}

uint32_t Owner::pause(bool paused)
{
    if (!source_.loaded()) return ITO_LT_INVALID;
    if (observations_.incomplete() || (source_.known() && !ready())) return ITO_LT_BUSY;
    bool const resume = motion_.paused() && !paused;
    if (resume && (ingest_.pending() || selection_.pending())) return ITO_LT_BUSY;
    if (paused && network_.tracked_transfer()
        && (transport_.protocols() || transport_.roster().outbound_ipv6())) {
        auto const result = configure_transport({});
        if (result != ITO_LT_OK) return result;
    }
    if (paused) disk_.upload().revoke();
    auto const result = motion_.request(source_.handle(), paused);
    if (paused && result == ITO_LT_OK) observations_.reads().cancel(source_.handle());
    if (resume && result == ITO_LT_OK) {
        restart_.finish();
        recheck_.finish();
        network_.resume(source_.handle());
    }
    return result;
}
}
