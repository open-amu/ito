// Copy bytes once, between the host's buffer and the worker's segments. A
// bad reply consumes nothing, so the original holder can still finish or
// explicitly cancel the request.
#include "disk.hpp"
#include "interface.hpp"
#include <libtorrent/session_params.hpp>
#include <cstring>
#include <stdexcept>

namespace ito::native::disk {
bool Exchange::submit(uint32_t kind, uint64_t offset, uint32_t length,
                      lt::span<Segment const> segments, std::function<void()> const* consume)
{
    uint64_t total = 0;
    for (auto const& segment : segments) {
        if (!segment.bytes || !segment.length) return false;
        total += segment.length;
    }
    if (!segments.empty() && (total != length || length > ITO_LT_MAX_TRANSFER)) return false;
    std::unique_lock lock(gate_);
    if (phase_ != Phase::idle || request_.ticket == UINT64_MAX) return false;
    request_ = {request_.ticket + 1, offset, kind, length};
    segments_ = segments;
    phase_ = Phase::ready;
    published_.notify_all();
    bool consumed = true;
    if (consume) {
        lock.unlock();
        try {
            (*consume)();
        } catch (...) {
            // A published ticket still borrows the worker's segments.
            // Retire it even if consuming the previous buffer failed.
            consumed = false;
        }
        lock.lock();
    }
    replied_.wait(lock, [&] { return phase_ != Phase::ready && phase_ != Phase::delivered; });
    segments_ = {};
    if (phase_ == Phase::cancelled) return false;
    bool const ok = consumed && phase_ == Phase::succeeded;
    phase_ = Phase::idle;
    return ok;
}

bool Exchange::read(uint64_t offset, lt::span<Segment const> targets, bool upload)
{
    uint32_t length = 0;
    for (auto const& target : targets) length += target.length;
    return !targets.empty()
        && submit(upload ? ITO_LT_UPLOAD_READ : ITO_LT_READ, offset, length, targets);
}

bool Exchange::write(uint64_t offset, lt::span<Segment const> sources)
{
    uint32_t length = 0;
    for (auto const& source : sources) length += source.length;
    return !sources.empty() && submit(ITO_LT_WRITE, offset, length, sources);
}

uint32_t Exchange::wait(uint64_t after, std::chrono::microseconds timeout, uint64_t& ticket)
{
    std::unique_lock lock(gate_);
    auto const waiting = [&] { return phase_ == Phase::ready && request_.ticket > after; };
    published_.wait_for(lock, timeout, [&] { return phase_ == Phase::cancelled || waiting(); });
    if (phase_ == Phase::cancelled) return ITO_LT_STALE;
    ticket = waiting() ? request_.ticket : 0;
    return ITO_LT_OK;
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
    if (request_.kind == ITO_LT_WRITE) {
        for (auto const& source : segments_) {
            std::memcpy(data, source.bytes, source.length);
            data += source.length;
        }
    }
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
    for (auto const& target : length ? segments_ : lt::span<Segment const>{}) {
        std::memcpy(target.bytes, data, target.length);
        data += target.length;
    }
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
    published_.notify_all();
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
std::shared_ptr<disk::Upload> ManagedDisk::upload_gate() const
{
    return {state_, &state_->upload()};
}
std::shared_ptr<disk::JobBudget const> ManagedDisk::budget() const
{
    return {state_, &state_->budget()};
}
ito_lt_disk_stats ManagedDisk::statistics() const { return state_->statistics().snapshot(); }
std::shared_ptr<disk::Exchange> ManagedDisk::exchange() const
{
    return {state_, &state_->exchange()};
}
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
