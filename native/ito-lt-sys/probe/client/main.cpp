// Each invocation has an independent session. Only the crash/restart pair
// shares an output directory and a bounded checkpoint from its supervisor.
#include "trial.hpp"
#include <iostream>
#include <charconv>

namespace probe {
void Trial::report() const
{
    auto const io = disk ? disk->snapshot() : DiskSnapshot{};
    std::cout << "{\"mode\":\"" << mode << "\",\"events\":[";
    char const* comma = "";
    for (auto event : alerts.events) {
        std::cout << comma << '"' << event << '"';
        comma = ",";
    }
    std::cout << "],\"selected_bytes\":" << read_bytes << ",\"preallocated\":" << preallocated
              << ",\"claimed_pieces\":" << claimed << ",\"restored_pieces\":" << restored << ",\"parts\":" << parts
              << ",\"torrent_logs\":" << alerts.torrent_logs << ",\"peer_logs\":" << alerts.peer_logs
              << ",\"blocks\":" << alerts.blocks << ",\"dropped\":" << alerts.dropped
              << ",\"lost_priority\":" << alerts.lost_priority << ",\"transfer_us\":" << elapsed_us
              << ",\"writes\":" << io.writes << ",\"reads\":" << io.reads
              << ",\"v1_hashes\":" << io.v1_hashes << ",\"v2_hashes\":" << io.v2_hashes
              << ",\"peak_jobs\":" << io.peak_jobs << ",\"boundary_bytes\":" << io.boundary_bytes
              << ",\"stops\":" << io.stops << ",\"closed\":" << io.closed
              << ",\"detached\":" << io.detached << "}" << std::endl;
}
}

int main(int argc, char** argv)
try {
    using namespace probe;
    require(argc == 5, "invalid fixture arguments");
    std::string const mode = argv[1];
    require(mode == "managed" || mode == "denied" || mode == "default" || mode == "dropped"
            || mode == "crash" || mode == "restart" || mode == "managed_crash"
            || managed_restart(mode), "unknown trial");
    std::string const port_text = argv[4];
    unsigned short port{};
    auto const end = port_text.data() + port_text.size();
    auto const parsed = std::from_chars(port_text.data(), end, port);
    require(parsed.ec == std::errc{} && parsed.ptr == end && port, "invalid port");
    fs::path const directory = fs::absolute(argv[3]);
    require(directory == fs::current_path() / "output" && !fs::is_symlink(directory)
            && (mode == "restart" || managed_restart(mode) || fs::is_empty(directory)), "unexpected output directory");
    Disk managed;
    Disk* const disk = (mode == "managed" || mode == "denied" || mode == "dropped"
                        || mode == "managed_crash" || managed_restart(mode))
        ? &managed : nullptr;
    lt::session session(client_settings(disk, mode != "default"));
    Trial trial{mode, directory, {lt::make_address("127.0.0.1"), port},
        lt::torrent_info(fs::path(argv[2]).u8string()), lt::file_index_t{-1}, disk, session, {}, {}};
    check_fixture(trial.source);
    trial.start();
    trial.select();
    if (mode != "dropped" && mode != "denied") {
        trial.transfer();
        trial.stop();
    }
    if (mode == "default")
        require(!trial.alerts.torrent_logs && !trial.alerts.peer_logs, "diagnostics escaped mask");
    if (mode == "managed")
        require(trial.alerts.torrent_logs && trial.alerts.peer_logs, "missing log categories");
    trial.report();
    return 0;
} catch (probe::Failure const& error) {
    std::cerr << error.reason << '\n';
    return 1;
} catch (...) {
    std::cerr << "native probe failed\n";
    return 1;
}
