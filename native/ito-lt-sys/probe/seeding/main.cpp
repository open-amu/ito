// Keep all downloads and the single seed session in the measured process.
// The supervisor owns stdin, all files and the external loopback peers.
#include "session.hpp"
#include "download.hpp"
#include "../../cpp/session/slots.hpp"
#include <iostream>
#include <string>

namespace seeding {
namespace {
std::uint32_t number()
{
    std::uint32_t value{};
    require(bool(std::cin >> value), "missing argument");
    return value;
}

using Registry = ito::native::Slots<Session, ito::native::SessionKind::seeding>;

void downloads(Registry& table, std::uint64_t handle)
{
    auto const port = number();
    require(port && port <= UINT16_MAX, "invalid source");
    auto const rows = download(std::filesystem::current_path() / "downloads",
        static_cast<std::uint16_t>(port), [&]() {
            std::cout << "ready" << std::endl;
            std::uint64_t start{};
            require(bool(std::cin >> start) && start, "missing start");
            if (handle) {
                auto const status = table.call(handle, [](Session& s) {
                    s.gate(false);
                    return ITO_LT_OK;
                });
                require(status == ITO_LT_OK, "lost seed session at start");
            }
            return start;
        });
    for (unsigned i = 0; i < rows.tasks.size(); ++i) {
        auto const& task = rows.tasks[i];
        std::cout << "download " << i << ' ' << task.end_ns << ' ' << task.bytes;
        for (auto wait : task.wait_ns) std::cout << ' ' << wait;
        for (auto piece : task.pieces) std::cout << ' ' << piece;
        std::cout << '\n';
    }
    std::cout << "done " << rows.start_ns << ' ' << rows.end_ns << std::endl;
}

void control(Session& session, std::string const& command)
{
    if (command == "add") {
        auto const begin = number();
        session.add(begin, number());
    } else if (command == "remove") {
        session.remove(number());
    } else if (command == "hold" || command == "release") {
        session.gate(command == "hold");
    } else if (command == "drain") {
        session.drain();
    } else if (command == "fault") {
        session.inspect(command, number());
    } else {
        session.inspect(command, command == "settled" ? 0 : number());
        return;
    }
    std::cout << command << std::endl;
}
}

int run()
{
    require(ito_lt_abi_version() == ITO_LT_ABI_VERSION, "ABI mismatch");
    Registry table;
    std::uint64_t handle = 0;
    std::cout << "baseline" << std::endl;
    std::string command;
    while (std::cin >> command) {
        if (command == "start") {
            require(!handle && table.open(number(), handle, std::filesystem::current_path()) == ITO_LT_OK,
                    "cannot open seed session");
            std::cout << "start" << std::endl;
        } else if (command == "downloads") {
            downloads(table, handle);
        } else if (command == "stop") {
            require(handle && table.close(handle) == ITO_LT_OK, "cannot join seed session");
            handle = 0;
            std::cout << "stop" << std::endl;
        } else if (command == "finish") {
            require(!handle, "still running");
            return 0;
        } else {
            auto const result = table.call(handle, [&](Session& session) {
                try {
                    control(session, command);
                    return ITO_LT_OK;
                } catch (...) {
                    return ITO_LT_FAILED;
                }
            });
            require(result == ITO_LT_OK, "control failed");
        }
    }
    throw std::runtime_error("control interrupted");
}
}

int main()
try {
    return seeding::run();
} catch (...) {
    std::cerr << "incomplete seeding experiment\n";
    return 1;
}
