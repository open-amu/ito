// Demand uses the same deadlines as the managed path. Never ask the bare
// disk backend for a block until the picker has verified the entire piece.
#pragma once

#include "sample.hpp"
#include <libtorrent/torrent_handle.hpp>
#include <libtorrent/torrent_status.hpp>
#include <iostream>
#include <vector>

namespace playback {
class Stream {
    unsigned held_ = 0;
    std::vector<lt::piece_index_t> pending_;

public:
    void observe(lt::torrent_handle const& handle, int index)
    {
        require(index >= 0 && index < 4);
        if (handle.have_piece(lt::piece_index_t{index})) held_ |= 1u << index;
    }

    void wait(lt::piece_index_t index) { pending_.push_back(index); }

    void advance(lt::torrent_handle const& handle)
    {
        for (auto it = pending_.begin(); it != pending_.end();) {
            if (!handle.have_piece(*it)) {
                ++it;
                continue;
            }
            handle.read_piece(*it);
            it = pending_.erase(it);
        }
    }

    void report(lt::torrent_handle const& handle, int width) const
    {
        require(pending_.empty() && !(held_ & 1u));
        auto const status = handle.status();
        require(!status.errc && !status.total_payload_upload
                && status.total_payload_download >= 4 * width
                && status.total_payload_download <= length);
        std::cout << "stream " << status.total_payload_download << " " << held_ << "\n";
    }
};
}
