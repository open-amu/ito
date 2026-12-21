// Never print peer messages or names. A dropped batch invalidates ordinary waits.
#include "alerts.hpp"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/write_resume_data.hpp>
#include <chrono>
#include <cerrno>

namespace probe {
void Alerts::record(char const* category)
{
    require(events.size() < 128, "event budget exceeded");
    events.push_back(category);
}

void Alerts::collect(lt::session& session, lt::torrent_handle const& handle)
{
    std::vector<lt::alert*> batch;
    session.pop_alerts(&batch);
    for (auto const* alert : batch) {
        if (auto const* lost = lt::alert_cast<lt::alerts_dropped_alert>(alert)) {
            require(lost->dropped_alerts.any(), "missing loss categories");
            lost_priority |= lost->dropped_alerts.test(lt::file_prio_alert::alert_type);
            ++dropped;
            record("dropped");
            continue;
        }
        if (lt::alert_cast<lt::session_error_alert>(alert)
            || lt::alert_cast<lt::listen_failed_alert>(alert)) {
            ++failures;
            record("failure");
            continue;
        }
        auto const* torrent = dynamic_cast<lt::torrent_alert const*>(alert);
        if (!torrent || torrent->handle != handle) continue;
        if (lt::alert_cast<lt::torrent_log_alert>(alert)) ++torrent_logs;
        if (lt::alert_cast<lt::peer_log_alert>(alert)) ++peer_logs;
        if (lt::alert_cast<lt::metadata_received_alert>(alert)) {
            ++metadata;
            record("metadata");
        }
        if (lt::alert_cast<lt::torrent_checked_alert>(alert)) {
            ++checked;
            record("checked");
        }
        if (lt::alert_cast<lt::block_downloading_alert>(alert)) ++blocks;
        if (lt::alert_cast<lt::torrent_finished_alert>(alert)) {
            ++finished;
            record("finished");
        }
        if (auto const* change = lt::alert_cast<lt::file_prio_alert>(alert)) {
            require(!change->error, "priority update failed");
            ++priorities;
            record("priority");
        }
        if (auto const* change = lt::alert_cast<lt::file_renamed_alert>(alert)) {
            renamed = change->index;
            ++renames;
            record("renamed");
        }
        if (auto const* read = lt::alert_cast<lt::read_piece_alert>(alert)) {
            require(!read->error && read->buffer && read->size > 0 && read->size <= 16384,
                    "piece read failed");
            require(piece.empty(), "multiple outstanding piece results");
            received = read->piece;
            piece.assign(read->buffer.get(), read->buffer.get() + read->size);
        }
        if (lt::alert_cast<lt::torrent_paused_alert>(alert)) {
            ++paused;
            record("paused");
        }
        if (auto const* saved = lt::alert_cast<lt::save_resume_data_alert>(alert)) {
            checkpoint = lt::write_resume_data_buf(saved->params);
            require(!checkpoint.empty() && checkpoint.size() <= 1024 * 1024,
                    "invalid checkpoint size");
            record("saved");
        }
        if (lt::alert_cast<lt::torrent_removed_alert>(alert)) {
            ++removed;
            record("removed");
        }
        auto const* file = lt::alert_cast<lt::file_error_alert>(alert);
        auto const* error = lt::alert_cast<lt::torrent_error_alert>(alert);
        if (expect_denial && ((file && file->error.value() == EACCES)
                || (error && error->error.value() == EACCES))) {
            if (file) {
                ++denied;
                record("file_denied");
            }
            continue;
        }
        if (file
            || error
            || lt::alert_cast<lt::file_rename_failed_alert>(alert)
            || lt::alert_cast<lt::save_resume_data_failed_alert>(alert)
            || lt::alert_cast<lt::hash_failed_alert>(alert)) {
            ++failures;
            record("failure");
        }
    }
}

void Alerts::wait(lt::session& session, lt::torrent_handle const& handle,
                  char const* stage, std::function<bool()> const& ready)
{
    using namespace std::chrono;
    auto const end = steady_clock::now() + seconds(12);
    for (;;) {
        collect(session, handle);
        require(!dropped && !failures, "lost or failed backend observation");
        if (ready()) return;
        auto const now = steady_clock::now();
        require(now < end, stage);
        session.wait_for_alert(duration_cast<milliseconds>(end - now));
    }
}
}
