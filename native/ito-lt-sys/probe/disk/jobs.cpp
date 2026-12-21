// Successful disk jobs complete on the network thread in submission order.
// A seal rejects new transfers but cannot cancel accepted writes ahead of it.
#include "jobs.hpp"
#include <libtorrent/disk_observer.hpp>
#include <algorithm>
#include <cerrno>

namespace probe::disk {
namespace {
lt::storage_error failure(int code, Work work)
{
    auto const operation = work == Work::read ? lt::operation_t::file_read
                                            : lt::operation_t::file_write;
    return lt::storage_error(lt::error_code(code, lt::generic_category()), operation);
}
}

Jobs::Jobs(lt::io_context& context, std::shared_ptr<Session> session)
    : context_(context), guard_(lt::make_work_guard(context)), session_(std::move(session)),
      worker_([this] { run(); }) {}

Jobs::~Jobs() { abort(true); }

bool Jobs::submit(lt::storage_index_t storage, Job job)
{
    bool const data = job.kind == Work::read || job.kind == Work::write;
    unsigned const limit = data ? 64 : job.kind == Work::stop ? 69 : 68;
    auto observer = std::move(job.observer);
    bool throttle = false;
    int reason = 0;
    {
        std::lock_guard lock(session_->gate);
        auto& facts = session_->facts;
        if (storage != lt::storage_index_t{} || !session_->layout || aborting_) reason = ECANCELED;
        else if (data && (facts.sealed || session_->access != Access::selected)) reason = EACCES;
        else if (facts.pending >= limit) reason = ENOBUFS;
        if (reason != 0) {
            ++facts.failures;
            if (!data && reason == ENOBUFS) {
                // These callbacks have no error parameter. Fail the isolated
                // experiment instead of posting a false completion before I/O.
                facts.sealed = true;
                throw std::system_error(ENOBUFS, std::generic_category());
            }
        } else {
            if (job.kind == Work::stop) facts.sealed = true;
            ++facts.pending;
            facts.peak_jobs = std::max(facts.peak_jobs, facts.pending);
            throttle = observer && facts.pending >= 8;
            if (throttle) job.observer = std::move(observer);
            queue_.push_back(std::move(job));
        }
    }
    if (reason != 0) {
        lt::post(context_, [done = std::move(job.complete), error = failure(reason, job.kind)] {
            done(error);
        });
        return false;
    }
    ready_.notify_one();
    return throttle;
}

void Jobs::abort(bool wait)
{
    {
        std::lock_guard lock(session_->gate);
        aborting_ = true;
        session_->facts.sealed = true;
    }
    ready_.notify_one();
    if (wait && worker_.joinable()) worker_.join();
}

void Jobs::run()
{
    for (;;) {
        std::unique_lock lock(session_->gate);
        ready_.wait(lock, [&] { return aborting_ || !queue_.empty(); });
        if (queue_.empty()) break;
        auto job = std::move(queue_.front());
        queue_.pop_front();
        lock.unlock();
        perform(std::move(job));
    }
    // A failed close is terminal and must never be inferred successful by retry.
    if (session_->files && !session_->files->close()) {
        std::lock_guard lock(session_->gate);
        ++session_->facts.failures;
    }
    guard_.reset();
}

void Jobs::perform(Job job)
{
    Files* files;
    lt::storage_error error;
    {
        std::unique_lock lock(session_->gate);
        if (job.kind == Work::stop && session_->access == Access::authorizing) {
            // A descriptor can already exist on the host thread before its
            // publication. Waiting here leaves the network thread free.
            session_->access = Access::cancelling;
            session_->authorization.notify_all();
            session_->authorization.wait(lock, [&] { return session_->access != Access::cancelling; });
        }
        if (job.kind == Work::stop && session_->access == Access::close_failed)
            error = failure(EIO, job.kind);
        files = session_->files.get();
    }
    DiskSnapshot delta;
    try {
        switch (job.kind) {
        case Work::read:
        case Work::write:
            job.transfer(*files, *session_->layout, delta);
            break;
        case Work::clear:
            if (files) job.transfer(*files, *session_->layout, delta);
            break;
        case Work::release:
            if (files && !files->flush()) error = failure(EIO, job.kind);
            break;
        case Work::stop:
            if (files && !files->close()) error = failure(EIO, job.kind);
            break;
        }
    } catch (std::system_error const& e) {
        error = failure(e.code().value(), job.kind);
    } catch (std::exception const&) {
        error = failure(EINVAL, job.kind);
    }

    lt::post(context_, [session = session_, kind = job.kind, error, delta,
                       done = std::move(job.complete), observer = std::move(job.observer)] {
        {
            std::lock_guard lock(session->gate);
            auto& facts = session->facts;
            --facts.pending;
            if (error) ++facts.failures;
            facts.reads += delta.reads;
            facts.writes += delta.writes;
            facts.v1_hashes += delta.v1_hashes;
            facts.v2_hashes += delta.v2_hashes;
            facts.payload_bytes += delta.payload_bytes;
            facts.boundary_bytes += delta.boundary_bytes;
            if (kind == Work::release) ++facts.releases;
            if (kind == Work::stop) {
                ++facts.stops;
                facts.closed = !error;
            }
        }
        done(error);
        if (observer) observer->on_disk();
    });
}
}
