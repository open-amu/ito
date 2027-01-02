// Exercise the production disk implementation with no file handles, paths
// or network peers. The host controls every reply and cancellation point.
#include "disk/hash.hpp"
#include "disk/stream.hpp"
#include "disk/hash_reuse.hpp"
#include "disk/leaf.hpp"
#include "disk/lifecycle.hpp"
#include "disk/flush.hpp"
#include "disk/admission.hpp"
#include "disk/backpressure.hpp"
#include "disk/budget.hpp"
#include "disk/burst.hpp"
#include "disk/coalesce.hpp"
#include "disk/layout.hpp"
#include "disk/upload.hpp"
#include "disk/upload_cache.hpp"
#include "disk/upload_capacity.hpp"
#include "disk/upload_hit.hpp"
#include "disk/upload_priority.hpp"
#include "disk/preload_failure.hpp"
#include "disk/preload_order.hpp"
#include "disk/wait.hpp"
#include <cstddef>
#include <iostream>
#include <limits>
#include <string_view>

namespace contract::disk {
static_assert(sizeof(ito_lt_request) == 24 && offsetof(ito_lt_request, kind) == 16);

void malformed_replies_preserve_the_original_ticket_and_owned_bytes()
{
    Fixture f;
    f.empty();
    verify(f.host.complete(1, 1, nullptr, 0) == ITO_LT_STALE, "early reply accepted");
    std::string bytes("last-nine");
    f.disk->async_write(f.storage, {last, 0, 9}, bytes.data(), {},
        [&](auto const& error) { verify(!error && !f.host.idle(), "write completion order"); });
    bytes.assign(9, 'x');
    auto const write = f.take(ITO_LT_WRITE, 2 * block, 9);
    verify(std::string(f.data.begin(), f.data.begin() + 9) == "last-nine", "borrowed write buffer");
    verify(f.host.complete(write + 1, 1, nullptr, 0) == ITO_LT_STALE
           && f.host.complete(write, 2, nullptr, 0) == ITO_LT_INVALID
           && f.host.complete(write, 1, f.data.data(), 1) == ITO_LT_INVALID,
           "bad write reply accepted");
    verify(f.host.complete(write, 1, nullptr, 0) == ITO_LT_OK
           && f.host.complete(write, 1, nullptr, 0) == ITO_LT_STALE, "reused write ticket");
    f.next();
    f.disk->async_read(f.storage, {last, 5, 4}, [](auto buffer, auto const& error) {
        verify(!error && buffer && std::string(buffer.data(), buffer.size()) == "nine", "read bytes");
    });
    auto const read = f.take(ITO_LT_READ, 2 * block + 5, 4);
    std::array<uint8_t, 5> reply{'n', 'i', 'n', 'e', '!'};
    verify(f.host.complete(write, 1, reply.data(), 4) == ITO_LT_STALE
           && f.host.complete(read, 1, nullptr, 4) == ITO_LT_INVALID
           && f.host.complete(read, 1, reply.data(), 3) == ITO_LT_INVALID
           && f.host.complete(read, 1, reply.data(), 5) == ITO_LT_INVALID
           && f.host.complete(read, 0, reply.data(), 4) == ITO_LT_INVALID,
           "bad read reply accepted");
    verify(f.host.complete(read, 1, reply.data(), 4) == ITO_LT_OK, "valid read rejected");
    reply.fill(0);
    f.next();
    verify(f.host.idle() && !f.host.failed(), "ticket validation damaged transfer");
}

void invalid_transfer_ranges_never_escape_the_worker()
{
    for (auto range : {lt::peer_request{last, 0, 10}, {last, -1, 2}, {first, 0, block + 1},
                       {first, 0, 0}, {first, std::numeric_limits<int>::max(), 1},
                       {lt::piece_index_t{2}, 0, 1}, {lt::piece_index_t{-1}, 0, 1}}) {
        Fixture f;
        f.disk->async_read(f.storage, range, [](auto buffer, auto const& error) {
            verify(error && !buffer, "out of bounds read succeeded");
        });
        f.next();
        f.retired();
        verify(f.host.failed(), "invalid read not observable");
    }
    for (auto range : {lt::peer_request{first, 1, 4}, {last, 0, 10}, {first, 0, block + 1}}) {
        Fixture f;
        std::array<char, block> bytes{};
        f.disk->async_write(f.storage, range, bytes.data(), {},
            [](auto const& error) { verify(bool(error), "out of bounds write succeeded"); });
        f.next();
        f.retired();
        verify(f.host.failed(), "invalid write not observable");
    }
}

void denied_host_reads_never_return_a_buffer()
{
    Fixture f;
    f.disk->async_read(f.storage, {first, 0, block}, [](auto buffer, auto const& error) {
        verify(error && !buffer, "host error returned bytes");
    });
    auto const ticket = f.take(ITO_LT_READ, 0, block);
    verify(f.host.complete(ticket, 0, nullptr, 0) == ITO_LT_OK, "host error rejected");
    f.next();
    verify(f.host.idle() && f.host.failed(), "host failure lost");
}
}

int main(int argc, char* argv[]) try
{
    using namespace contract::disk;
    if (argc != 1) {
        verify(argc == 2, "unexpected restart arguments");
        auto const saturated = [] {
            std::cout << "saturated" << std::endl;
            std::cin.get();
            throw std::runtime_error("supervisor released a saturated owner");
        };
        std::string_view const role = argv[1];
        if (role == "writes") {
            a_direct_excess_write_cancels_without_clearing_or_retiring_the_disk(saturated);
        } else if (role == "uploads") {
            upload_buffers_count_until_the_peer_releases_them(saturated);
        } else if (role == "recover") {
            a_direct_excess_write_cancels_without_clearing_or_retiring_the_disk();
            upload_buffers_count_until_the_peer_releases_them();
        } else throw std::runtime_error("unknown disk restart role");
        return 0;
    }
    no_hint_bypasses_authority_geometry_or_pending_ordinary_work();
    a_preview_uses_one_permit_and_never_counts_as_a_peer_request();
    another_verified_piece_skips_only_the_preview_and_never_a_flush();
    a_cancelled_or_revoked_preview_cannot_seed_a_later_demand();
    a_foreground_write_or_clear_makes_the_preview_unusable();
    failed_or_corrupt_preview_reads_revoke_without_delivering_data();
    abort_joins_the_worker_and_retires_one_unanswered_preview();
    the_upload_gate_outlives_the_owner_but_its_grant_does_not();
    cancellation_or_a_second_connection_before_demand_forces_a_new_fill();
    a_private_copy_survives_hint_cancellation_but_never_revocation();
    a_retired_read_cannot_fault_or_cancel_a_new_grant();
    posted_and_held_upload_hits_skip_the_worker_but_keep_their_permits();
    revocation_rejects_a_posted_upload_hit_before_handoff();
    a_cached_upload_waits_for_the_earlier_flush_and_its_callback();
    a_queued_mutation_prevents_a_hit_on_the_previous_verified_bytes();
    a_reentrant_upload_cannot_skip_an_unfinished_disk_callback();
    a_verified_piece_cannot_authorize_another_storage_or_an_invalid_range();
    only_the_current_grant_can_reuse_an_unmodified_piece();
    upload_reservations_obey_the_byte_limit_before_allocating_payloads();
    direct_and_queued_hits_protect_the_touched_piece_from_eviction();
    writes_and_clears_only_invalidate_the_affected_upload_piece();
    a_new_upload_grant_must_refill_every_previous_slot();
    a_write_interrupts_partial_verification_without_faulting_the_piece();
    playback_and_writes_preempt_a_full_queue_of_maximum_piece_uploads();
    upload_buffers_count_until_the_peer_releases_them();
    no_stale_or_suspect_bytes_can_reach_a_peer();
    large_uploads_reread_the_block_on_every_hit();
    the_final_byte_of_the_maximum_layout_keeps_its_full_offset();
    the_layout_limit_counts_padding_and_empty_files();
    malformed_replies_preserve_the_original_ticket_and_owned_bytes();
    invalid_transfer_ranges_never_escape_the_worker();
    read_buffer_ownership_outlives_the_worker();
    denied_host_reads_never_return_a_buffer();
    invalid_leaf_inputs_leave_the_previous_output_untouched();
    full_and_short_leaves_match_upstream_at_unaligned_offsets();
    a_verified_piece_still_requires_the_full_reread_blocks();
    odd_v1_blocks_reject_missing_duplicate_and_cancelled_bytes();
    hybrid_hashes_include_padding_only_for_v1();
    v2_only_and_hash2_read_the_unpadded_file_range();
    v1_final_piece_has_no_implicit_tail();
    a_maximum_piece_hashes_in_whole_transfers();
    alternating_full_and_short_hashes_use_only_the_current_reply();
    an_interrupted_second_read_retires_once_without_a_proof_or_flush();
    missing_hash_slots_and_out_of_bounds_reads_never_reach_the_host();
    pause_flushes_and_preserves_the_storage_for_later_clears();
    overlapping_releases_and_stops_wait_for_prior_writes_and_clears();
    a_failed_clear_never_publishes_a_retry_credential();
    close_and_detach_revoke_unanswered_tickets_and_retire_every_callback();
    eight_full_peer_buffers_can_finish_four_maximum_pieces_during_playback();
    a_hash_mismatch_per_block_preserves_every_clear_and_allows_retry();
    each_job_class_has_its_own_last_credit();
    a_direct_excess_write_cancels_without_clearing_or_retiring_the_disk();
    playback_overflow_revokes_the_unanswered_ticket_and_drains_every_read();
    a_full_release_queue_preserves_writes_and_returns_credit_after_callback_delivery();
    an_unrepresentable_stop_retires_the_session_without_losing_callbacks();
    the_write_after_one_full_transfer_throttles_and_wakes_exactly_once();
    throttle_subscriptions_do_not_retain_peers_or_wake_a_retired_session();
    a_hundred_receivers_recheck_the_watermark_when_a_wake_refills_the_disk();
    a_burst_wakes_each_peer_once_after_the_last_hash_even_with_playback_queued();
    queued_reads_share_transfers_within_one_piece();
    queued_writes_merge_until_a_short_block_or_flush();
    a_short_final_block_joins_its_neighbours();
    a_failed_transfer_fails_every_member_and_never_merges_a_malformed_job();
    a_waiter_sees_each_request_once_and_cancellation_releases_it();
    a_failed_consumer_retires_the_published_ticket_before_returning();
    a_session_cannot_acquire_two_storage_owners();
    only_fresh_unlinked_storage_can_enter_the_checked_phase();
    a_reset_authorizes_exactly_one_empty_picker();
    priorities_must_describe_every_slot_and_exclude_padding();
    path_mutations_are_denied_without_consulting_the_host();
} catch (std::exception const& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
