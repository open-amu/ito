// The pause and removal alerts are correlated separately. The custom disk
// independently witnesses closure and detachment on the actual storage instance.
#include "trial.hpp"
#include <fstream>
#include <iostream>
#include <libtorrent/torrent_status.hpp>

namespace probe {
namespace {
void contents(fs::path const& path, std::vector<char> const& expected)
{
    require(fs::file_size(path) == expected.size(), "unexpected size");
    std::ifstream stream(path, std::ios::binary);
    std::vector<char> bytes(expected.size());
    require(bool(stream.read(bytes.data(), bytes.size())) && bytes == expected, "disk bytes differ");
}

void inspect(Trial& trial)
{
    bool const renamed = trial.mode == "default";
#ifdef _WIN32
    bool const replaced = false;
#else
    bool const replaced = trial.mode == "managed";
#endif
    auto const target = trial.disk ? (replaced ? "pinned.bin" : "payload.bin") : renamed ?
        "slot-" + std::to_string(static_cast<int>(trial.selected)) : "ito/b.bin";
    auto const part = part_name(trial.source);
    for (auto const& item : fs::recursive_directory_iterator(trial.output)) {
        auto const relative = item.path().lexically_relative(trial.output);
        require(!item.is_symlink(), "link in experiment output");
        if (relative == "ito" && item.is_directory() && trial.mode == "restart") continue;
        require(item.is_regular_file(), "unexpected object");
#ifdef _WIN32
        if (trial.disk && relative == lock_name && !item.file_size()) continue;
#endif
        if (relative == target) continue;
        if (relative == part && !trial.disk) {
            ++trial.parts;
            continue;
        }
        require(trial.disk && (relative == "boundary.bin" || (replaced && relative == "payload.bin")),
                "unreserved file");
    }
    contents(trial.output / target, expected_bytes(selected_payload));
    auto const hashes = trial.source.info_hashes();
    bool const shared_edges = !hashes.has_v2();
    if (!trial.disk) {
        require(trial.parts == unsigned(shared_edges), "unexpected part file count");
        return;
    }
    if (replaced) contents(trial.output / "payload.bin", {'u','n','t','o','u','c','h','e','d'});
    auto const state = trial.disk->snapshot();
    // The selected v1 bytes cover parts of 33 blocks. The v2 layout
    // aligns both boundaries with padding and never persists those zeros.
    auto const offset = trial.source.files().file_offset(trial.selected) % piece_bytes;
    auto const count = std::uint64_t((offset + trial.read_bytes + piece_bytes - 1) / piece_bytes);
    auto const downloaded = count - trial.restored;
    auto const overlap = count * piece_bytes - trial.read_bytes;
    // A damaged first piece must be fetched in full, including its prefix.
    auto const boundary = trial.restored == 0 ? overlap : trial.restored == 2 ? offset : 0;
    require(state.boundary_bytes == (shared_edges ? boundary : 0)
            && state.writes == downloaded
            && state.v1_hashes == (hashes.has_v1() ? downloaded : 0)
            && state.v2_hashes == (hashes.has_v2() ? downloaded : 0), "unexpected piece accounting");
    require(state.detached && state.closed && state.sealed && !state.pending
            && !state.failures && state.stops && state.payload_bytes == (trial.restored == 0
                ? trial.read_bytes : downloaded * piece_bytes - state.boundary_bytes),
            "insufficient drain evidence");
}
}

void Trial::stop()
{
    if (disk) disk->seal();
    handle.pause();
    wait("missing pause", [&] { return alerts.paused > 0; });
    require(bool(handle.status().flags & lt::torrent_flags::paused), "not paused");
    require(handle.file_status().empty(), "reported open files after pause");
    if (disk) require(disk->snapshot().closed, "missing disk close");
    handle.save_resume_data(lt::torrent_handle::save_info_dict | lt::torrent_handle::flush_disk_cache);
    wait("missing checkpoint", [&] { return !alerts.checkpoint.empty(); });
    if (interrupted()) {
        std::ofstream file("checkpoint.bin", std::ios::binary);
        file.write(alerts.checkpoint.data(), alerts.checkpoint.size());
        file.close();
        require(bool(file), "checkpoint write failed");
        std::cout << "checkpoint" << std::endl;
        std::cin.get();
#ifdef _WIN32
        std::cout << "resumed" << std::endl;
#endif
        throw Failure{"missing supervisor kill"};
    }
    session.remove_torrent(handle);
    wait("missing removal", [&] { return alerts.removed > 0; });
    require(session.get_torrents().empty(), "still attached");
    inspect(*this);
}
}
