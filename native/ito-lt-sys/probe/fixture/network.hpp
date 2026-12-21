// A swarm has exactly one passive seed and one explicit outbound client.
#pragma once

#include <libtorrent/session_params.hpp>

namespace probe {
enum class Role { seed, client };
lt::session_params loopback(Role role);
}
