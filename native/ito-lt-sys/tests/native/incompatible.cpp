// Link the actual bridge against a faulty library, without test hooks in the ABI.
#include "ito_lt.h"
#include <libtorrent/version.hpp>

namespace {
enum class Failure { version, shorter, longer, missing, exception };
Failure failure = Failure::version;
}

namespace libtorrent {
char const* version()
{
    switch (failure) {
    case Failure::version: return "2.0.15.0";
    case Failure::shorter: return "2";
    case Failure::longer: return LIBTORRENT_VERSION "-unverified";
    case Failure::missing: return nullptr;
    case Failure::exception: throw 1;
    }
    return nullptr;
}
}

int main()
{
    if (ito_lt_abi_version() != ITO_LT_ABI_VERSION) return 1;
    uint64_t handle = 123;
    auto const rejected = [&handle] {
        return ito_lt_library_version() == 0
            && ito_lt_session_open(64, &handle) == ITO_LT_FAILED && handle == 123
            && ito_lt_torrent_open_loopback(64, 1234, &handle) == ITO_LT_FAILED && handle == 123;
    };
    if (!rejected()) return 2;
    failure = Failure::missing;
    if (!rejected()) return 3;
    failure = Failure::exception;
    if (!rejected()) return 4;
    failure = Failure::shorter;
    if (!rejected()) return 5;
    failure = Failure::longer;
    if (!rejected()) return 6;
    return 0;
}
