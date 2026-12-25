// One local route per child. The gate precedes all payload traffic.
#pragma once

#include "limits.hpp"
#include "synthetic.hpp"
#include <libtorrent/torrent_status.hpp>
#include <chrono>

namespace throughput {
namespace window {
enum class Role { source, bare, seed_candidate, ceiling, meter, verify };
struct Trial {
    Fixture fixture;
    Role role;
    std::vector<std::uint16_t> ports;
    std::chrono::seconds timeout;
    bool source() const { return role == Role::source; }
    bool meter() const { return role == Role::ceiling || role == Role::meter; }
    bool candidate() const { return role == Role::bare || role == Role::seed_candidate; }
    Limits caps() const
    {
        if (role == Role::seed_candidate) return {1024 * mib, rate};
        return role == Role::bare ? Limits{rate, rate} : Limits{0, 0};
    }
};

inline void ensure(bool ok)
{
    if (!ok) throw std::runtime_error("throughput observation rejected");
}

void drive(lt::session& session, lt::torrent_handle const& handle, Trial const& trial);
int run(int argc, char* argv[]);
}
}
