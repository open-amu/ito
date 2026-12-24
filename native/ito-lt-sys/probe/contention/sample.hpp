// Only the real managed disk worker races with this in-memory host. The
// clock starts at playback submission and stops after copying the last block.
#pragma once

#include "uploads.hpp"
#include <chrono>
#include <cstring>
#include <iostream>

namespace contention {
class Sample {
    using Clock = std::chrono::steady_clock;
    using Time = Clock::time_point;

    Payload const& data_;
    Scenario const scenario_;
    int const pieces_;
    int const blocks_;
    std::string received_;
    Fixture f_;
    Uploads uploads_;
    int issued_ = 0;
    int copied_ = 0;
    bool wrote_ = false;
    bool flushed_ = false;
    bool completed_ = false;
    Time begin_, submitted_, first_ticket_, first_callback_, last_callback_;

    bool write() const { return scenario_.pattern == Pattern::write; }

    void queue_flush()
    {
        if (scenario_.fence()) {
            f_.disk->async_release_files(f_.storage, [this] {
                verify(uploads_.done(), "release passed an upload callback");
                completed_ = true;
            });
        } else if (write()) {
            // An inline flush on a write to B keeps foreground priority.
            // Reusing B's original bytes leaves the playback oracle intact.
            bool const throttled = f_.disk->async_write(f_.storage,
                {contract::disk::last, 0, block}, data_.bytes.data() + data_.size, {},
                [this](auto error) {
                    verify(!error && flushed_, "missing inline flush");
                    completed_ = true;
                }, lt::disk_interface::flush_piece);
            verify(!throttled, "uploads throttled the foreground write");
        } else {
            completed_ = true;
        }
    }

    void play()
    {
        for (int i = 0; i < blocks_; ++i) {
            auto const piece = lt::piece_index_t{i / data_.blocks};
            int const at = (i % data_.blocks) * block;
            f_.disk->async_read(f_.storage, {piece, at, block}, [this, i](auto buffer, auto error) {
                verify(completed_ && !error && buffer && buffer.size() == block, "playback callback");
                if (!copied_) first_callback_ = Clock::now();
                std::memcpy(received_.data() + i * block, buffer.data(), block);
                if (++copied_ == blocks_) last_callback_ = Clock::now();
            });
        }
    }

    void serve(ito_lt_request const& request)
    {
        switch (request.kind) {
        case ITO_LT_WRITE:
            verify(write() && !wrote_ && request.offset == uint64_t(data_.size)
                   && request.length == block && uploads_.reads() == 1
                   && std::memcmp(f_.data.data(), data_.bytes.data() + data_.size, block) == 0,
                   "unexpected write");
            wrote_ = true;
            break;
        case ITO_LT_FLUSH:
            verify(!flushed_ && (scenario_.fence() || wrote_), "unexpected flush");
            flushed_ = true;
            break;
        case ITO_LT_READ:
            // Queued neighbours in one piece may share a request.
            verify(request.length && request.length <= ITO_LT_MAX_TRANSFER && request.length % block == 0
                   && request.offset == uint64_t(issued_) * block, "unexpected playback read");
            if (!issued_) {
                first_ticket_ = Clock::now();
                uploads_.started_playback();
            }
            issued_ += static_cast<int>(request.length / block);
            return data_.reply(f_, request.ticket, request.offset, request.length);
        case ITO_LT_UPLOAD_READ:
            verify(request.length == uint32_t(data_.fill), "upload fill length");
            uploads_.issued();
            return data_.reply(f_, request.ticket, request.offset, request.length);
        default:
            throw std::runtime_error("unexpected disk operation");
        }
        verify(f_.host.complete(request.ticket, 1, nullptr, 0) == ITO_LT_OK, "disk acknowledgment");
    }

    void drain()
    {
        auto const end = begin_ + std::chrono::seconds(30);
        while (!f_.host.idle() || copied_ != blocks_ || !uploads_.done() || !completed_) {
            verify(Clock::now() < end && !f_.host.failed(), "disk rendezvous failed or timed out");
            ito_lt_request request{};
            verify(f_.host.poll(request, f_.data.data()) == ITO_LT_OK, "disk poll");
            if (request.ticket) serve(request);
            if (!f_.network.poll() && !request.ticket) std::this_thread::yield();
        }
        f_.empty();
        verify(!f_.host.failed() && issued_ == blocks_, "missing playback IO");
        verify(flushed_ == (write() || scenario_.fence()), "missing flush");
        verify(data_.bytes.compare(0, received_.size(), received_) == 0, "wrong playback bytes");
        uploads_.check();
    }

    static double micros(Time to, Time from)
    {
        return std::chrono::duration<double, std::micro>(to - from).count();
    }

public:
    Sample(Payload const& data, Scenario scenario, int pieces)
        : data_(data), scenario_(scenario), pieces_(pieces), blocks_(data.blocks * pieces),
          received_(data.size * pieces, 0), f_(data.files), uploads_(f_, data, scenario) {}

    void run(int iteration)
    {
        uploads_.queue();
        queue_flush();
        begin_ = Clock::now();
        play();
        submitted_ = Clock::now();
        uploads_.release();
        drain();
        if (iteration < 0) return;
        std::cout << data_.blocks << ',' << data_.size << ',' << pieces_ << ',' << scenario_.name
                  << ',' << iteration << ',' << micros(submitted_, begin_)
                  << ',' << micros(first_ticket_, submitted_) << ',' << micros(first_callback_, begin_)
                  << ',' << micros(last_callback_, begin_) << ',' << issued_
                  << ',' << uploads_.reads() << ',' << uploads_.reads_before()
                  << ',' << uploads_.callbacks_before() << '\n';
    }
};
}
