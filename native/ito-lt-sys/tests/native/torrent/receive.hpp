// Two inbound loopback peers announce the same block. Keep one choked
// until the picker has recovered the request from the saturated connection.
#pragma once

#include "../length.hpp"
#include "upload.hpp"
#include "../../../cpp/disk/disk.hpp"
#include "../../../cpp/torrent/receive.hpp"
#include <boost/asio/write.hpp>

namespace contract::torrent {
namespace receive {
inline lt::session_params settings(ito::native::ManagedDisk& disk)
{
    using sp = lt::settings_pack;
    namespace cat = lt::alert_category;
    auto params = upload::settings(true);
    disk.configure(params);
    ito::native::torrent::ReceiveLimits::apply(params.settings);
    params.settings.set_bool(sp::allow_multiple_connections_per_ip, true);
    params.settings.set_int(sp::in_enc_policy, sp::pe_disabled);
    params.settings.set_int(sp::alert_mask, cat::error | cat::status | cat::storage
                            | cat::connect | cat::block_progress);
    return params;
}

struct Receiver {
    ito::native::ManagedDisk disk;
    lt::session backend{settings(disk)};
    Transfer bytes = transfer();
    unsigned writes = 0;
    unsigned reads = 0;
    unsigned connections = 0;
    unsigned requests = 0;
    lt::tcp::endpoint requested;
    lt::tcp::endpoint rejected;

    ~Receiver() { disk.cancel(); }

    void service()
    {
        ito_lt_request job{};
        verify(disk.poll(job, bytes.data()) == ITO_LT_OK, "receive pressure poisoned the disk");
        if (!job.ticket) return;
        bool const read = job.kind == ITO_LT_READ;
        if (job.kind != ITO_LT_FLUSH) {
            verify(!job.offset && job.length == 3 && bytes[0] == 'a' && bytes[1] == 'b'
                   && bytes[2] == 'c', "unexpected block after receive pressure");
            if (read) ++reads;
            else verify(job.kind == ITO_LT_WRITE && ++writes == 1, "unexpected write or clear");
        }
        verify(disk.complete(job.ticket, 1, read ? bytes.data() : nullptr, read ? 3 : 0)
               == ITO_LT_OK, "receive disk completion failed");
    }

    void observe()
    {
        std::vector<lt::alert*> alerts;
        backend.pop_alerts(&alerts);
        for (auto const* event : alerts) {
            verify(!lt::alert_cast<lt::alerts_dropped_alert>(event)
                   && !lt::alert_cast<lt::file_error_alert>(event)
                   && !lt::alert_cast<lt::torrent_error_alert>(event)
                   && !lt::alert_cast<lt::hash_failed_alert>(event)
                   && !lt::alert_cast<lt::peer_error_alert>(event),
                   "receive pressure caused an error or lost evidence");
            if (lt::alert_cast<lt::peer_connect_alert>(event)) ++connections;
            if (auto const* block = lt::alert_cast<lt::block_downloading_alert>(event)) {
                verify(block->piece_index == lt::piece_index_t{0} && !block->block_index,
                       "unexpected block requested");
                requested = block->endpoint;
                ++requests;
            }
            if (auto const* drop = lt::alert_cast<lt::peer_disconnected_alert>(event)) {
                verify(!rejected.port() && drop->error == lt::errors::no_memory
                       && drop->op == lt::operation_t::file_write, "unexpected peer disconnect");
                rejected = drop->endpoint;
            }
        }
    }

    template<class Done>
    void until(Done done, char const* failure)
    {
        using namespace std::chrono;
        auto const deadline = steady_clock::now() + seconds(8);
        while (!done()) {
            verify(steady_clock::now() < deadline, failure);
            service();
            observe();
            std::this_thread::yield();
        }
    }
};

inline void connect(lt::tcp::socket& peer, uint16_t port, lt::sha1_hash const& hash, char id)
{
    peer.connect({lt::make_address("127.0.0.1"), port});
    auto const handshake = "\x13" "BitTorrent protocol" + std::string(8, '\0')
        + hash.to_string() + std::string(20, id) + std::string("\0\0\0\x02\x05\x80", 6);
    boost::asio::write(peer, boost::asio::buffer(handshake));
}

inline void supply(Receiver& receiver, lt::tcp::socket& peer, unsigned request)
{
    std::string const unchoke("\0\0\0\x01\x01", 5);
    boost::asio::write(peer, boost::asio::buffer(unchoke));
    receiver.until([&] { return receiver.requests == request; }, "picker did not request block");
    verify(receiver.requested == peer.local_endpoint(), "request routed to the wrong peer");
    auto const piece = std::string("\0\0\0\x0c\x07", 5) + std::string(8, '\0') + "abc";
    boost::asio::write(peer, boost::asio::buffer(piece));
}
}

inline void saturated_receive_returns_the_block_to_the_surviving_peer()
{
    using ito::native::disk::JobBudget;
    using ito::native::disk::Work;
    receive::Receiver receiver;
    auto const bytes = metadata();
    auto params = ito::native::torrent::admission(ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(bytes.data()), contract::abi_length(bytes.size())));
    verify(bool(params.ti), "missing receive metadata");
    params.file_priorities.front() = lt::default_priority;
    params.flags &= ~(lt::torrent_flags::upload_mode | lt::torrent_flags::default_dont_download);
    // Inject only the pressure signal. The picker, network and disk are real.
    auto const budget = std::make_shared<JobBudget>();
    params.extensions.emplace_back([budget](lt::torrent_handle const&, lt::client_data_t) {
        for (unsigned i = 0; i < JobBudget::writes; ++i) budget->take(Work::write);
        return std::make_shared<ito::native::torrent::ReceiveGate>(budget);
    });
    auto const handle = receiver.backend.add_torrent(params);
    receiver.until([&] {
        return receiver.backend.listen_port() && handle.status({}).state == lt::torrent_status::downloading;
    }, "receiver not ready");
    lt::io_context context;
    lt::tcp::socket first(context), second(context);
    auto const hash = handle.info_hashes().v1;
    receive::connect(first, receiver.backend.listen_port(), hash, 'A');
    receive::connect(second, receiver.backend.listen_port(), hash, 'B');
    receiver.until([&] { return receiver.connections == 2; }, "expected two connected peers");
    receive::supply(receiver, first, 1);
    receiver.until([&] { return receiver.rejected.port() != 0; }, "saturated peer stayed connected");
    verify(receiver.rejected == first.local_endpoint() && !handle.have_piece(lt::piece_index_t{0})
           && !receiver.writes && receiver.disk.idle() && !receiver.disk.failed(),
           "saturated request escaped admission");

    // Fence the single returned credit on the session thread before unchoking.
    lt::post(receiver.backend.get_context(), [budget] { budget->release(Work::write); });
    receiver.backend.get_torrents();
    receive::supply(receiver, second, 2);
    receiver.until([&] { return handle.have_piece(lt::piece_index_t{0}) && receiver.disk.idle(); },
                   "replacement block did not verify");
    receiver.observe();
    verify(receiver.writes == 1 && receiver.reads && !receiver.disk.failed()
           && !receiver.disk.clear_epoch(), "replacement needed a repair or duplicate write");
}
}
