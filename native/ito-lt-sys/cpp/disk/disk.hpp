// One host-owned disk per session. Destroy the session after cancel() and
// before the disk. No host pointer or libtorrent callback crosses the ABI.
#pragma once

#include "ito_lt.h"
#include <libtorrent/fwd.hpp>
#include <memory>

namespace ito::native {
namespace disk { class State; class Exchange; class JobBudget; class ReadProof; class Upload; }

class ManagedDisk {
    std::shared_ptr<disk::State> state_;
public:
    ManagedDisk();
    ManagedDisk(ManagedDisk const&) = delete;
    ManagedDisk& operator=(ManagedDisk const&) = delete;
    ~ManagedDisk();

    void configure(lt::session_params&);
    void cancel() noexcept;
    bool idle() const;
    std::shared_ptr<disk::JobBudget const> budget() const;
    disk::Upload& upload() const;
    std::shared_ptr<disk::Upload> upload_gate() const;
    disk::ReadProof const& proof() const;
    bool detached() const;
    bool failed() const;
    bool checked() const;
    bool reset();
    uint64_t clear_epoch() const;
    ito_lt_disk_stats statistics() const;

    // Exactly one outstanding ticket per session. Only a successful poll
    // returning a nonzero ticket transfers responsibility for its reply.
    // The data buffer holds ITO_LT_MAX_TRANSFER bytes.
    uint32_t poll(ito_lt_request&, uint8_t* data);
    // A host waiter's share of the rendezvous. It may outlive the session,
    // and cancel() releases its wait.
    std::shared_ptr<disk::Exchange> exchange() const;
    uint32_t complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length);
};
}
