// Seed sessions listen passively. Clients dial explicit loopback endpoints.
#pragma once

#include <libtorrent/session_params.hpp>

namespace probe {
enum class Role { seed, client };
lt::session_params loopback(Role role);
}
