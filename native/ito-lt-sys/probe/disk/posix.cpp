// The Unix supervisor owns independent read-only pins. Reopen only a
// matching regular file relative to the directory holding the flock.
#include "files.hpp"
#include <cerrno>
#include <fcntl.h>
#include <stdexcept>
#include <sys/file.h>
#include <sys/stat.h>
#include <system_error>
#include <unistd.h>
#include <utility>

namespace probe::disk {
namespace {
template<class Buffer, class Operation>
void transfer(int fd, Buffer data, std::int64_t offset, std::int64_t remaining, Operation op)
{
    while (remaining > 0) {
        auto const n = op(fd, data, static_cast<std::size_t>(remaining), offset);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) throw std::system_error(n == 0 ? ENODATA : errno, std::generic_category());
        remaining -= n;
        data += n;
        offset += n;
    }
}
}

Descriptor::Descriptor(std::filesystem::path const& directory, PinnedObject const* expected)
    : Descriptor()
{
    fd_ = ::open(directory.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd_ < 0 || ::flock(fd_, LOCK_EX | LOCK_NB) != 0)
        throw std::system_error(errno, std::generic_category());
    if (expected && !(identity(true) == *expected))
        throw std::invalid_argument("foreign checkpoint directory");
}

Descriptor::Descriptor(Descriptor const& directory, char const* name, PinnedObject const* expected)
    : Descriptor()
{
    if (expected) {
        struct stat info{};
        if (::fstatat(directory.fd_, name, &info, AT_SYMLINK_NOFOLLOW) != 0 ||
            !S_ISREG(info.st_mode) || info.st_nlink != 1 ||
            std::uint64_t(info.st_dev) != expected->device ||
            std::uint64_t(info.st_ino) != expected->inode)
            throw std::invalid_argument("foreign checkpoint object");
    }
    int const flags = O_RDWR | O_CLOEXEC | O_NOFOLLOW | (expected ? O_NONBLOCK : O_CREAT | O_EXCL);
    fd_ = ::openat(directory.fd_, name, flags, 0600);
    if (fd_ < 0) throw std::system_error(errno, std::generic_category());
}

PinnedObject Descriptor::identity(bool directory) const
{
    struct stat info{};
    if (::fstat(fd_, &info) != 0) throw std::system_error(errno, std::generic_category());
    if (directory ? !S_ISDIR(info.st_mode) : !S_ISREG(info.st_mode) || info.st_nlink != 1)
        throw std::invalid_argument("unexpected checkpoint object");
    return {std::uint64_t(info.st_dev), std::uint64_t(info.st_ino)};
}

void Descriptor::read(char* data, std::int64_t offset, std::int64_t size) const
{
    transfer(fd_, data, offset, size, ::pread);
}

void Descriptor::write(char const* data, std::int64_t offset, std::int64_t size) const
{
    transfer(fd_, data, offset, size, ::pwrite);
}

bool Descriptor::flush() const { return ::fsync(fd_) == 0; }

bool Descriptor::close()
{
    return fd_ < 0 || ::close(std::exchange(fd_, -1)) == 0;
}
}
