// Split real alert batches at deterministic callback boundaries. A pop
// must not consume the evidence needed by the next complete readback.
#pragma once

#include "collection.hpp"

namespace contract::torrent {
inline void a_lost_startup_batch_cannot_certify_an_empty_worker()
{
    ito::native::Offline worker(1);
    ito::native::ManagedDisk disk;
    ito::native::torrent::Source source;
    ito::native::torrent::Observations observations;
    observations.verify_startup(worker.backend, source, disk);
    // Overflow without a torrent or a timer. An empty inventory alone
    // cannot tell whether a fatal startup alert was dropped.
    for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i) worker.backend.post_session_stats();
    verify(worker.backend.get_torrents().empty(), "unexpected torrent");
    try {
        observations.verify_startup(worker.backend, source, disk);
    } catch (std::runtime_error const&) {
        return;
    }
    throw std::runtime_error("missing startup evidence accepted");
}

inline void split_priority_notifications_are_rejected_like_a_single_batch()
{
    for (bool split : {false, true}) {
        Collecting test;
        auto const session = test.session;
        auto change = [&](lt::download_priority_t priority) {
            CollectionProbe::upstream(session, [&](lt::session& backend) {
                auto const handle = backend.get_torrents().at(0);
                handle.file_priority(lt::file_index_t{0}, priority);
                // The first fence covers the post, the second its disk callback.
                backend.get_torrents();
                verify(handle.file_priority(lt::file_index_t{0}) == priority, "priority not applied");
            });
        };
        change(lt::dont_download);
        if (split) {
            verify(!test.collect(), "unreported priority change");
            CollectionProbe::upstream(session, [](lt::session& backend) {
                verify(!backend.wait_for_alert(lt::milliseconds(0)), "priority notice left queued");
            });
        }
        // The final vector matches the selection. Only a retained first
        // notification can detect two completions for one priority change.
        change(lt::default_priority);
        if (split) verify(!test.collect(), "stale collection consumed the second notice");
        ito_lt_snapshot snapshot{};
        uint32_t current = 5;
        verify(ito_lt_torrent_inspect(session, &snapshot, &test.slot, 1) == ITO_LT_FAILED
               && ito_lt_torrent_collect(session, &current) == ITO_LT_FAILED && current == 5,
               "split notifications hid a duplicate or rearmed a failed owner");
        test.close();
    }
}

inline void a_collected_pause_notice_still_completes_the_flush_fence()
{
    Collecting test;
    CollectionProbe::pause(test.session);
    test.finish(test.take(ITO_LT_FLUSH));
    verify(!test.collect(), "pause did not revoke readback");
    auto const paused = inspect(test.session, test.slot, &test.host);
    verify(paused.idle && paused.paused && !test.collect(), "pause evidence did not survive the pop");
    test.close();
}

inline void only_an_independent_survey_can_restore_a_lost_readback()
{
    for (bool overflow : {false, true}) {
        Collecting test;
        auto const session = test.session;
        auto const initial = test.wait();
        auto const held = test.request();
        if (overflow) {
            // Keep the callback outstanding. Only the carried drop notice
            // can cause loss here, not an idle disk with a missing reply.
            CollectionProbe::upstream(session, [](lt::session& backend) {
                lt::settings_pack settings;
                settings.set_int(lt::settings_pack::alert_queue_size, 1);
                backend.apply_settings(settings);
            });
            for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i)
                verify(ito_lt_torrent_post_stats(session) == ITO_LT_OK, "early stats limit");
            verify(test.have(), "unexpected loss before the pop");
        } else {
            test.finish(held);
            CollectionProbe::upstream(session, [](lt::session& backend) {
                std::vector<lt::alert*> alerts;
                backend.pop_alerts(&alerts);
                verify(std::any_of(alerts.begin(), alerts.end(), [](auto alert) {
                    return lt::alert_cast<lt::read_piece_alert>(alert) != nullptr;
                }), "missing reply to discard");
            });
        }
        uint32_t length = 5;
        verify(!test.collect() && !test.collect() && test.have()
               && ito_lt_torrent_poll_read(session, 1, nullptr, 0, &length) == ITO_LT_OK && !length,
               "collection inferred loss, delivered stale data or rearmed the session");
        auto const lost = inspect(session, test.slot, &test.host);
        verify(lost.loss_epoch == initial.loss_epoch + 1 && !lost.checked && lost.priorities == 1
               && ito_lt_torrent_poll_read(session, 1, nullptr, 0, &length) == ITO_LT_STALE
               && !test.collect(), "fenced loss left the reader authorized");
        if (overflow) test.finish(held);
        auto const surveyed = test.wait();
        verify(surveyed.checked && surveyed.loss_epoch == lost.loss_epoch
               && surveyed.priorities == 3 && test.collect(), "lost batch reused as its own survey");
        test.close();
    }
}

inline void an_upload_fault_can_withdraw_a_verified_reply_until_the_copy()
{
    for (bool probed : {false, true}) {
        Collecting test;
        auto const session = test.session;
        test.finish(test.request());
        verify(test.collect(), "verified response was not collected");
        uint32_t length = 91;
        if (probed) {
            verify(ito_lt_torrent_poll_read(session, 1, nullptr, 0, &length) == ITO_LT_OK
                   && length == 3, "length probe did not retain the reply");
            length = 91;
        }
        CollectionProbe::upload_fault(session);
        std::array<uint8_t, 3> output{};
        auto const original = output;
        // No observation can run between the Rust length probe and copy.
        auto const result = ito_lt_torrent_poll_read(session, 1, probed ? output.data() : nullptr,
                                                     probed ? 3 : 0, &length);
        verify(result == ITO_LT_PIECE_RECHECK_REQUIRED && length == 91 && output == original
               && ito_lt_torrent_poll_read(session, 1, nullptr, 0, &length) == ITO_LT_STALE,
               "upload damage exposed a previously verified reply");
        verify(!test.collect() && test.wait().needs_recheck && !test.have(),
               "consuming a rejected reply erased the upload fault");
        test.close();
    }
}

inline void damaged_bytes_and_upload_faults_revoke_readback_before_delivery()
{
    for (bool upload : {false, true}) {
        Collecting test;
        if (upload) {
            CollectionProbe::upload_fault(test.session);
            verify(!test.collect(), "upload fault left readback current");
        } else {
            test.host.disk[0] ^= 1;
            test.finish(test.request());
            auto output = test.bytes;
            uint32_t length = 91;
            verify(!test.collect() && ito_lt_torrent_poll_read(test.session, 1, output.data(), 3, &length)
                   == ITO_LT_PIECE_RECHECK_REQUIRED && length == 91 && output == test.bytes
                   && ito_lt_torrent_poll_read(test.session, 1, nullptr, 0, &length) == ITO_LT_STALE,
                   "invalid read was published or not consumed");
        }
        verify(test.wait().needs_recheck && !test.have() && !test.collect(),
               "inspection cleared a known suspect piece");
        test.close();
    }
}
}
