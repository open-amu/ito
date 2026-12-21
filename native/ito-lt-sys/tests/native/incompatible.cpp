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
    if (ito_lt_abi_version() != 1) return 1;
    if (ito_lt_library_version() != 0) return 2;
    failure = Failure::missing;
    if (ito_lt_library_version() != 0) return 3;
    failure = Failure::exception;
    if (ito_lt_library_version() != 0) return 4;
    failure = Failure::shorter;
    if (ito_lt_library_version() != 0) return 5;
    failure = Failure::longer;
    if (ito_lt_library_version() != 0) return 6;
    return 0;
}
