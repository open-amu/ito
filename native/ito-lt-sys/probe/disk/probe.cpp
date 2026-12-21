// Host-side controls for one private fixture. Authorization does real file I/O
// on the caller's thread before publishing any descriptors to the session.
#include "interface.hpp"
#include <stdexcept>

namespace probe {
Disk::Disk() : session_(std::make_shared<disk::Session>()) {}

lt::disk_io_constructor_type Disk::constructor() const
{
    return [session = session_](lt::io_context& context, lt::settings_interface const&, lt::counters&) {
        {
            std::lock_guard lock(session->gate);
            if (session->access != disk::Access::uninstalled)
                throw std::logic_error("disk already installed");
            session->access = disk::Access::waiting;
        }
        return std::make_unique<disk::Interface>(context, session);
    };
}

Pins Disk::authorize(std::filesystem::path const& directory, lt::file_index_t selected)
{
    {
        std::lock_guard lock(session_->gate);
        if (session_->access != disk::Access::checked || session_->facts.sealed)
            throw std::logic_error("disk cannot accept another selection");
        auto const* layout = session_->layout.get();
        if (!layout || selected < lt::file_index_t{} || selected >= layout->end_file() ||
            layout->pad_file_at(selected) || layout->file_size(selected) == 0)
            throw std::invalid_argument("invalid selection");
        // A failed open consumes the authorization. Discard that fixture.
        session_->access = disk::Access::authorizing;
    }
    std::unique_ptr<disk::Files> files;
    Pins pins{};
    try {
        files = std::make_unique<disk::Files>(directory, selected);
        pins = files->pins();
    } catch (...) {
        files.reset();
        session_->finish_authorization(nullptr);
        throw;
    }
    if (!session_->finish_authorization(std::move(files)))
        throw std::logic_error("disk sealed during authorization");
    return pins;
}

bool disk::Session::finish_authorization(std::unique_ptr<Files> candidate,
                                         std::optional<Rechecked> proof)
{
    std::unique_lock lock(gate);
    if (candidate && !facts.sealed) {
        files = std::move(candidate);
        rechecked = std::move(proof);
        access = rechecked ? Access::waiting : Access::ready;
        return true;
    }
    // A stop may already be waiting. Keep the attempt in flight until the
    // provisional handles and the directory lock are actually released.
    lock.unlock();
    bool const closed = !candidate || candidate->close();
    lock.lock();
    access = closed ? Access::denied : Access::close_failed;
    authorization.notify_all();
    return false;
}

void Disk::seal()
{
    std::lock_guard lock(session_->gate);
    session_->facts.sealed = true;
}

DiskSnapshot Disk::snapshot() const
{
    std::lock_guard lock(session_->gate);
    return session_->facts;
}
}
