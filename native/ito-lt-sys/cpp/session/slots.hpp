// A slot is reserved through construction, exclusive use and destruction.
// Only metadata is protected by the mutex. Native work always runs unlocked.
#pragma once

#include "ito_lt.h"
#include <array>
#include <condition_variable>
#include <cstddef>
#include <memory>
#include <mutex>
#include <utility>

namespace ito::native {

constexpr unsigned slot_bits = 3;
static_assert(ITO_LT_MAX_SESSIONS == 1u << slot_bits);

constexpr uint64_t next_generation(uint64_t previous) noexcept
{
    return previous == (UINT64_MAX >> slot_bits) ? 0 : previous + 1;
}

// Each table draws from a disjoint residue class so even a currently
// live token cannot be replayed across session roles.
enum class SessionKind : uint64_t { stats = 1, torrent = 2, discovery = 0 };

// The bridge owns one table per kind. No queue of competing users accumulates:
// callers retry BUSY, while one closer can wait for one admitted operation.
template <class Session, SessionKind Kind = SessionKind::stats>
class Slots {
    enum class Phase { free, opening, ready, working, revoked, closing };

    struct Slot {
        uint64_t generation = 0;
        Phase phase = Phase::free;
        std::unique_ptr<Session> owner;

        bool live(uint64_t handle) const noexcept
        {
            return (handle >> slot_bits) == generation
                && (phase == Phase::ready || phase == Phase::working);
        }
    };

    std::mutex mutex_;
    std::condition_variable released_;
    std::array<Slot, ITO_LT_MAX_SESSIONS> slots_{};

public:
    template <class... Args>
    uint32_t open(uint32_t argument, uint64_t& handle, Args&&... args)
    {
        std::unique_lock lock(mutex_);
        for (std::size_t index = 0; index < slots_.size(); ++index) {
            auto& slot = slots_[index];
            auto generation = next_generation(slot.generation);
            while (generation && generation % 3 != static_cast<uint64_t>(Kind))
                generation = next_generation(generation);
            if (slot.phase != Phase::free || generation == 0) continue;

            slot.phase = Phase::opening;
            lock.unlock();
            std::unique_ptr<Session> owner;
            try {
                owner = std::make_unique<Session>(argument, std::forward<Args>(args)...);
            } catch (...) {
                lock.lock();
                slot.phase = Phase::free;
                return ITO_LT_FAILED;
            }
            lock.lock();
            slot.owner = std::move(owner);
            slot.generation = generation;
            slot.phase = Phase::ready;
            handle = (generation << slot_bits) | index;
            return ITO_LT_OK;
        }
        return ITO_LT_BUSY;
    }

    template <class Operation>
    uint32_t call(uint64_t handle, Operation operation)
    {
        std::unique_lock lock(mutex_);
        auto& slot = slots_[handle % slots_.size()];
        if (!slot.live(handle)) return ITO_LT_STALE;
        if (slot.phase == Phase::working) return ITO_LT_BUSY;
        slot.phase = Phase::working;
        auto& session = *slot.owner;
        lock.unlock();

        uint32_t result;
        try {
            result = operation(session);
        } catch (...) {
            result = ITO_LT_FAILED;
        }
        lock.lock();
        if (slot.phase == Phase::revoked) {
            slot.phase = Phase::closing;
            released_.notify_all();
        } else {
            slot.phase = Phase::ready;
        }
        return result;
    }

    // Copy a handle the session never reassigns, without exclusive use, so
    // an operation in progress neither delays it nor sees BUSY. The copy runs
    // under the registry lock and must not block. Close then destroys the
    // session only after this returns.
    template <class Copy>
    uint32_t share(uint64_t handle, Copy copy)
    {
        std::lock_guard lock(mutex_);
        auto const& slot = slots_[handle % slots_.size()];
        if (!slot.live(handle)) return ITO_LT_STALE;
        copy(std::as_const(*slot.owner));
        return ITO_LT_OK;
    }

    uint32_t close(uint64_t handle)
    {
        std::unique_lock lock(mutex_);
        auto& slot = slots_[handle % slots_.size()];
        if (!slot.live(handle)) return ITO_LT_STALE;
        if (slot.phase == Phase::working) {
            // Revoke before waiting so no new owner can overtake close.
            slot.phase = Phase::revoked;
            released_.wait(lock, [&slot] { return slot.phase == Phase::closing; });
        }
        slot.phase = Phase::closing;
        auto retiring = std::move(slot.owner);
        lock.unlock();
        retiring.reset();
        lock.lock();
        slot.phase = Phase::free;
        return ITO_LT_OK;
    }
};
}
