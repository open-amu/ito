// The network thread alone observes picker possession. Only its successful
// completion can publish a slice produced by the serial disk worker.
#pragma once

#include "../disk/disk.hpp"
#include "../disk/interface.hpp"
#include "../disk/verification.hpp"
#include <libtorrent/aux_/session_interface.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent.hpp>
#include <atomic>
#include <memory>
#include <vector>

namespace ito::native::torrent {
class Stream {
    using Torrent = std::shared_ptr<lt::torrent>;
    using Metadata = std::shared_ptr<lt::torrent_info const>;
    std::atomic<bool> cancelled_{false};
    std::atomic<bool> done_{false};
    bool matched_ = false;
    bool held_ = false;
    std::vector<char> result_;

    bool held(Torrent const& t) const
    {
        return !cancelled_ && t && !t->is_aborted() && !t->is_deleted() && t->has_storage()
            && !t->seed_mode() && t->user_have_piece(piece);
    }

public:
    lt::piece_index_t const piece;
    int const start;
    int const count;
    uint64_t const epoch;
    std::shared_ptr<disk::BlockProof> proof;

    Stream(lt::piece_index_t piece, int start, int count, uint64_t epoch,
           std::shared_ptr<disk::BlockProof> prior)
        : piece(piece), start(start), count(count), epoch(epoch),
          proof(prior ? std::move(prior) : std::make_shared<disk::BlockProof>())
    {}

    void cancel() { cancelled_ = true; }
    bool done() const { return done_.load(); }
    bool present() const { return held_; }
    bool verified() const { return matched_; }
    std::vector<char> release() { return std::move(result_); }

    // The slot and job outlive each other independently. No pointer to
    // the owner crosses threads. The disk keeps the read proof alive.
    static void issue(std::shared_ptr<Stream> self, lt::session& session,
                      lt::torrent_handle handle, Metadata info)
    {
        lt::post(session.get_context(), [self, handle, info = std::move(info)] {
            try {
                auto const t = handle.native_handle();
                if (self->held(t)) {
                    auto* device = dynamic_cast<disk::Interface*>(&t->session().disk_thread());
                    if (device) {
                        device->playback(t->storage(),
                            [self, info](disk::Exchange& host, disk::Layout const& layout,
                                         disk::ReadProof const& saved) {
                                auto read = [&](int at, int count, char* data) {
                                    return !self->cancelled_
                                        && host.read(layout.start(self->piece) + at, count, data);
                                };
                                // A media discrepancy is scoped to this piece.
                                // It is not a failure of the disk job queue.
                                self->matched_ = (self->proof->size() || disk::authenticate(
                                    *self->proof, *info, saved, self->piece, read))
                                    && self->proof->copy(self->start, self->count, read, self->result_);
                                return !self->proof->failed();
                            },
                            [self, handle](lt::storage_error const& error) {
                                self->held_ = !error && self->held(handle.native_handle());
                                self->done_ = true;
                            });
                        return;
                    }
                }
            } catch (...) {
                // Nothing was published. A fresh picker observation is required.
            }
            self->done_ = true;
        });
    }
};
}
