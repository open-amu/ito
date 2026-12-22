// A failed close is not a receipt. Retry with all routes disabled, then
// join the session if the native controls cannot establish isolation.
#include "owner.hpp"

namespace ito::native::torrent {
void Transport::withdraw(lt::session& backend) noexcept
{
    pex_->revoke();
    approved_ = {};
    roster_.clear();
    protocols_ = 0;
    proxy_port_ = 0;
    try { initialize(backend); }
    catch (...) { /* The caller verifies physical closure independently. */ }
}

void Transport::withdraw_or_retire(std::optional<lt::session>& backend, ManagedDisk& disk,
                                   PeerTransport& peers, lt::torrent_handle const& handle) noexcept
{
    if (!backend) return;
    try {
        disk.upload().revoke();
        withdraw(*backend);
        if (handle.is_valid()) {
            peers.reset(handle);
            ito_lt_transport closed{};
            if (inspect(*backend, handle, closed) == ITO_LT_OK && !closed.connections) return;
        }
    } catch (...) {
        // Even the fallback must report closure only after complete teardown.
    }
    // The disk thread may be waiting on a host reply. Cancel that wait
    // before synchronous session destruction joins the native workers.
    disk.cancel();
    backend.reset();
}

void Owner::fail()
{
    failed_ = true;
    if (network_.loopback()) disk_.upload().revoke();
    else transport_.withdraw_or_retire(backend_, disk_, network_, source_.handle());
}

uint32_t Owner::configure_transport(ito_lt_transport request, uint32_t protocols, uint16_t proxy)
try {
    if (proxy && (proxy < 1024 || !request.connections || !network_.tracked_transfer()
                  || (protocols & ~5u))) return ITO_LT_INVALID;
    if (network_.loopback() || !Transport::valid(request)
        || protocols > 31 || (protocols && (!network_.tracked_transfer() || !request.connections)))
        return ITO_LT_INVALID;
    // A retired worker cannot accept another grant. Its empty slot is
    // still usable for idempotent closure until the host releases it.
    if (!backend_) return request.connections ? ITO_LT_FAILED : ITO_LT_OK;
    if (!source_.loaded()) return ITO_LT_INVALID;
    // Private swarms admit only site peers from authenticated announces.
    if (protocols && (!source_.known() || (source_.metadata().priv() && protocols != 4)))
        return ITO_LT_INVALID;
    if (request.connections && (failed_ || disk_.failed())) {
        fail();
        return ITO_LT_FAILED;
    }
    auto const& handle = source_.handle();
    if (!transport_.roster().empty() || network_.granted()) {
        // The closed filter disconnects peers and removes their picker
        // references. Account the last payload before closing the gate.
        disk_.upload().revoke();
        transport_.withdraw(*backend_);
        bool const accounted = network_.observe(handle.status({}));
        network_.reset(handle);
        if (!accounted) {
            fail();
            return ITO_LT_FAILED;
        }
    }
    auto const result = transport_.configure(*backend_, handle, request, proxy);
    if (result == ITO_LT_OK) transport_.protocols(protocols);
    else transport_.withdraw_or_retire(backend_, disk_, network_, handle);
    return result;
} catch (...) {
    fail();
    return ITO_LT_FAILED;
}

uint32_t Owner::inspect_transport(ito_lt_transport& actual)
{
    if (network_.loopback()) return ITO_LT_INVALID;
    if (!backend_) {
        actual = {};
        return ITO_LT_OK;
    }
    if (!source_.loaded()) return ITO_LT_INVALID;
    return transport_.inspect(*backend_, source_.handle(), actual);
}
}
