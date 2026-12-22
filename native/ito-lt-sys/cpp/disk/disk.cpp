// Copy bytes at both sides of the rendezvous. A bad reply consumes nothing,
// so the original holder can still finish or explicitly cancel the request.
#include "disk.hpp"
#include "interface.hpp"
#include <libtorrent/session_params.hpp>
#include <cstring>
#include <stdexcept>

namespace ito::native::disk {
bool Exchange::submit(uint32_t kind, uint64_t offset, uint32_t length,
                      char const* source, char* target)
{
    if ((source || target) && (length == 0 || length > bytes_.size())) return false;
    std::unique_lock lock(gate_);
    if (phase_ != Phase::idle || request_.ticket == UINT64_MAX) return false;
    request_ = {request_.ticket + 1, offset, kind, length};
    if (source) std::memcpy(bytes_.data(), source, length);
    phase_ = Phase::ready;
    replied_.wait(lock, [&] { return phase_ != Phase::ready && phase_ != Phase::delivered; });
    if (phase_ == Phase::cancelled) return false;
    bool const ok = phase_ == Phase::succeeded;
    if (ok && target) std::memcpy(target, bytes_.data(), length);
    phase_ = Phase::idle;
    return ok;
}

uint32_t Exchange::poll(ito_lt_request& request, uint8_t* data)
{
    if (!data) return ITO_LT_INVALID;
    std::lock_guard lock(gate_);
    if (phase_ == Phase::cancelled) return ITO_LT_STALE;
    if (phase_ != Phase::ready) {
        request = {};
        return ITO_LT_OK;
    }
    if (request_.kind == ITO_LT_WRITE) std::memcpy(data, bytes_.data(), request_.length);
    request = request_;
    phase_ = Phase::delivered;
    return ITO_LT_OK;
}

uint32_t Exchange::complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length,
                            bool& upload)
{
    std::lock_guard lock(gate_);
    if (phase_ != Phase::delivered || ticket != request_.ticket) return ITO_LT_STALE;
    bool const peer = request_.kind == ITO_LT_UPLOAD_READ;
    uint32_t const expected = success && (peer || request_.kind == ITO_LT_READ) ? request_.length : 0;
    if (success > 1 || length != expected || (length && !data)) return ITO_LT_INVALID;
    if (length) std::memcpy(bytes_.data(), data, length);
    upload = peer;
    phase_ = success ? Phase::succeeded : Phase::failed;
    replied_.notify_one();
    return ITO_LT_OK;
}

void Exchange::cancel() noexcept
{
    std::lock_guard lock(gate_);
    phase_ = Phase::cancelled;
    replied_.notify_one();
}
}

namespace ito::native {
ManagedDisk::ManagedDisk() : state_(std::make_shared<disk::State>()) {}
ManagedDisk::~ManagedDisk() { cancel(); }

void ManagedDisk::configure(lt::session_params& params)
{
    params.disk_io_constructor = [state = state_](
        lt::io_context& context, lt::settings_interface const&, lt::counters&) {
        if (!state->claim()) throw std::logic_error("disk already claimed");
        return std::make_unique<disk::Interface>(context, state);
    };
}

disk::ReadProof const& ManagedDisk::proof() const { return state_->proof(); }
disk::Upload& ManagedDisk::upload() const { return state_->upload(); }
std::shared_ptr<disk::JobBudget const> ManagedDisk::budget() const
{
    return {state_, &state_->budget()};
}
ito_lt_disk_stats ManagedDisk::statistics() const { return state_->statistics().snapshot(); }
bool ManagedDisk::idle() const { return state_->idle(); }
bool ManagedDisk::detached() const { return state_->detached(); }
bool ManagedDisk::failed() const { return state_->failed(); }
bool ManagedDisk::checked() const { return state_->checked(); }
bool ManagedDisk::reset() { return state_->reset(); }
uint64_t ManagedDisk::clear_epoch() const { return state_->clear_epoch(); }
void ManagedDisk::cancel() noexcept { state_->cancel(); }

uint32_t ManagedDisk::poll(ito_lt_request& request, uint8_t* data)
{
    if (state_->failed()) return ITO_LT_FAILED;
    auto const result = state_->exchange().poll(request, data);
    if (result == ITO_LT_OK && request.ticket) state_->statistics().ticket(request);
    return result;
}

uint32_t ManagedDisk::complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length)
{
    bool upload = false;
    auto const status = state_->exchange().complete(ticket, success, data, length, upload);
    if (status == ITO_LT_OK && !success && !upload) state_->fail();
    return status;
}
}
