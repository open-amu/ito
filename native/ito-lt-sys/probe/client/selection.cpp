// Check the payload barrier at every point where a later step might lift it.
// Names returned by the backend are observations, never file capabilities.
#include "trial.hpp"
#include <libtorrent/torrent_status.hpp>
#include <algorithm>
#include <fstream>
#include <chrono>
#include <iostream>

namespace probe {
void check_fixture(lt::torrent_info const& info)
{
    require(info.piece_length() == piece_bytes && info.trackers().empty()
            && info.web_seeds().empty(), "unexpected torrent parameters");
    auto const& files = info.files();
    require(files.num_files() <= 6 && files.total_size() < (1 << 20), "invalid layout");
    unsigned payload = 0;
    for (auto index : files.file_range()) {
        if (files.pad_file_at(index)) continue;
        require(payload < payloads.size() && fs::path(files.file_path(index)) == payloads[payload].path
                && files.file_size(index) == payloads[payload].size, "unexpected fixture file");
        ++payload;
    }
    require(payload == payloads.size(), "incomplete fixture");
}

std::string part_name(lt::torrent_info const& source)
{
    std::string name = ".";
    constexpr char hex[] = "0123456789abcdef";
    auto const hash = source.info_hashes().get_best();
    for (unsigned char c : hash) {
        name += hex[c >> 4];
        name += hex[c & 15];
    }
    return name + ".parts";
}

namespace {
void barrier(Trial const& trial)
{
    auto const status = trial.handle.status();
    require(bool(status.flags & lt::torrent_flags::upload_mode)
            && !(status.flags & lt::torrent_flags::auto_managed)
            && status.total_payload_download == 0 && !trial.alerts.blocks,
            "payload escaped selection barrier");
}

void overflow(Trial& trial, std::vector<lt::download_priority_t> const& priorities)
{
    // Synchronous session queries fence previously posted work. Intentionally
    // stop consuming until low-priority alerts are known to exceed the queue.
    trial.alerts.collect(trial.session, trial.handle);
    require(!trial.alerts.dropped && !trial.alerts.failures, "loss before fault injection");
    lt::settings_pack settings;
    settings.set_int(lt::settings_pack::alert_queue_size, 2);
    trial.session.apply_settings(settings);
    require(trial.session.get_settings().get_int(lt::settings_pack::alert_queue_size) == 2,
            "queue size did not change");
    for (unsigned i = 0; i < 64; ++i) trial.session.post_session_stats();
    // Force a real lost priority reply. Observe the completed disk change
    // without draining the full queue or reissuing the mutation.
    trial.handle.prioritize_files(priorities);
    auto const deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    while (trial.handle.get_file_priorities() != priorities)
        require(std::chrono::steady_clock::now() < deadline, "priority update did not complete");
    // The loss marker is itself enqueued by pop_alerts. Leave room for
    // it even when outstanding peer logs exceeded the reduced threshold.
    // Readback has already fenced the priority reply. No alerts were
    // drained and no priority was resubmitted during the overload.
    settings.set_int(lt::settings_pack::alert_queue_size, 4096);
    trial.session.apply_settings(settings);
    require(trial.session.get_settings().get_int(lt::settings_pack::alert_queue_size) == 4096,
            "queue size did not recover");
    trial.alerts.collect(trial.session, trial.handle);
    require(trial.alerts.lost_priority && !trial.alerts.priorities && !trial.alerts.failures,
            "priority loss not detected");
    trial.alerts.record("inventory_required");
    auto const current = trial.session.get_torrents();
    require(current.size() == 1 && current.front() == trial.handle
            && trial.handle.get_file_priorities() == priorities, "incomplete inventory");
    barrier(trial);
    auto const state = trial.disk->snapshot();
    require(!state.failures && !state.writes, "write during alert loss");
    unsigned files = 0;
    for (auto const& item : fs::directory_iterator(trial.output)) {
        auto const name = item.path().filename();
#ifdef _WIN32
        if (name == lock_name && !item.is_symlink() && item.is_regular_file() && !item.file_size())
            continue;
#endif
        ++files;
        require((name == "payload.bin" || name == "boundary.bin") && !item.is_symlink()
                && item.is_regular_file() && !item.file_size(), "unexpected object during alert loss");
    }
    require(files == 2, "missing authorized files during alert loss");
    // Keep the lost batch invalid. A fresh observer may only collect the
    // explicit stop and removal evidence for this trial.
    trial.disk->seal();
    Alerts cleanup;
    trial.handle.pause();
    cleanup.wait(trial.session, trial.handle, "missing cleanup pause", [&] { return cleanup.paused; });
    trial.session.remove_torrent(trial.handle);
    cleanup.wait(trial.session, trial.handle, "missing cleanup removal", [&] { return cleanup.removed; });
    auto const stopped = trial.disk->snapshot();
    require(stopped.sealed && stopped.closed && stopped.detached && !stopped.pending
            && !stopped.failures && !stopped.writes, "failed cleanup after alert loss");
    trial.alerts.record("discarded");
}
}

void Trial::select()
{
    auto const& files = source.files();
    barrier(*this);
    std::vector<lt::download_priority_t> priorities(files.num_files(), lt::dont_download);
    require(handle.get_file_priorities() == priorities, "unexpected initial priorities");
    priorities[static_cast<int>(selected)] = lt::default_priority;
    if (mode == "denied") {
        // Ask for a real priority change without granting storage access.
        // This backend sends a file error and pauses instead of confirming.
        alerts.expect_denial = true;
        handle.prioritize_files(priorities);
        wait("missing refusal", [&] { return alerts.denied && alerts.paused; });
        auto const state = disk->snapshot();
        require(!alerts.priorities && !state.writes && state.failures == 1
                && fs::is_empty(output), "priority accepted without authorization");
        barrier(*this);
        return;
    }
    if (disk && !managed_restart(mode)) {
        auto const pins = disk->authorize(output, selected);
        if (mode == "managed_crash") {
            // Establish continuity while the original writer still holds all
            // descriptors. No payload may start on a substituted object.
            std::cout << "pin" << std::endl;
            std::string reply;
            require(std::getline(std::cin, reply) && reply == "pinned" && supervisor_pins() == pins,
                    "supervisor lost object identity");
        }
        if (mode == "dropped") return overflow(*this, priorities);
        if (mode == "managed") {
            // The single-process trial checks immunity to path replacement.
#ifdef _WIN32
            std::error_code moved;
            fs::rename(output / "payload.bin", output / "pinned.bin", moved);
            require(moved && !fs::exists(output / "pinned.bin"), "live pin was movable");
#else
            fs::rename(output / "payload.bin", output / "pinned.bin");
            std::ofstream(output / "payload.bin", std::ios::binary) << "untouched";
#endif
        }
    } else if (mode == "default") {
        for (auto index : files.file_range()) {
            if (files.pad_file_at(index)) continue;
            auto const before = alerts.renames;
            handle.rename_file(index, "slot-" + std::to_string(static_cast<int>(index)));
            wait("rename not confirmed", [&] { return alerts.renames > before; });
            require(alerts.renamed == index, "wrong rename");
        }
    }
    barrier(*this);
    if (mode == "default") require(fs::is_empty(output), "rename allocated a file");
    alerts.record("select");
    auto const before = alerts.priorities;
    handle.prioritize_files(priorities);
    wait("selection not confirmed", [&] { return alerts.priorities > before; });
    require(handle.get_file_priorities() == priorities, "priority readback mismatch");
    barrier(*this);
    // Raising a priority can preallocate the target even under upload_mode.
    // Authorize its exact name before calling prioritize_files.
    if (mode == "default" || mode == "crash") {
        auto const target = mode == "default" ? "slot-" + std::to_string(int(selected)) : "ito/b.bin";
        for (auto const& item : fs::recursive_directory_iterator(output)) {
            auto const name = item.path().lexically_relative(output);
            require(!item.is_symlink(), "unexpected link before download");
            if (mode == "crash" && name == "ito" && item.is_directory()) continue;
            require(item.is_regular_file() && name == target, "unreserved file before download");
            auto const size = item.file_size();
            require(size <= unsigned(files.file_size(selected)), "oversize preallocation");
            preallocated = static_cast<unsigned>(size);
            std::vector<char> data(preallocated);
            std::ifstream file(item.path(), std::ios::binary);
            require(file.read(data.data(), preallocated)
                    && std::all_of(data.begin(), data.end(), [](char c) { return c == 0; }),
                    "payload written before confirmation");
        }
    }
    if (disk) require(!disk->snapshot().writes, "unauthorized disk request");
    alerts.record("confirmed");
}
}
