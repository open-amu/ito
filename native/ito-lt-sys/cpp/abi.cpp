// The ABI check must not construct a session or borrow memory across the boundary.
#include "ito_lt.h"
#include <libtorrent/version.hpp>
#include <cstddef>

static_assert(TORRENT_ABI_VERSION == 3, "unexpected libtorrent ABI");
#if defined(TORRENT_DISABLE_ENCRYPTION) || defined(TORRENT_DISABLE_DHT) \
    || defined(TORRENT_DISABLE_LOGGING) \
    || defined(TORRENT_USE_OPENSSL) || defined(TORRENT_USE_GNUTLS) \
    || defined(TORRENT_USE_LIBCRYPTO) || defined(TORRENT_USE_LIBGCRYPT)
#error "unexpected native feature or dependency"
#endif

extern "C" uint32_t ito_lt_abi_version(void) noexcept
{
    return ITO_LT_ABI_VERSION;
}

extern "C" uint32_t ito_lt_library_version(void) noexcept
{
    try {
        const char* actual = libtorrent::version();
        if (!actual) return 0;
        // Compare through the terminator. A truncated string fails immediately
        // and an unexpected suffix never becomes part of a valid release.
        constexpr char expected[] = LIBTORRENT_VERSION;
        for (std::size_t i = 0; i < sizeof(expected); ++i) {
            if (actual[i] != expected[i]) return 0;
        }
        return LIBTORRENT_VERSION_NUM;
    } catch (...) {
        return 0;
    }
}
