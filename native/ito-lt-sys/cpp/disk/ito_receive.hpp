// The projected peer queries its own disk on the session thread. Only
// managed storage can defer a receive. The raw peer used as a reference
// in benchmarks keeps its original disk and receive policy.
#pragma once

#include <libtorrent/disk_observer.hpp>
#include <memory>

namespace ito::native::disk {
struct Receive {
    // One weak waiter per peer, with either a request to arm the socket
    // or the length of the unread suffix already in the peer buffer.
    using Resume = void (*)(lt::disk_observer&, int, bool);
    virtual bool blocked() const = 0;
    virtual bool ito_pause(std::weak_ptr<lt::disk_observer>, int, bool, Resume) = 0;
protected:
    ~Receive() = default;
};
}
