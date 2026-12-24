// Hold the first or last host ticket until every playback block has been
// submitted. This orders the workloads without sleeping or polling a clock.
#pragma once

#include "scenario.hpp"
#include "disk/upload.hpp"

namespace contention {
class Uploads {
    Fixture& f_;
    Payload const& data_;
    Scenario const scenario_;
    uint64_t ticket_ = 0;
    uint64_t offset_ = 0;
    int completed_ = 0;
    int issued_ = 0;
    int callbacks_before_ = 0;
    int issued_before_ = 0;

    void enable()
    {
        verify(f_.host.upload().enable({data_.metadata, {true, true}}), "upload grant");
    }

    void send(int piece, int slot)
    {
        int const at = (slot % data_.blocks) * block;
        int const start = piece * data_.size + at;
        f_.disk->async_read(f_.storage, {lt::piece_index_t{piece}, at, block},
            [this, start](auto buffer, auto error) {
                if (scenario_.pattern == Pattern::revoke) {
                    verify(error && !buffer, "revoked upload returned data");
                } else {
                    verify(!error && buffer && buffer.size() == block
                           && data_.bytes.compare(start, block, buffer.data(), block) == 0,
                           "wrong upload bytes");
                }
                ++completed_;
            }, lt::disk_interface::force_copy);
    }

    void prime()
    {
        send(0, 0);
        for (int offset = 0; offset < data_.size; offset += data_.fill)
            data_.reply(f_, f_.take(ITO_LT_UPLOAD_READ, offset, data_.fill), offset, data_.fill);
        f_.next();
        verify(completed_ == 1 && f_.host.idle(), "cache not primed");
        completed_ = 0;
    }

    void hold(int piece)
    {
        int const lead = scenario_.pattern == Pattern::tail ? data_.size / data_.fill - 1 : 0;
        for (int i = 0; i <= lead; ++i) {
            offset_ = piece * data_.size + i * data_.fill;
            ticket_ = f_.take(ITO_LT_UPLOAD_READ, offset_, data_.fill);
            ++issued_;
            if (i != lead) data_.reply(f_, ticket_, offset_, data_.fill);
        }
    }

public:
    Uploads(Fixture& f, Payload const& data, Scenario scenario)
        : f_(f), data_(data), scenario_(scenario) {}

    void queue()
    {
        if (scenario_.pattern == Pattern::off) return;
        enable();
        if (scenario_.prime()) prime();
        if (scenario_.pattern == Pattern::regrant) {
            verify(f_.host.upload().revoke(), "revoke before regrant");
            enable();
        }
        for (int i = 0; i < scenario_.uploads(); ++i) {
            int const piece = scenario_.alternate() ? i % 2 : int(scenario_.pattern == Pattern::change);
            send(piece, i);
            if (!i && scenario_.pattern != Pattern::warm) hold(piece);
        }
        verify(f_.host.upload().status().pending == unsigned(scenario_.uploads()), "upload credits");
        if (scenario_.pattern == Pattern::revoke)
            verify(f_.host.upload().revoke(), "revoke outstanding uploads");
    }

    void release()
    {
        if (ticket_) data_.reply(f_, ticket_, offset_, data_.fill);
    }

    void started_playback()
    {
        issued_before_ = issued_;
        callbacks_before_ = completed_;
    }

    void issued() { ++issued_; }
    bool done() const { return completed_ == scenario_.uploads(); }
    int reads() const { return issued_; }
    int reads_before() const { return issued_before_; }
    int callbacks_before() const { return callbacks_before_; }

    void check() const
    {
        verify(done() && f_.host.upload().status().pending == 0, "leaked upload credit");
        int expected = data_.size / data_.fill;
        if (!scenario_.uploads() || scenario_.pattern == Pattern::warm) expected = 0;
        else if (scenario_.pattern == Pattern::revoke) expected = 1;
        else if (scenario_.alternate()) expected *= 2; // A and B each fill once.
        verify(issued_ == expected, "unexpected upload cache behavior");
        bool const whole = scenario_.fence() || scenario_.pattern == Pattern::tail;
        verify(issued_before_ == (whole ? expected : int(ticket_ != 0)), "upload overtook playback");
    }
};
}
