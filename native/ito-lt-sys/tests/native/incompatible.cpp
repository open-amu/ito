// Link the actual bridge against a faulty library, without test hooks in the ABI.
#include "length.hpp"
#include "ito_lt.h"
#include "torrent/candidate.hpp"
#include "torrent/fixture.hpp"
#include <libtorrent/version.hpp>
#include <string_view>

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

int main(int argc, char* argv[])
{
    if (ito_lt_abi_version() != ITO_LT_ABI_VERSION) return 1;
    if (argc != 1) {
        contract::torrent::Candidate retained;
        if (argc != 2 || std::string_view(argv[1]) != "restart" || !retained.read()) return 7;
        // No picker can be opened under the wrong library. Even replaying
        // the predecessor's handle directly cannot admit its candidate.
        uint64_t replacement = 0;
        uint32_t ready = 91;
        if (ito_lt_library_version() != 0
            || ito_lt_torrent_open(64, &replacement) != ITO_LT_FAILED || replacement != 0
            || ito_lt_torrent_restart_ready(retained.previous, 0, &ready) != ITO_LT_STALE
            || ready != 91
            || ito_lt_torrent_restart_piece(retained.previous, 0, retained.bytes.data(),
                                           contract::abi_length(retained.bytes.size())) != ITO_LT_STALE) return 8;
        std::cout << "rejected" << std::endl;
        return 0;
    }
    uint64_t handle = 123;
    auto const rejected = [&handle] {
        auto const raw = contract::torrent::metadata();
        auto const* input = reinterpret_cast<uint8_t const*>(raw.data());
        ito_lt_metainfo result{};
        ito_lt_metainfo_file slot{{7, 2, 3}, {}};
        ito_lt_piece_hashes expected{};
        expected.has_v1 = 1;
        return ito_lt_library_version() == 0
            && ito_lt_torrent_verify_piece(&expected, input, 1) == ITO_LT_FAILED
            && ito_lt_torrent_inspect_metainfo(input, contract::abi_length(raw.size()), &result,
                                               &slot, 1) == ITO_LT_FAILED
            && result.file_count == 0 && slot.file.bytes == 7 && slot.file.padding == 2 && slot.file.enabled == 3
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
