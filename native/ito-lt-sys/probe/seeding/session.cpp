// The experiment grants only outgoing TCP to one loopback listener.
// Every peer, including local connections, consumes the same pool.
#include "session.hpp"
#include "../fixture/network.hpp"
#include "../../cpp/torrent/send.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/torrent_status.hpp>
#include <algorithm>
#include <memory>
#include <utility>

namespace seeding {
namespace {
using sp = lt::settings_pack;
using ito::native::torrent::SendLimits;
constexpr int rate = 8 * 1024 * 1024;
auto const local = lt::make_address("127.0.0.1");

lt::session_params config(Disk& disk)
{
    auto params = probe::loopback(probe::Role::client);
    params.disk_io_constructor = disk.constructor();
    auto& cfg = params.settings;
    cfg.set_bool(sp::enable_ip_notifier, false);
    cfg.set_bool(sp::allow_multiple_connections_per_ip, true);
    cfg.set_int(sp::connections_limit, 100);
    cfg.set_int(sp::connections_slack, 0);
    cfg.set_int(sp::connection_speed, 100);
    cfg.set_int(sp::choking_algorithm, sp::fixed_slots_choker);
    cfg.set_int(sp::unchoke_slots_limit, 100);
    cfg.set_int(sp::num_optimistic_unchoke_slots, 1);
    cfg.set_int(sp::unchoke_interval, 1);
    cfg.set_int(sp::optimistic_unchoke_interval, 1);
    cfg.set_int(sp::allowed_fast_set_size, 0);
    cfg.set_int(sp::in_enc_policy, sp::pe_disabled);
    cfg.set_int(sp::out_enc_policy, sp::pe_disabled);
    cfg.set_int(sp::upload_rate_limit, rate);
    cfg.set_int(sp::alert_mask, lt::alert_category::error | lt::alert_category::status
                              | lt::alert_category::storage);
    SendLimits::apply(cfg);
    return params;
}
}

Session::Session(std::uint32_t port, std::filesystem::path root)
    : directory_(std::move(root)), port_(static_cast<std::uint16_t>(port)), session_(config(disk_))
{
    require(port_ && port == port_, "invalid receiver");
    lt::port_filter destinations;
    destinations.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
    destinations.add_rule(port_, port_, 0);
    session_.set_port_filter(destinations);
    auto const global = lt::session::global_peer_class_id;
    auto const mask = 1u << static_cast<unsigned>(global);
    lt::ip_filter classes;
    classes.add_rule(local, local, mask);
    session_.set_peer_class_filter(classes);
    auto const cfg = session_.get_settings();
    require(cfg.get_int(sp::connections_limit) == 100 && !cfg.get_int(sp::connections_slack)
            && cfg.get_int(sp::unchoke_slots_limit) == 100 && cfg.get_int(sp::upload_rate_limit) == rate
            && cfg.get_int(sp::in_enc_policy) == sp::pe_disabled
            && cfg.get_int(sp::out_enc_policy) == sp::pe_disabled
            && !cfg.get_bool(sp::enable_incoming_tcp) && !cfg.get_bool(sp::disable_hash_checks)
            && session_.get_peer_class_filter().access(local) == mask
            && session_.get_peer_class(global).connection_limit_factor == 100
            && SendLimits::matches(cfg), "seeding limits changed");
}

void Session::alerts()
{
    std::vector<lt::alert*> batch;
    session_.pop_alerts(&batch);
    for (auto* event : batch) {
        require(!lt::alert_cast<lt::alerts_dropped_alert>(event)
                && !lt::alert_cast<lt::session_error_alert>(event)
                && !lt::alert_cast<lt::listen_failed_alert>(event)
                && !lt::alert_cast<lt::hash_failed_alert>(event), "session alert failure");
        bool const checked = lt::alert_cast<lt::torrent_checked_alert>(event);
        bool const removed = lt::alert_cast<lt::torrent_removed_alert>(event);
        bool const error = lt::alert_cast<lt::file_error_alert>(event)
            || lt::alert_cast<lt::torrent_error_alert>(event);
        if (!checked && !removed && !error) continue;
        auto const& handle = static_cast<lt::torrent_alert const&>(*event).handle;
        auto member = std::find_if(members_.begin(), members_.end(), [&](Member const& m) {
            return m.generation && m.handle == handle;
        });
        require(member != members_.end(), "uncorrelated torrent alert");
        if (error) require(member->damaged, "healthy seed failed");
        if (checked) member->checked = true;
        if (removed) member->removed = true;
    }
}

void Session::add(unsigned begin, unsigned end)
{
    require(begin < end && end <= members_.size(), "invalid addition");
    for (auto index = begin; index < end; ++index) {
        auto& m = members_[index];
        require(!m.generation, "seed already present");
        auto const name = "seed" + std::to_string(index) + ".torrent";
        lt::add_torrent_params add;
        add.ti = std::make_shared<lt::torrent_info>((directory_ / name).u8string());
        add.info_hashes = add.ti->info_hashes();
        add.save_path = directory_.u8string();
        add.flags = lt::torrent_flags::upload_mode | lt::torrent_flags::duplicate_is_error
            | lt::torrent_flags::apply_ip_filter | lt::torrent_flags::disable_pex
            | lt::torrent_flags::disable_dht | lt::torrent_flags::disable_lsd
            | lt::torrent_flags::override_trackers | lt::torrent_flags::override_web_seeds;
        add.have_pieces.resize(1, true);
        m.generation = disk_.authorize(index, directory_, *add.ti);
        m.handle = session_.add_torrent(add);
    }
    await([&](DiskSnapshot const& state) {
        for (auto index = begin; index < end; ++index) {
            if (!members_[index].checked || !state.seeds[index].ready) return false;
        }
        return true;
    }, "unchecked seed");
    for (auto index = begin; index < end; ++index) {
        auto const& h = members_[index].handle;
        auto const status = h.status();
        require(status.is_seeding && !status.errc && !status.total_payload_download
                && status.num_pieces == 1, "invalid completion");
        h.connect_peer({local, port_}, {}, {});
    }
}

void Session::remove(unsigned index)
{
    auto& m = members_.at(index);
    require(m.generation && !m.removed && m.handle.is_valid(), "invalid removal");
    session_.remove_torrent(m.handle);
    await([&](DiskSnapshot const& snap) {
        auto const& s = snap.seeds[index];
        return m.removed && s.generation == m.generation && s.removed && !s.outstanding
            && !m.handle.is_valid();
    }, "removal did not drain");
    m = {};
}

void Session::drain()
{
    for (unsigned i = 0; i < members_.size(); ++i) {
        if (members_[i].generation) remove(i);
    }
    auto const s = disk_.snapshot();
    require(!s.queued && !s.files && !s.buffers && session_.get_torrents().empty(),
            "session retained a resource");
}
}
