// Exercise raw caller memory, generation separation and recovery from an
// actual lost priority notification without relying on thread scheduling.
#include "length.hpp"
#include "torrent/checkpoint.hpp"
#include "torrent/checkpoint_peer.hpp"
#include "torrent/collection_authority.hpp"
#include "torrent/collection_notices.hpp"
#include "torrent/envelope.hpp"
#include "torrent/playback.hpp"
#include "torrent/pages.hpp"
#include "torrent/preferences.hpp"
#include "torrent/read_health.hpp"
#include "torrent/receive.hpp"
#include "torrent/short_pieces.hpp"
#include "torrent/loopback.hpp"
#include "torrent/listener.hpp"
#include "torrent/upload.hpp"
#include "torrent/swarm.hpp"
#include "torrent/seek.hpp"
#include "torrent/write_cache.hpp"
#include <array>
#include <chrono>
#include <cstddef>
#include <iostream>
#include <string>
#include <string_view>
#include <thread>

namespace contract::torrent {
static_assert(sizeof(ito_lt_request) == 24 && offsetof(ito_lt_request, kind) == 16);
static_assert(sizeof(ito_lt_file) == 16 && offsetof(ito_lt_file, enabled) == 12);
static_assert(sizeof(ito_lt_snapshot) == 56 && offsetof(ito_lt_snapshot, ingest) == 40);
static_assert(offsetof(ito_lt_snapshot, needs_recheck) == 48);

void validate_inputs()
{
    uint64_t original = 777;
    verify(ito_lt_torrent_open(1, nullptr) == ITO_LT_INVALID, "missing owner accepted");
    for (auto limit : {0u, 1025u, UINT32_MAX})
        verify(ito_lt_torrent_open(limit, &original) == ITO_LT_INVALID && original == 777,
               "invalid threshold accepted");

    auto const current = open_session(1024);
    auto const old = current;
    uint64_t stats = 0;
    verify(ito_lt_session_open(1, &stats) == ITO_LT_OK && stats != current
           && ito_lt_session_close(current) == ITO_LT_STALE
           && ito_lt_torrent_close(stats) == ITO_LT_STALE
           && ito_lt_session_close(stats) == ITO_LT_OK, "cross-kind generation collision");

    verify(ito_lt_torrent_load(current, nullptr, 1) == ITO_LT_INVALID
           && load(current, "") == ITO_LT_INVALID
           && load(current, "de") == ITO_LT_INVALID
           && load(current, metadata() + "x") == ITO_LT_INVALID
           && load(current, std::string(ITO_LT_MAX_META + 1, 'x')) == ITO_LT_INVALID,
           "invalid metadata accepted");
    auto link = metadata();
    link.insert(link.find("6:length"), "4:attr1:l");
    verify(load(current, link) == ITO_LT_INVALID, "symlink accepted");
    only_clean_envelopes_are_admitted(current);
    inspect_hidden_entries_without_granting_registration(current);

    ito_lt_file slot{7, 2, 3};
    ito_lt_snapshot snapshot{};
    snapshot.loss_epoch = 5;
    snapshot.needs_recheck = 9;
    verify(ito_lt_torrent_inspect(current, &snapshot, &slot, 1) == ITO_LT_INVALID,
           "unloaded readback accepted");
    verify(load(current, metadata()) == ITO_LT_OK && load(current, metadata()) == ITO_LT_INVALID,
           "duplicate admission changed owner");
    for (auto capacity : {0u, ITO_LT_MAX_TOKENS + 1u, UINT32_MAX})
        verify(ito_lt_torrent_inspect(current, &snapshot, &slot, capacity) == ITO_LT_INVALID,
               "invalid layout capacity accepted");
    auto* overlap = reinterpret_cast<ito_lt_file*>(&snapshot);
    verify(ito_lt_torrent_inspect(current, nullptr, &slot, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect(current, &snapshot, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect(current, &snapshot, overlap, 1) == ITO_LT_INVALID
           && snapshot.loss_epoch == 5 && snapshot.needs_recheck == 9
           && slot.bytes == 7 && slot.padding == 2 && slot.enabled == 3,
           "invalid layout modified output");
    uint32_t have = 91;
    uint8_t enabled = 1;
    verify(ito_lt_torrent_pause(current, 2) == ITO_LT_INVALID
           && ito_lt_torrent_select(current, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_select(current, &enabled, 0) == ITO_LT_INVALID
           && ito_lt_torrent_select(current, &enabled, ITO_LT_MAX_TOKENS + 1) == ITO_LT_INVALID
           && ito_lt_torrent_have(current, 0, nullptr) == ITO_LT_INVALID
           && ito_lt_torrent_have(current, UINT32_MAX, &have) == ITO_LT_INVALID && have == 91
           && ito_lt_torrent_piece(current, 0, nullptr, 3) == ITO_LT_INVALID
           && ito_lt_torrent_piece(current, 0, &enabled, 0) == ITO_LT_INVALID
           && ito_lt_torrent_piece(current, 0, &enabled, ITO_LT_MAX_PIECE + 1) == ITO_LT_INVALID,
           "invalid control accepted");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "shutdown failed");
    auto const fresh = open_session(64);
    verify(fresh != old && load(old, metadata()) == ITO_LT_STALE
           && ito_lt_torrent_close(old) == ITO_LT_STALE
           && ito_lt_torrent_close(fresh) == ITO_LT_OK, "stale owner reached replacement");
}

void validate_disk_outputs()
{
    auto const current = open_session(64);
    auto data = transfer();
    ito_lt_request request{41, 42, 43, 44};
    for (auto length : {0u, uint32_t{ITO_LT_BLOCK}, ITO_LT_MAX_TRANSFER - 1u, ITO_LT_MAX_TRANSFER + 1u,
                        UINT32_MAX})
        verify(ito_lt_torrent_poll(current, &request, data.data(), length) == ITO_LT_INVALID,
               "invalid disk capacity accepted");
    verify(ito_lt_torrent_poll(current, nullptr, data.data(), contract::abi_length(data.size())) == ITO_LT_INVALID
           && ito_lt_torrent_poll(current, &request, nullptr, contract::abi_length(data.size())) == ITO_LT_INVALID
           && ito_lt_torrent_poll(current, &request, reinterpret_cast<uint8_t*>(&request),
                                   contract::abi_length(data.size())) == ITO_LT_INVALID
           && request.ticket == 41 && request.offset == 42 && request.kind == 43
           && request.length == 44, "bad disk buffers changed request");
    verify(ito_lt_torrent_poll(current, &request, data.data(), contract::abi_length(data.size())) == ITO_LT_OK
           && !request.ticket && !request.kind && !request.offset && !request.length,
           "empty poll retained stale work");
    verify(ito_lt_torrent_complete(current, 1, 1, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_complete(current, 1, 2, nullptr, 0) == ITO_LT_INVALID
           && ito_lt_torrent_complete(current, 1, 1, nullptr, 0) == ITO_LT_STALE,
           "invented disk reply accepted");
    uint64_t ticket = 45;
    verify(ito_lt_torrent_wait_disk(current, 0, 0, nullptr) == ITO_LT_INVALID
           && ito_lt_torrent_wait_disk(current, 0, 0, &ticket) == ITO_LT_OK && !ticket,
           "disk wait invented work");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "empty shutdown failed");
    ticket = 46;
    verify(ito_lt_torrent_wait_disk(current, 0, 0, &ticket) == ITO_LT_STALE && !ticket,
           "closed session accepted a disk wait");
}

void failed_piece_requires_a_completed_clear()
{
    using namespace std::chrono;
    auto const current = open_session(64);
    verify(load(current, metadata()) == ITO_LT_OK, "piece admission failed");
    Host host;
    ito_lt_file slot{};
    auto const deadline = steady_clock::now() + seconds(10);
    auto wait = [&]() {
        for (;;) {
            verify(steady_clock::now() < deadline, "disk progress stalled");
            auto const view = inspect(current, slot, &host);
            verify(!view.loss_epoch, "unexpected loss");
            if (view.idle) return view;
            std::this_thread::yield();
        }
    };
    auto const initial = wait();
    std::array<uint8_t, 3> bytes{'b', 'a', 'd'};
    auto write = [&] { return ito_lt_torrent_piece(current, 0, bytes.data(), contract::abi_length(bytes.size())); };
    verify(initial.checked && !initial.needs_recheck && !slot.enabled && !host.writes
           && write() == ITO_LT_BUSY,
           "wrote before selection");
    uint8_t const enabled = 1;
    verify(ito_lt_torrent_select(current, &enabled, 1) == ITO_LT_OK && write() == ITO_LT_BUSY,
           "posted priority opened the gate");
    verify(wait().priorities == 2 && slot.enabled && !host.writes, "notification not confirmed");
    verify(ito_lt_torrent_pause(current, 1) == ITO_LT_OK && write() == ITO_LT_BUSY,
           "pause left ingest armed");
    auto const flushes = host.flushes;
    verify(wait().paused && host.flushes > flushes && write() == ITO_LT_BUSY,
           "pause reported before flush");
    verify(ito_lt_torrent_pause(current, 0) == ITO_LT_OK && !wait().paused, "resume failed");
    verify(write() == ITO_LT_OK && write() == ITO_LT_BUSY, "parallel piece admitted");
    bytes = {'a', 'b', 'c'};
    auto const rejected = wait();
    uint32_t have = 9;
    verify(rejected.ingest == 2 && host.writes == 1 && host.reads == 1 && host.clears == 1
           && ito_lt_torrent_have(current, 0, &have) == ITO_LT_OK && !have,
           "bad bytes verified or missing clear");
    verify(write() == ITO_LT_OK, "retry denied");
    auto const verified = wait();
    verify(!verified.ingest && host.writes == 2 && host.reads == 2 && host.clears == 1
           && ito_lt_torrent_have(current, 0, &have) == ITO_LT_OK && have == 1
           && write() == ITO_LT_INVALID, "verified piece overwritten or missing");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "piece shutdown failed");
}

void loss_requires_survey()
{
    using namespace std::chrono;
    auto const current = open_session(1);
    verify(load(current, metadata()) == ITO_LT_OK, "local admission failed");
    ito_lt_file slot{};
    auto const deadline = steady_clock::now() + seconds(10);
    auto initial = inspect(current, slot);
    while (!initial.checked || !initial.idle) {
        verify(steady_clock::now() < deadline, "admission stalled");
        std::this_thread::yield();
        initial = inspect(current, slot);
    }
    verify(!slot.enabled && !initial.priorities, "selection gate opened at admission");
    uint8_t enabled = 1;
    for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i)
        verify(ito_lt_torrent_post_stats(current) == ITO_LT_OK, "early diagnostic limit");
    verify(ito_lt_torrent_post_stats(current) == ITO_LT_BUSY
           && ito_lt_torrent_select(current, &enabled, 1) == ITO_LT_OK, "priority not submitted");
    auto observed = inspect(current, slot);
    verify(observed.loss_epoch > initial.loss_epoch && observed.priorities == 1,
           "loss was hidden or treated as proof");
    uint8_t const payload[]{'a', 'b', 'c'};
    verify(ito_lt_torrent_piece(current, 0, payload, sizeof(payload)) == ITO_LT_BUSY,
           "new loss left ingest armed");
    while (observed.priorities != 3 || !observed.idle) {
        verify(steady_clock::now() < deadline, "independent survey stalled");
        std::this_thread::yield();
        observed = inspect(current, slot);
    }
    verify(slot.enabled && observed.checked && observed.loss_epoch > initial.loss_epoch,
           "incomplete readback after loss");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "loss shutdown failed");
}
}

int main(int argc, char* argv[])
try {
    using namespace contract::torrent;
    using contract::verify;
    verify(ito_lt_abi_version() == ITO_LT_ABI_VERSION && ito_lt_library_version() == 20016,
           "native handshake");
    if (argc != 1) {
        verify(argc == 2, "unexpected restart arguments");
        std::string_view const role = argv[1];
        if (role == "capture") hold_a_checkpoint_for_the_next_build();
        else if (role == "restart") only_the_compatible_build_can_rehash_the_candidate();
        else throw std::runtime_error("unknown torrent restart role");
        return 0;
    }
    metainfo_requires_bounded_disjoint_storage();
    offline_comparison_rejects_bad_counts_before_hashing();
    validate_inputs();
    only_a_complete_mask_can_change_the_picker();
    a_lost_startup_batch_cannot_certify_an_empty_worker();
    an_overfull_handshake_sample_never_yields_a_prefix();
    controlled_peers_cannot_expand_the_network();
    a_busy_udp_port_cannot_change_the_approved_tcp_listener();
    saturated_receive_returns_the_block_to_the_surviving_peer();
    one_receive_pauses_between_short_v2_pieces_and_resumes_in_order();
    pausing_or_cancelling_discards_the_unread_suffix();
    peer_admission_and_observations_are_bounded();
    only_complete_selected_pieces_can_be_shared();
    capture_requires_exact_disjoint_outputs_and_a_live_generation();
    restart_rehashes_each_candidate_once_and_never_reuses_old_ingress();
    resuming_reselecting_or_submitting_forecloses_restart_even_after_a_pause();
    validate_disk_outputs();
    a_single_outbound_tcp_peer_is_the_only_network_capability();
    outbound_payload_is_blocked();
    downloaded_pieces_do_not_flush_the_group_before_pause();
    a_lost_preference_reply_requires_the_real_picker();
    one_preferred_file_finishes_first_on_a_fresh_picker();
    an_unavailable_v2_piece_layer_leaves_no_pending_verification();
    only_exact_topics_can_authorize_metadata();
    loss_requires_survey();
    failed_piece_requires_a_completed_clear();
    collection_rejects_bad_outputs_unloaded_and_retired_sessions();
    collection_delivers_verified_bytes_without_an_inspection();
    even_rejected_mutations_invalidate_the_previous_readback();
    neutral_queries_preserve_readback_and_only_a_fence_releases_statistics();
    split_priority_notifications_are_rejected_like_a_single_batch();
    a_collected_pause_notice_still_completes_the_flush_fence();
    only_an_independent_survey_can_restore_a_lost_readback();
    damaged_bytes_and_upload_faults_revoke_readback_before_delivery();
    an_upload_fault_can_withdraw_a_verified_reply_until_the_copy();
    cancelled_replies_hold_their_slot_until_a_fenced_drain();
    a_fence_retires_only_replied_reads_while_an_upload_is_pending();
    a_seek_preempts_a_saturated_download_before_the_queue_drains();
    only_outstanding_deadlines_raise_priority_and_cancellation_restores_it();
    cancelled_disk_work_cannot_complete_a_replacement_read();
    malformed_reads_cannot_reuse_earlier_possession();
    failed_read_is_consumed_without_overwriting_caller_memory();
    reset_withdraws_old_have_and_rechecks_at_most_one_copy();
    an_empty_picker_cannot_become_a_recheck_source();
    return 0;
} catch (std::exception const& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
