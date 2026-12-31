// A single worker owns at most one read-only payload descriptor and one
// whole-piece scratch buffer. Only the verified slice crosses to the socket.
#include "interface.hpp"
#include <boost/asio/error.hpp>
#include <algorithm>
#include <cerrno>
#include <cstring>
#include <fcntl.h>
#include <new>
#include <sys/file.h>
#include <unistd.h>

namespace seeding::disk {
namespace {
enum class Result { verified, bad_hash, missing, denied };

bool matches(struct stat const& opened, Grant const& grant)
{
    return S_ISREG(opened.st_mode) && opened.st_size == length && opened.st_nlink == 1
        && opened.st_dev == grant.identity.st_dev && opened.st_ino == grant.identity.st_ino;
}

Result load(int fd, Grant const& grant, unsigned char* bytes)
{
    struct stat observed{};
    if (::flock(fd, LOCK_SH | LOCK_NB) || ::fstat(fd, &observed) || !matches(observed, grant))
        return Result::denied;
    int offset = 0;
    while (offset < length) {
        auto const n = ::pread(fd, bytes + offset, length - offset, offset);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return Result::denied;
        offset += static_cast<int>(n);
    }
    if (::lstat(grant.payload.c_str(), &observed) || !matches(observed, grant))
        return Result::denied;
    auto const status = ito_lt_torrent_verify_piece(&grant.hashes, bytes, length);
    if (status == ITO_LT_PIECE_RECHECK_REQUIRED) return Result::bad_hash;
    return status == ITO_LT_OK ? Result::verified : Result::denied;
}

Result verify(State& state, Job const& job, char* result)
{
    auto const& grant = *job.grant;
    int const fd = ::open(grant.payload.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0) return errno == ENOENT ? Result::missing : Result::denied;
    {
        std::lock_guard lock(state.mutex);
        state.open_file = grant.storage;
        ++state.facts.files;
        state.facts.peak_files = std::max(state.facts.peak_files, state.facts.files);
    }
    std::array<unsigned char, length> data;
    auto const status = load(fd, grant, data.data());
    bool const closed = ::close(fd) == 0;
    {
        std::lock_guard lock(state.mutex);
        if (closed) --state.facts.files;
        else state.closing = true; // Keep an unconfirmed close visible to the trial.
    }
    if (!closed) return Result::denied;
    if (status == Result::verified) std::memcpy(result, data.data() + job.offset, ITO_LT_BLOCK);
    return status;
}

// The callback may drop the holder synchronously or pass it to the
// socket. Keep one reservation until the last of the two is finished.
struct Credit {
    Credit(std::shared_ptr<State> owner, unsigned position, bool reserved)
        : state(std::move(owner)), index(position), buffer(reserved) {}
    Credit(Credit const&) = delete;
    ~Credit() { state->release(index, buffer); }

    std::shared_ptr<State> state;
    unsigned index;
    bool buffer;
};

struct Block final : lt::buffer_allocator_interface {
    explicit Block(std::shared_ptr<Credit> owner) : credit(std::move(owner)) {}
    void free_disk_buffer(char*) override { delete this; }
    lt::disk_buffer_holder handoff() { return {*this, bytes, ITO_LT_BLOCK}; }

    std::shared_ptr<Credit> credit;
    char bytes[ITO_LT_BLOCK];
};
}

void State::release(unsigned index, bool buffer)
{
    std::lock_guard lock(mutex);
    --facts.seeds[index].outstanding;
    --outstanding;
    if (buffer) --facts.buffers;
    wake.notify_one();
}

Interface::Interface(lt::io_context& io, std::shared_ptr<State> state)
    : io_(io), guard_(lt::make_work_guard(io)), state_(std::move(state)), worker_([this] { run(); }) {}

void Interface::abort(bool wait)
{
    {
        std::lock_guard lock(state_->mutex);
        state_->closing = true;
        state_->facts.gated = false;
    }
    state_->wake.notify_one();
    if (wait && worker_.joinable()) worker_.join();
}

void Interface::run()
{
    std::unique_lock lock(state_->mutex);
    auto& facts = state_->facts;
    for (;;) {
        // If a live read cannot start, cancelled reads and file barriers
        // still run, in their original order, without another send credit.
        auto const at = std::find_if(queue_.begin(), queue_.end(), [&](Job const& job) {
            return job.barrier || !state_->current(job.grant->index)
                || (!facts.gated && facts.buffers < ITO_LT_UPLOAD_JOBS);
        });
        if (at == queue_.end()) {
            if (state_->closing) break;
            state_->wake.wait(lock);
            continue;
        }
        auto job = std::move(*at);
        queue_.erase(at);
        if (job.barrier) {
            lock.unlock();
            lt::post(io_, [state = state_, done = std::move(job.barrier)] {
                {
                    std::lock_guard guard(state->mutex);
                    --state->barriers;
                }
                done();
            });
        } else {
            --facts.queued;
            bool const admitted = state_->current(job.grant->index);
            if (admitted) {
                ++facts.buffers;
                facts.peak_buffers = std::max(facts.peak_buffers, facts.buffers);
            }
            lock.unlock();
            perform(std::move(job), admitted);
        }
        lock.lock();
    }
    state_->joined = true;
    lock.unlock();
    guard_.reset();
}

void Interface::perform(Job job, bool admitted)
{
    auto const index = job.grant->index;
    auto credit = std::make_shared<Credit>(state_, index, admitted);
    std::unique_ptr<Block> block;
    auto result = Result::denied;
    if (admitted) {
        block.reset(new (std::nothrow) Block(credit));
        if (block) result = verify(*state_, job, block->bytes);
        if (result != Result::verified) {
            std::lock_guard lock(state_->mutex);
            if (state_->current(index)) state_->slots[index].phase = Phase::stopped;
            else result = Result::denied;
        }
    }
    lt::post(io_, [credit = std::move(credit), result, block = std::move(block),
                   done = std::move(job.read)]() mutable {
        // Removal cannot admit another generation until all credits
        // return. A stop after verification still cancels the handoff.
        bool allowed;
        {
            auto const& state = credit->state;
            auto const index = credit->index;
            std::lock_guard lock(state->mutex);
            allowed = result == Result::verified && state->current(index);
            auto& row = state->facts.seeds[index];
            if (allowed) ++row.verified;
            else ++row.denied;
            if (result == Result::bad_hash) ++row.bad_hash;
            if (result == Result::missing) ++row.missing;
        }
        if (allowed) return done(block.release()->handoff(), {});
        done({}, lt::storage_error(boost::asio::error::operation_aborted, lt::operation_t::file_read));
    });
}
}
