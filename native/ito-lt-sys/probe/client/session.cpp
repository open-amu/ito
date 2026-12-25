// Derive the magnet from the trusted fixture but fetch actual metadata over TCP.
// Never restore the previous process's network policy from a resume dictionary.
#include "trial.hpp"
#include "../fixture/network.hpp"
#include <fstream>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/read_resume_data.hpp>
#include <libtorrent/torrent_status.hpp>

namespace probe {
lt::session_params client_settings(Disk* disk, bool diagnostics)
{
    auto params = loopback(Role::client);
    if (!diagnostics) {
        namespace category = lt::alert_category;
        params.settings.set_int(lt::settings_pack::alert_mask, category::error | category::storage
            | category::status | category::block_progress);
    }
    if (disk) params.disk_io_constructor = disk->constructor();
    return params;
}

Pins supervisor_pins()
{
    std::ifstream proof("identities.txt");
    Pins pins{};
    for (auto& pin : pins) {
        require(bool(proof >> pin.device >> pin.inode), "missing supervisor pin");
#ifdef _WIN32
        require(bool(proof >> pin.high), "incomplete file identity");
#endif
    }
    require((proof >> std::ws).eof(), "malformed supervisor pins");
    return pins;
}

namespace {
lt::add_torrent_params resume(Trial& trial)
{
    auto const size = fs::file_size("checkpoint.bin");
    require(size && size <= 1024 * 1024, "oversized recovery data");
    std::vector<char> bytes(size);
    std::ifstream input("checkpoint.bin", std::ios::binary);
    require(bool(input.read(bytes.data(), size)), "incomplete recovery data");
    auto params = lt::read_resume_data(bytes);
    require(params.ti && params.ti->info_hashes() == trial.source.info_hashes(),
            "wrong recovery torrent");
    require(params.have_pieces == trial.partial_pieces(), "unexpected checkpoint bitmap");
    trial.claimed = params.have_pieces.count();
    if (trial.disk) {
        // Reconstruct a fresh add request. Never reuse checkpoint priorities,
        // peers, verification flags or piece layers.
        lt::add_torrent_params clean;
        clean.ti = std::make_shared<lt::torrent_info>(trial.source);
        clean.info_hashes = trial.source.info_hashes();
        clean.have_pieces = trial.disk->recover(trial.output, supervisor_pins(), trial.source,
                                                trial.selected, params.have_pieces);
        trial.alerts.record("rechecked");
        return clean;
    }
    params.peers.clear();
    params.piece_priorities.clear();
    params.renamed_files.clear();
    params.flags &= ~lt::torrent_flags::seed_mode;
    return params;
}
}

void Trial::start()
{
    namespace flag = lt::torrent_flags;
    auto const& files = source.files();
    for (auto index : files.file_range()) {
        if (fs::path(files.file_path(index)) == payloads[selected_payload].path) selected = index;
    }
    require(selected >= lt::file_index_t{}, "target not found");
    bool const recovering = mode == "restart" || managed_restart(mode);
    auto params = recovering ? resume(*this) : lt::parse_magnet_uri(lt::make_magnet_uri(source));
    require(recovering || !params.ti, "client already has metadata");
    params.save_path = output.u8string();
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    params.flags &= ~(flag::paused | flag::auto_managed);
    params.flags |= flag::duplicate_is_error | flag::default_dont_download | flag::upload_mode
        | flag::disable_dht | flag::disable_lsd | flag::disable_pex;
    params.file_priorities.clear();
    handle = session.add_torrent(params);
    require(handle.is_valid(), "failed to add torrent");

    lt::error_code duplicate;
    session.add_torrent(params, duplicate);
    require(duplicate == lt::errors::duplicate_torrent && session.get_torrents().size() == 1,
            "implicit merge of duplicate torrent");
    alerts.record("duplicate_rejected");
    if (!recovering) handle.connect_peer(peer);
    wait("no metadata or initial check", [&] {
        return (recovering || alerts.metadata) && alerts.checked;
    });
    require(handle.info_hashes() == source.info_hashes(), "wrong metadata");
    auto const info = handle.torrent_file();
    require(bool(info), "missing metadata");
    check_fixture(*info);
    if (recovering) {
        // Rechecking must not silently repair a checkpoint that names a different
        // piece. Transfer also checks this bit against the selected file's offset.
        require(handle.status(lt::torrent_handle::query_pieces).pieces == params.have_pieces,
                "initial recovery differs from checkpoint");
        if (disk) {
            restored = params.have_pieces.count();
            return;
        }
        auto const checked = alerts.checked;
        handle.force_recheck();
        wait("recheck incomplete", [&] { return alerts.checked > checked; });
        auto const status = handle.status(lt::torrent_handle::query_pieces);
        require(status.pieces == params.have_pieces, "rechecked pieces differ from checkpoint");
        restored = status.pieces.count();
    } else {
        require(fs::is_empty(output), "unexpected file before selection");
    }
}
}
