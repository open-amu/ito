// A page is consumed only after checking the running transfer, source
// identity and physical network state. PEX cannot bypass roster admission.
#include "../registry.hpp"
#include "../../session/outputs.hpp"

namespace ito::native::torrent {
uint32_t Owner::poll_pex(ito_pex_page& output)
{
    if (!source_.known() || source_.metadata().priv() || !network_.open()
        || !(transport_.protocols() & 16)) return ITO_LT_INVALID;
    ito_lt_identity identity{};
    auto const allowed = tracker_identity(identity);
    if (allowed != ITO_LT_OK) return allowed;
    return transport_.pex()->poll(output) ? ITO_LT_OK : ITO_LT_FAILED;
}
}

extern "C" uint32_t ito_lt_torrent_poll_pex(uint64_t session, ito_pex_page* page) noexcept
try {
    using namespace ito::native::torrent;
    if (!ito::native::aligned(page)) return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) {
        return owner.call([&](Owner& live) { return live.poll_pex(*page); });
    });
} catch (...) {
    return ITO_LT_FAILED;
}
