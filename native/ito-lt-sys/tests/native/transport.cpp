// The transport ABI controls a switch and two independent budgets. Every
// route stays blocked before load, during activation and after withdrawal.
#include "torrent/fixture.hpp"
#include "transport/drift.hpp"
#include "transport/startup.hpp"
#include "transport/withdrawal.hpp"
#include "transport/trackers.hpp"
#include "transport/families.hpp"
#include "transport/rotation.hpp"
#include "transport/pex.hpp"
#include "transport/pex_families.hpp"
#include "transport/proxy.hpp"
#include "transport/listener.hpp"
#include "transport/bind_failures.hpp"
#include "../../cpp/torrent/owner.hpp"
#include <cstddef>
#include <iostream>
#include "transport/inheritance.hpp"

namespace contract::torrent {
static_assert(sizeof(ito_lt_transport) == 12 && offsetof(ito_lt_transport, upload) == 8);

void observed(uint64_t owner, ito_lt_transport expected)
{
    ito_lt_transport actual{51, 52, 53};
    verify(ito_lt_torrent_inspect_transport(owner, &actual) == ITO_LT_OK
           && actual.connections == expected.connections && actual.download == expected.download
           && actual.upload == expected.upload, "wrong transport observation");
}

void invalid_grants(uint64_t owner)
{
    alignas(ito_lt_transport) unsigned char storage[sizeof(ito_lt_transport) + 1]{};
    auto* unaligned = reinterpret_cast<ito_lt_transport*>(storage + 1);
    verify(ito_lt_torrent_inspect_transport(owner, unaligned) == ITO_LT_INVALID
           && ito_lt_torrent_inspect_transport(owner, nullptr) == ITO_LT_INVALID,
           "invalid transport output");
    for (auto count : {0u, ITO_LT_SESSION_CONNECTIONS + 1u, UINT32_MAX})
        verify(ito_lt_torrent_configure_transport(owner, count, 7, 11) == ITO_LT_INVALID,
               "invalid connection count");
    for (auto rate : {0u, ITO_LT_SESSION_RATE + 1u, uint32_t(INT32_MAX), 0x80000001u, UINT32_MAX})
        verify(ito_lt_torrent_configure_transport(owner, 1, rate, 1) == ITO_LT_INVALID
               && ito_lt_torrent_configure_transport(owner, 1, 1, rate) == ITO_LT_INVALID,
               "invalid rate accepted");
    verify(ito_lt_torrent_configure_transport(owner, 0, ITO_LT_UNLIMITED_RATE, ITO_LT_UNLIMITED_RATE) == ITO_LT_INVALID
           && ito_lt_torrent_configure_transport(owner, 1, 0, ITO_LT_UNLIMITED_RATE) == ITO_LT_INVALID
           && ito_lt_torrent_configure_transport(owner, 1, ITO_LT_UNLIMITED_RATE, 0) == ITO_LT_INVALID
           && ito_lt_torrent_configure_transport(owner, 1, 0, 0) == ITO_LT_INVALID
           && ito_lt_torrent_configure_transport(owner, 0, 1, 0) == ITO_LT_INVALID
           && ito_lt_torrent_configure_transport(owner, 0, 0, 1) == ITO_LT_INVALID,
           "invalid closure accepted");
}

void only_swarm_and_tracker_routes_can_support_upload_without_granting_it()
{
    using ito::native::torrent::PeerTransport;
    using ito::native::torrent::loopback::Mode;
    verify(!PeerTransport(0).supports_upload() && !PeerTransport(1234).supports_upload(),
           "metadata or offline transport supports sharing");
    for (auto const& route : {PeerTransport::tracked(), PeerTransport({1234}, 64, 64),
                              PeerTransport({1234}, 64, 64, Mode::plaintext)}) {
        verify(route.supports_upload() && !route.granted() && !route.open() && !route.uploaded(),
               "supported transport already granted payload");
    }
}

void exact_transport()
{
    auto const owner = open_session(128);
    ito_lt_transport actual{91, 92, 93};
    verify(ito_lt_torrent_inspect_transport(owner, &actual) == ITO_LT_INVALID
           && actual.connections == 91 && actual.download == 92 && actual.upload == 93
           && ito_lt_torrent_configure_transport(owner, 1, 1, 1) == ITO_LT_INVALID,
           "unloaded owner accepted transport");
    verify(load(owner, metadata()) == ITO_LT_OK, "transport load failed");
    observed(owner, {});
    constexpr uint32_t max = ITO_LT_SESSION_RATE;
    constexpr uint32_t unlimited = ITO_LT_UNLIMITED_RATE;
    for (auto request : {ito_lt_transport{1, 1, 1},
                          ito_lt_transport{ITO_LT_SESSION_CONNECTIONS, max, max},
                          ito_lt_transport{4, unlimited, max},
                          ito_lt_transport{4, 1, unlimited},
                          ito_lt_transport{4, unlimited, unlimited},
                          ito_lt_transport{4, unlimited, unlimited},
                          ito_lt_transport{},
                          ito_lt_transport{4, 2048, 1024}, ito_lt_transport{}}) {
        verify(ito_lt_torrent_configure_transport(owner, request.connections, request.download,
            request.upload) == ITO_LT_OK, "valid assignment failed");
        invalid_grants(owner);
        observed(owner, request);
    }
    verify(ito_lt_torrent_close(owner) == ITO_LT_OK, "transport close failed");
    verify(ito_lt_torrent_inspect_transport(owner, &actual) == ITO_LT_STALE
           && actual.connections == 91 && actual.download == 92 && actual.upload == 93
           && ito_lt_torrent_configure_transport(owner, 0, 0, 0) == ITO_LT_STALE
           && ito_lt_torrent_configure_transport(owner, 1, ITO_LT_UNLIMITED_RATE, 1) == ITO_LT_STALE,
           "retired transport remained reachable");
}

void failure_preserves_withdrawal()
{
    using ito::native::torrent::Owner;
    Owner owner(128);
    auto const bytes = metadata();
    verify(owner.load(reinterpret_cast<uint8_t const*>(bytes.data()), uint32_t(bytes.size())) == ITO_LT_OK,
           "failed owner load");
    verify(owner.configure_transport({3, 17, 31}) == ITO_LT_OK, "initial assignment");
    verify(owner.call([](Owner&) { return ITO_LT_FAILED; }) == ITO_LT_FAILED, "fault injection");
    ito_lt_transport actual{13, 7, 1};
    verify(owner.inspect_transport(actual) == ITO_LT_OK
           && !actual.connections && !actual.download && !actual.upload,
           "operation failure left an outbound switch enabled");
    verify(owner.configure_transport({3, 17, 31}) == ITO_LT_FAILED
           && owner.configure_transport({}) == ITO_LT_OK, "failed owner lost withdrawal");
}
}

#ifdef _WIN32
int main(int argc, char** argv)
#else
int main()
#endif
try {
#ifdef _WIN32
    if (argc == 2) return contract::inheritance::wait_for_parent(argv[1]);
    if (argc == 5)
        return contract::listener_test::exclusive::contender(argv[1], argv[2], argv[3], argv[4]);
    if (argc != 1) return 1;
#endif
    contract::inheritance::network_sockets_stay_with_the_parent();
    contract::torrent::startup::only_the_swarm_class_gets_one_initial_credit_before_connecting();
    contract::torrent::startup::low_rates_and_uncapped_metadata_keep_the_original_scheduler();
    contract::torrent::startup::reapplying_or_reopening_a_grant_cannot_mint_more_bandwidth();
    contract::torrent::startup::a_free_direction_preserves_the_other_allowance();
    for (bool unlimited_upload : {false, true})
        contract::torrent::startup::withdrawal_settles_disconnected_requests_before_reopening(unlimited_upload);
    contract::torrent::only_swarm_and_tracker_routes_can_support_upload_without_granting_it();
    contract::torrent::exact_transport();
    contract::torrent::failure_preserves_withdrawal();
    contract::torrent::an_unprovable_withdrawal_retires_the_session();
    contract::torrent::a_retired_slot_can_only_confirm_closure_or_be_released();
    contract::torrent::tracker_identity_rejects_send_limit_drift();
    contract::torrent::reject_physical_drift();
    contract::torrent::tracker_contract();
    contract::torrent::exchange::outbound_ipv6_follows_the_grant_across_roster_and_pex();
    for (bool site : {false, true})
        contract::torrent::an_outbound_family_is_not_a_source_or_a_listener(site);
    contract::torrent::roster_limits();
    contract::torrent::an_aggregate_roster_never_expands_a_source_page();
    contract::torrent::invalid_encodings_never_reach_a_retired_owner();
    contract::torrent::both_filters_and_roster_follow_listener_families();
    contract::torrent::rotation::a_new_dht_generation_keeps_only_independent_retry_sources();
    contract::torrent::rotation::only_idle_entries_rotate_and_a_large_offer_retains_a_prefix();
    contract::torrent::rotation::repeated_idle_peers_yield_in_admission_order_when_other_slots_run_out();
    for (bool ipv6 : {false, true})
        contract::torrent::rotation::evicted_pair_leaves_the_retry_cache_even_when_both_filters_still_match(ipv6);
    contract::torrent::exchange::grants();
    contract::torrent::exchange::limits();
    contract::torrent::exchange::families_are_gated_by_the_current_grant();
    contract::torrent::exchange::both_families_share_one_frame_and_page_budget();
    contract::torrent::exchange::rotating_publishers_cannot_reset_the_one_minute_budget();
    contract::torrent::exchange::abi();
    contract::proxy_test::tcp_only();
    contract::listener_test::run();
    contract::listener_test::an_old_bind_error_cannot_certify_a_replacement();
    contract::listener_test::only_one_expected_bind_failure_per_family_survives_rollback();
    return 0;
} catch (std::exception const& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
