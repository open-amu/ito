// The session owns exactly one torrent. No host operation waits for an
// alert. A complete, independent inspect is the only way to recover loss.
#pragma once

#include "ingest.hpp"
#include "observations.hpp"
#include "policy.hpp"

namespace ito::native::torrent {

class Owner {
    // Keep the rendezvous alive until libtorrent has joined its worker.
    ManagedDisk disk_;
    lt::session backend_;
    std::shared_ptr<lt::torrent_info const> metadata_;
    lt::torrent_handle handle_;
    Observations observations_;
    Selection selection_;
    Ingest ingest_;
    Motion motion_;
    bool checked_ = false;
    bool failed_ = false;

    bool ready() const { return checked_ && !observations_.incomplete(); }

    bool readback(ito_lt_snapshot& snapshot, ito_lt_file* files)
    {
        Notices seen;
        if (!observations_.capture(backend_, handle_, seen)) return false;
        if (seen.loss) selection_.invalidate();
        auto const status = handle_.status({});
        auto const actual = handle_.get_file_priorities();
        auto const& layout = metadata_->files();
        if (status.errc || status.handle != handle_ || !status.has_metadata
            || !(status.flags & lt::torrent_flags::upload_mode)
            || (status.flags & lt::torrent_flags::auto_managed)
            || status.total_payload_download != 0
            || actual.size() != static_cast<std::size_t>(layout.num_files())
            || disk_.failed() || disk_.detached()) return false;
        checked_ = disk_.checked() && status.state != lt::torrent_status::checking_files
            && status.state != lt::torrent_status::checking_resume_data;
        ingest_.observe(handle_, disk_);
        bool const idle = disk_.idle() && !ingest_.pending();
        bool const survey = observations_.incomplete() && !seen.loss && idle && checked_;
        bool const reply = seen.priority && !observations_.incomplete();
        if (!selection_.observe(actual, reply, survey)) return false;
        if (!motion_.observe(bool(status.flags & lt::torrent_flags::paused), idle,
                             seen.paused && !seen.loss, survey)) return false;
        if (survey && !selection_.pending() && motion_.stable()) observations_.verified();

        snapshot = {observations_.loss_epoch(), 0, static_cast<uint32_t>(layout.piece_length()),
                    static_cast<uint32_t>(layout.num_files()), ready(), motion_.paused(),
                    selection_.evidence(), idle && ready() && motion_.stable() && !selection_.pending(),
                    ingest_.status(), 0};
        for (auto slot : layout.file_range()) {
            auto const index = static_cast<int>(slot);
            files[index] = {static_cast<uint64_t>(layout.file_size(slot)), layout.pad_file_at(slot),
                            actual[index] != lt::dont_download};
        }
        return true;
    }

public:
    explicit Owner(uint32_t limit) : backend_(settings(disk_, limit)) {}
    ~Owner() { disk_.cancel(); }

    template <class Operation>
    uint32_t call(Operation operation)
    {
        if (failed_ || disk_.failed()) return ITO_LT_FAILED;
        try {
            auto const result = operation(*this);
            if (result == ITO_LT_FAILED) failed_ = true;
            return result;
        } catch (...) {
            // A mutator may already have reached the network thread.
            failed_ = true;
            return ITO_LT_FAILED;
        }
    }

    uint32_t load(uint8_t const* data, uint32_t length)
    {
        if (metadata_) return ITO_LT_INVALID;
        auto metadata = parse(data, length);
        if (!metadata) return ITO_LT_INVALID;
        auto params = admission(metadata);
        lt::error_code error;
        handle_ = backend_.add_torrent(params, error);
        if (error || !handle_.is_valid()) return ITO_LT_FAILED;
        metadata_ = std::move(metadata);
        return ITO_LT_OK;
    }

    uint32_t inspect(ito_lt_snapshot& snapshot, ito_lt_file* files, uint32_t capacity)
    {
        if (!metadata_ || static_cast<uint32_t>(metadata_->num_files()) > capacity)
            return ITO_LT_INVALID;
        return readback(snapshot, files) ? ITO_LT_OK : ITO_LT_FAILED;
    }

    uint32_t select(uint8_t const* enabled, uint32_t count)
    {
        if (!metadata_) return ITO_LT_INVALID;
        if (!ready() || !motion_.stable() || selection_.pending() || ingest_.pending())
            return ITO_LT_BUSY;
        return selection_.submit(handle_, metadata_->files(), enabled, count);
    }

    uint32_t pause(bool paused)
    {
        if (!metadata_) return ITO_LT_INVALID;
        if (!ready()) return ITO_LT_BUSY;
        return motion_.request(handle_, paused);
    }

    uint32_t piece(uint32_t index, uint8_t const* data, uint32_t length)
    {
        if (!metadata_ || index >= static_cast<uint32_t>(metadata_->num_pieces()))
            return ITO_LT_INVALID;
        if (!ready() || !motion_.running() || !selection_.confirmed() || ingest_.pending()
            || !disk_.idle() || observations_.diagnostics_pending()) return ITO_LT_BUSY;
        return ingest_.submit(handle_, *metadata_, selection_, disk_,
                              lt::piece_index_t{static_cast<int>(index)}, data, length);
    }

    uint32_t have(uint32_t index, uint32_t& have) const
    {
        if (!metadata_ || index >= static_cast<uint32_t>(metadata_->num_pieces()))
            return ITO_LT_INVALID;
        if (!ready()) return ITO_LT_BUSY;
        have = handle_.have_piece(lt::piece_index_t{static_cast<int>(index)});
        return ITO_LT_OK;
    }

    uint32_t post()
    {
        if (!metadata_) return ITO_LT_INVALID;
        return observations_.post(backend_);
    }

    uint32_t poll(ito_lt_request& request, uint8_t* data) { return disk_.poll(request, data); }

    uint32_t complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length)
    {
        return disk_.complete(ticket, success, data, length);
    }
};
}
