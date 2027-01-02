// Each session installs a single immutable layout on its network thread.
// Queue admission publishes it to the worker. It outlives every callback.
#pragma once

#include "budget.hpp"
#include "exchange.hpp"
#include "layout.hpp"
#include "read_proof.hpp"
#include "statistics.hpp"
#include "upload.hpp"
#include <atomic>
#include <memory>

namespace ito::native::disk {
class State {
    enum class Phase { fresh, claimed, attached, checked, resetting, detached };
    std::atomic<Phase> phase_{Phase::fresh};
    std::unique_ptr<Layout const> layout_;
    std::atomic<bool> cancelled_{false};
    std::atomic<bool> failed_{false};
    std::atomic<unsigned> pending_{0};
    std::atomic<uint64_t> cleared_{0};
    JobBudget budget_;
    Exchange exchange_;
    ReadProof proof_;
    Upload upload_;
    Statistics statistics_;
public:
    bool claim()
    {
        auto expected = Phase::fresh;
        return !cancelled_ && phase_.compare_exchange_strong(expected, Phase::claimed);
    }

    bool attach(lt::file_storage const& layout)
    {
        if (cancelled_ || failed_ || phase_ != Phase::claimed) return false;
        layout_ = Layout::capture(layout);
        if (!layout_) return false;
        phase_ = Phase::attached;
        return true;
    }

    bool attached(lt::storage_index_t storage) const
    {
        auto const current = phase_.load();
        return storage == lt::storage_index_t{} && !cancelled_ && !failed_
            && (current == Phase::attached || current == Phase::checked || current == Phase::resetting);
    }

    void detach()
    {
        phase_ = Phase::detached;
        cancel();
    }

    // Only the paused owner can authorize another empty picker. No
    // payload job is admitted until the matching disk check arrives.
    bool reset()
    {
        auto expected = Phase::checked;
        if (cancelled_ || failed_ || !idle()
            || !phase_.compare_exchange_strong(expected, Phase::resetting)) return false;
        proof_.reset();
        upload_.reset();
        return true;
    }

    bool check(bool empty_request)
    {
        auto expected = Phase::attached;
        if (cancelled_ || failed_) return false;
        if (phase_.compare_exchange_strong(expected, Phase::checked)) return true;
        expected = Phase::resetting;
        return empty_request && phase_.compare_exchange_strong(expected, Phase::checked);
    }

    void cancel() noexcept
    {
        upload_.revoke();
        cancelled_ = true;
        exchange_.cancel();
    }

    JobBudget const& budget() const { return budget_; }

    bool begin(Work kind, unsigned offline_blocks = 0)
    {
        // Uploads already own a buffer permit. Count the worker job
        // separately so handing the buffer to a peer cannot block reuse.
        if (kind != Work::upload && !budget_.take(kind, offline_blocks)) return false;
        ++pending_;
        return true;
    }

    void finish(Work kind, bool cleared)
    {
        if (kind != Work::upload) budget_.release(kind);
        // Only successful CLEAR transfers can advance this counter. Tickets
        // cannot wrap, so neither can the subset of acknowledged clears.
        if (cleared) ++cleared_;
        --pending_;
    }

    // No one will answer another request once the owner sees failure.
    // Release any outstanding wait, even if failure came from admission
    // on the network thread while a different job was in progress.
    void fail() noexcept
    {
        upload_.revoke();
        failed_ = true;
        exchange_.cancel();
    }
    Statistics& statistics() { return statistics_; }
    Upload& upload() { return upload_; }
    // An optional preview holds one upload permit until its network
    // completion. No other job may bypass this counter, even after dequeue.
    bool no_ordinary_jobs() const { return pending_ == 0; }
    bool idle() const { return no_ordinary_jobs() && !upload_.status().pending; }
    bool failed() const { return failed_; }
    bool cancelled() const { return cancelled_; }
    bool checked() const { return phase_ == Phase::checked && !cancelled_; }
    bool detached() const { return phase_ == Phase::detached; }
    uint64_t clear_epoch() const { return cleared_; }
    Layout const& layout() const { return *layout_; }
    ReadProof& proof() { return proof_; }
    Exchange& exchange() { return exchange_; }
};
}
