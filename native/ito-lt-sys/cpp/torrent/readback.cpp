// Only a complete observation after the loss batch may reopen transfer.
// Keep alert reconciliation and the pause fence on the same owner turn.
#include "owner.hpp"

namespace ito::native::torrent {
bool Owner::readback(Priorities& actual)
{
    Notices seen;
    if (!observations_.capture(backend_, source_.handle(), disk_, seen)) return false;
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
    return true;
}
}
