// Seed sessions listen passively. Clients dial explicit loopback endpoints.
#pragma once

#include <libtorrent/alert.hpp>
#include <libtorrent/session_params.hpp>

namespace probe {
enum class Role { seed, client };
lt::session_params loopback(Role role);
#ifdef _WIN32
void check_listener(lt::alert const* event);
#endif
}
