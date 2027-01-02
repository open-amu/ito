// Controlled peer sessions have explicit local endpoints, fixed protocol
// settings and independent rates. Handshakes never grant payload rights.
#pragma once

#include "loopback.hpp"
#include "../../../cpp/torrent/connected_peers.hpp"
#include "../../../cpp/torrent/registry.hpp"
#include "../../../cpp/torrent/selection.hpp"
#include <array>
#include <chrono>
#include <future>
#include <thread>

namespace contract::torrent {
static_assert(ITO_LT_MAX_CONNECTED_PEERS == ITO_LT_SESSION_CONNECTIONS
              && sizeof(ito_lt_connected_peer) == 104
              && offsetof(ito_lt_connected_peer, client_size) == 36);
static_assert(sizeof(ito_lt_swarm) == 72 && offsetof(ito_lt_swarm, eligible) == 32
              && offsetof(ito_lt_swarm, upload_limit) == 48
              && offsetof(ito_lt_swarm, accepted_bytes) == 56
              && offsetof(ito_lt_swarm, pex_peers) == 64);

inline void an_overfull_handshake_sample_never_yields_a_prefix()
{
    struct Peer {
        bool retiring;
        bool is_disconnecting() const { return retiring; }
    };
    ito::native::torrent::ConnectedPeers sample;
    ito_lt_connected_peers page{};
    lt::peer_info info{};
    for (unsigned i = 0; i < ITO_LT_MAX_CONNECTED_PEERS; ++i) {
        info.ip = {lt::address_v4::loopback(), uint16_t(4000 + i)};
        sample.record(Peer{false}, info);
    }
    sample.record(Peer{true}, info);
    verify(sample.publish(page, ITO_LT_MAX_CONNECTED_PEERS) == ITO_LT_OK
           && page.count == ITO_LT_MAX_CONNECTED_PEERS
           && page.rows[page.count - 1].address.port == 3999 + page.count,
           "a retiring peer displaced a completed handshake");
    page.count = UINT32_MAX;
    verify(sample.publish(page, ITO_LT_MAX_CONNECTED_PEERS - 1) == ITO_LT_BUSY
           && page.count == UINT32_MAX, "a smaller grant exposed an old sample");
    info.ip.port(5000);
    sample.record(Peer{false}, info);
    sample.record(Peer{true}, info);
    for (int repeat = 0; repeat < 2; ++repeat)
        verify(sample.publish(page, ITO_LT_MAX_CONNECTED_PEERS) == ITO_LT_BUSY
               && page.count == UINT32_MAX, "overfull sample leaked a partial page");
}

inline void controlled_peers_cannot_expand_the_network()
{
    using sp = lt::settings_pack;
    ito::native::ManagedDisk disk;
    ito::native::torrent::PeerTransport network({1, 65535}, 2345, 6789);
    auto settings = network.settings(disk, 64);
    int const handles = lt::max_open_files();
    int const ceiling = std::min(ITO_LT_SESSION_CONNECTIONS, std::max(5, (handles - 20) * 8 / 10));
    verify(settings.settings.get_int(sp::connections_limit) == ceiling,
           "incorrect requested connection ceiling");
    verify_closed_settings(settings.settings, settings.ip_filter);
    lt::session backend(std::move(settings));
    verify_closed_settings(backend.get_settings(), backend.get_ip_filter());
    verify(!backend.is_listening() && !backend.listen_port(), "listener started without a grant");
    for (auto key : {sp::connections_limit, sp::connections_slack, sp::max_peer_recv_buffer_size,
                     sp::send_buffer_low_watermark, sp::send_buffer_watermark,
                     sp::max_allowed_in_request_queue}) {
        int const original = backend.get_settings().get_int(key);
        lt::settings_pack drift;
        drift.set_int(key, key == sp::send_buffer_low_watermark ? ITO_LT_BLOCK : original + 1);
        backend.apply_settings(drift);
        bool refused = false;
        try {
            network.activate(backend);
        } catch (std::runtime_error const&) {
            refused = true;
        }
        verify(refused && !backend.is_listening(), "mismatched live peer limit accepted");
        verify_closed_settings(backend.get_settings(), backend.get_ip_filter());
        drift.set_int(key, original);
        backend.apply_settings(drift);
    }
    network.activate(backend);
    bool refused = false;
    try {
        ito::native::network::verify_idle(backend, 0);
    } catch (std::runtime_error const&) {
        refused = true;
    }
    verify(refused, "closed startup accepted a live listener");
    auto const policy = backend.get_settings();
    auto const filter = backend.get_ip_filter();
    verify(backend.is_listening() && backend.listen_port() && !backend.is_dht_running(),
           "swarm lacks loopback listener");
#ifdef _WIN32
    auto const listener = "127.0.0.1:" + std::to_string(backend.listen_port());
    verify(policy.get_int(sp::max_retry_port_bind) == 0
           && !policy.get_bool(sp::listen_system_port_fallback), "unexpected loopback fallback");
#else
    auto const listener = "127.0.0.1:0";
#endif
    verify(policy.get_str(sp::listen_interfaces) == listener
           && policy.get_str(sp::outgoing_interfaces) == "127.0.0.1"
           && policy.get_bool(sp::enable_incoming_tcp) && policy.get_bool(sp::enable_outgoing_tcp)
           && policy.get_bool(sp::allow_multiple_connections_per_ip)
           && policy.get_int(sp::connections_limit) == ceiling
           && policy.get_int(sp::connections_slack) == 0
           && policy.get_int(sp::max_peer_recv_buffer_size) == 512 * 1024
           && policy.get_int(sp::max_allowed_in_request_queue) == ITO_LT_UPLOAD_JOBS
           && policy.get_int(sp::allowed_fast_set_size) == 0, "unbounded swarm");
    verify(policy.get_int(sp::in_enc_policy) == sp::pe_forced
           && policy.get_int(sp::out_enc_policy) == sp::pe_forced
           && policy.get_int(sp::allowed_enc_level) == sp::pe_rc4, "plaintext allowed");
    for (auto key : {sp::enable_dht, sp::enable_lsd, sp::enable_upnp, sp::enable_natpmp,
                     sp::enable_ip_notifier, sp::enable_outgoing_utp, sp::enable_incoming_utp})
        verify(!policy.get_bool(key), "unexpected network capability");
    for (auto address : {"0.0.0.0", "127.0.0.2", "255.255.255.255", "::", "::1", "::ffff:127.0.0.1"})
        verify(filter.access(lt::make_address(address)) == lt::ip_filter::blocked,
               "unexpected peer allowed");
    namespace loopback = ito::native::torrent::loopback;
    verify(policy.get_int(sp::send_buffer_low_watermark) == 2 * ITO_LT_BLOCK
           && policy.get_int(sp::send_buffer_watermark) == 2 * ITO_LT_BLOCK,
           "wrong initial peer send window");
    auto plain = policy;
    plain.set_int(sp::send_buffer_low_watermark, ITO_LT_BLOCK);
    plain.set_int(sp::send_buffer_watermark, 3 * ITO_LT_BLOCK);
    plain.set_int(sp::max_allowed_in_request_queue, 1);
    loopback::configure(plain, loopback::Mode::plaintext);
    verify(plain.get_int(sp::in_enc_policy) == sp::pe_disabled
           && plain.get_int(sp::out_enc_policy) == sp::pe_disabled
           && loopback::limits(plain, loopback::Mode::plaintext)
           && !loopback::limits(plain, loopback::Mode::encrypted)
           && !loopback::limits(policy, loopback::Mode::plaintext), "mode drift accepted");
    auto const local = lt::make_address("127.0.0.1");
    verify(backend.get_peer_class_filter().access(local) == 1u, "privileged local peer");
    auto const ports = network.permitted_ports();
    verify(!ports.access(1) && !ports.access(65535)
           && ports.access(0) && ports.access(2) && ports.access(65534), "peer port filter");
}

// Hold an owner turn so close must wait. Once revoked, a competing
// observation must fail stale, even before the owner has been destroyed.
inline void closing_rejects_new_peer_observations(uint64_t session)
{
    using namespace std::chrono;
    using namespace ito::native::torrent;
    std::future<uint32_t> closing;
    ito_lt_connected_peers page{};
    page.count = UINT32_MAX;
    auto const result = torrents().call(session, [&](Owner&) -> uint32_t {
        if (ito_lt_torrent_connected_peers(session, &page) != ITO_LT_BUSY) return ITO_LT_FAILED;
        closing = std::async(std::launch::async, [session] { return ito_lt_torrent_close(session); });
        auto const deadline = steady_clock::now() + seconds(10);
        while (steady_clock::now() < deadline) {
            auto const status = ito_lt_torrent_connected_peers(session, &page);
            if (status == ITO_LT_STALE && closing.wait_for(seconds(0)) == std::future_status::timeout)
                return ITO_LT_OK;
            if (status != ITO_LT_BUSY) return ITO_LT_FAILED;
            std::this_thread::yield();
        }
        return ITO_LT_FAILED;
    });
    verify(result == ITO_LT_OK && closing.get() == ITO_LT_OK && page.count == UINT32_MAX,
           "closing let a late peer observation enter the owner");
}

inline void peer_admission_and_observations_are_bounded()
{
    uint64_t session = 777;
    uint16_t const ports[ITO_LT_MAX_SEEDS + 1]{1, 2, 3, 4, 5, 6, 7, 65535, 8};
    auto open = [&](uint32_t n, uint32_t down, uint32_t up) {
        return ito_lt_torrent_open_swarm(1024, ports, n, down, up, 0, &session);
    };
    uint16_t const invalid[]{1, 1, 0};
    verify(ito_lt_torrent_open_swarm(1, ports, 1, 1, 1, 2, &session) == ITO_LT_INVALID
           && open(0, 1, 1) == ITO_LT_INVALID && open(ITO_LT_MAX_SEEDS + 1, 1, 1) == ITO_LT_INVALID
           && ito_lt_torrent_open_swarm(0, ports, 1, 1, 1, 0, &session) == ITO_LT_INVALID
           && ito_lt_torrent_open_swarm(1025, ports, 1, 1, 1, 0, &session) == ITO_LT_INVALID
           && ito_lt_torrent_open_swarm(1, ports, 1, 1, 1, 0, nullptr) == ITO_LT_INVALID
           && ito_lt_torrent_open_swarm(1, nullptr, 1, 1, 1, 0, &session) == ITO_LT_INVALID
           && ito_lt_torrent_open_swarm(1, invalid, 2, 1, 1, 0, &session) == ITO_LT_INVALID
           && ito_lt_torrent_open_swarm(1, invalid + 1, 2, 1, 1, 0, &session) == ITO_LT_INVALID
           && ito_lt_torrent_open_swarm(1, reinterpret_cast<uint16_t*>(&session), 1, 1, 1, 0,
                                         &session) == ITO_LT_INVALID, "bad swarm accepted");
    for (auto bound : {0u, ITO_LT_SESSION_RATE + 1u, uint32_t(INT32_MAX), UINT32_MAX})
        verify(open(1, bound, 1) == ITO_LT_INVALID && open(1, 1, bound) == ITO_LT_INVALID,
               "unlimited rate");
    verify(session == 777, "failed admission touched output");
    verify(ito_lt_torrent_open_swarm(8, ports, 4, 1, 1, 1, &session) == ITO_LT_OK,
           "plain loopback opt-in failed");
    auto const retired = session;
    closing_rejects_new_peer_observations(session);

    ito_lt_swarm observed{};
    ito_lt_connected_peers page{};
    page.count = UINT32_MAX;
    uint32_t constexpr max = ITO_LT_SESSION_RATE;
    for (auto limit : {1u, max}) {
        auto const up = limit == 1 ? max : 1;
        verify(open(ITO_LT_MAX_SEEDS, limit, up) == ITO_LT_OK, "failed to open bounded swarm");
        verify(session != retired && ito_lt_torrent_connected_peers(retired, &page) == ITO_LT_STALE
               && page.count == UINT32_MAX, "stale peer observation reached a new generation");
        verify(ito_lt_torrent_swarm(session, nullptr) == ITO_LT_INVALID, "null swarm output");
        verify(ito_lt_torrent_swarm(session, &observed) == ITO_LT_INVALID, "observed an empty swarm");
        verify(ito_lt_torrent_connected_peers(session, nullptr) == ITO_LT_INVALID
               && ito_lt_torrent_connected_peers(session, &page) == ITO_LT_INVALID
               && page.count == UINT32_MAX, "published a page without a torrent");
        verify(ito_lt_torrent_set_upload(session, 1) == ITO_LT_INVALID, "armed an empty swarm");
        verify(admit(session, "magnet:?xt=urn:btih:" + std::string(40, '4')) == ITO_LT_OK
               && ito_lt_torrent_set_upload(session, 2) == ITO_LT_INVALID
               && ito_lt_torrent_set_upload(session, 1) == ITO_LT_BUSY
               && ito_lt_torrent_set_upload(session, 0) == ITO_LT_OK
               && ito_lt_torrent_set_upload(session, 0) == ITO_LT_OK, "unexpected upload rights");
        reject_managed_transport(session);
        verify(ito_lt_torrent_connected_peers(session, &page) == ITO_LT_BUSY
               && page.count == UINT32_MAX, "disclosed metadata peers");
        verify(ito_lt_torrent_swarm(session, &observed) == ITO_LT_OK
               && observed.download_limit == limit && observed.upload_limit == up
               && !observed.pex_peers
               && !observed.upload_enabled && !observed.eligible && !observed.uploaded_bytes
               && !observed.upload_fault && !observed.upload_pending, "swarm observation mismatch");
        verify(ito_lt_torrent_close(session) == ITO_LT_OK
               && ito_lt_torrent_connected_peers(session, &page) == ITO_LT_STALE
               && page.count == UINT32_MAX
               && ito_lt_torrent_swarm(session, &observed) == ITO_LT_STALE
               && ito_lt_torrent_set_upload(session, 1) == ITO_LT_STALE, "stale session admitted");
    }
    for (auto seed : {false, true}) {
        auto const result = seed ? ito_lt_torrent_open_loopback(8, 1, &session)
                                 : ito_lt_torrent_open(8, &session);
        verify(result == ITO_LT_OK && ito_lt_torrent_swarm(session, &observed) == ITO_LT_INVALID
               && ito_lt_torrent_set_upload(session, 0) == ITO_LT_INVALID
               && ito_lt_torrent_close(session) == ITO_LT_OK, "changed legacy session policy");
    }
}

inline void only_complete_selected_pieces_can_be_shared()
{
    using namespace ito::native::torrent;
    auto const yes = lt::default_priority;
    auto const no = lt::dont_download;
    lt::file_storage files;
    files.add_file("x/a", ITO_LT_BLOCK + 9);
    files.add_file("x/b", 1);
    files.add_file("x/c", ITO_LT_BLOCK - 11);
    files.add_file("x/pad", ITO_LT_BLOCK + 1, lt::file_storage::flag_pad_file);
    files.add_file("x/last", 3);
    files.set_piece_length(ITO_LT_BLOCK);
    files.set_num_pieces(4);
    verify(shareable_pieces(files, {yes, no, yes, no, yes})
           == std::vector<bool>({true, false, false, true}), "unselected boundary data shared");
    verify(shareable_pieces(files, {yes, yes, yes, no, no})
           == std::vector<bool>({true, true, false, false}), "padding granted a piece");
    verify(shareable_pieces(files, {no, yes, yes, no, no})
           == std::vector<bool>({false, false, false, false}), "unselected prefix leaked");
}
}
