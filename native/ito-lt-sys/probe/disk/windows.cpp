// Use synchronous handles and explicit offsets. The parent is the private
// fixture directory. Keep it pinned and exclude a second writer by one byte.
#include "files.hpp"
#include <windows.h>
#include <cstring>
#include <stdexcept>
#include <system_error>
#include <utility>

namespace probe::disk {
namespace {
[[noreturn]] void failed(DWORD code)
{
    throw std::system_error(static_cast<int>(code), std::system_category());
}

HANDLE open(std::filesystem::path const& path, DWORD disposition, bool directory = false)
{
    auto const file = ::CreateFileW(path.c_str(), directory ? GENERIC_READ : GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr, disposition,
        FILE_FLAG_OPEN_REPARSE_POINT | (directory ? FILE_FLAG_BACKUP_SEMANTICS : 0), nullptr);
    if (file == INVALID_HANDLE_VALUE) failed(::GetLastError());
    return file;
}

PinnedObject identify(HANDLE file, bool directory)
{
    BY_HANDLE_FILE_INFORMATION info{};
    FILE_ID_INFO id{};
    if (!::GetFileInformationByHandle(file, &info)
        || !::GetFileInformationByHandleEx(file, FileIdInfo, &id, sizeof(id)))
        failed(::GetLastError());
    if (::GetFileType(file) != FILE_TYPE_DISK || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)
        || bool(info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != directory
        || (!directory && info.nNumberOfLinks != 1))
        throw std::invalid_argument("unexpected checkpoint object");
    PinnedObject result{id.VolumeSerialNumber, 0, 0};
    std::memcpy(&result.inode, id.FileId.Identifier, sizeof(result.inode));
    std::memcpy(&result.high, id.FileId.Identifier + sizeof(result.inode), sizeof(result.high));
    return result;
}

OVERLAPPED at(std::uint64_t offset)
{
    OVERLAPPED request{};
    request.Offset = static_cast<DWORD>(offset);
    request.OffsetHigh = static_cast<DWORD>(offset >> 32);
    return request;
}

template<class Buffer, class Operation>
void transfer(HANDLE file, Buffer data, std::int64_t offset, std::int64_t remaining, Operation op)
{
    // Each slice is bounded by one libtorrent block.
    while (remaining > 0) {
        auto request = at(static_cast<std::uint64_t>(offset));
        DWORD n = 0;
        if (!op(file, data, static_cast<DWORD>(remaining), &n, &request)) {
            auto const code = ::GetLastError();
            if (code != ERROR_HANDLE_EOF) failed(code);
        }
        if (!n) throw std::system_error(std::make_error_code(std::errc::no_message_available));
        remaining -= n;
        data += n;
        offset += n;
    }
}
}

Descriptor::Descriptor(std::filesystem::path const& directory, PinnedObject const* expected)
    : Descriptor()
{
    path_ = directory;
    handle_ = open(directory, OPEN_EXISTING, true);
    auto const parent = identity(true);
    if (expected && !(parent == *expected))
        throw std::invalid_argument("foreign checkpoint directory");
    lock_ = open(directory / lock_name, OPEN_ALWAYS);
    identify(lock_, false);
    auto request = at(std::uint64_t{1} << 62);
    if (!::LockFileEx(lock_, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &request)) {
        auto const code = ::GetLastError();
        if (code == ERROR_LOCK_VIOLATION)
            throw std::system_error(std::make_error_code(std::errc::resource_unavailable_try_again));
        failed(code);
    }
}

Descriptor::Descriptor(Descriptor const& directory, char const* name, PinnedObject const* expected)
    : Descriptor()
{
    handle_ = open(directory.path_ / name, expected ? OPEN_EXISTING : CREATE_NEW);
    auto const actual = identity(false);
    if (expected && !(actual == *expected))
        throw std::invalid_argument("foreign checkpoint object");
}

PinnedObject Descriptor::identity(bool directory) const { return identify(handle_, directory); }

void Descriptor::read(char* data, std::int64_t offset, std::int64_t size) const
{
    transfer(handle_, data, offset, size, ::ReadFile);
}

void Descriptor::write(char const* data, std::int64_t offset, std::int64_t size) const
{
    transfer(handle_, data, offset, size, ::WriteFile);
}

bool Descriptor::flush() const { return ::FlushFileBuffers(handle_) != 0; }

bool Descriptor::close()
{
    bool const file_ok = !handle_ || ::CloseHandle(std::exchange(handle_, nullptr));
    bool const lock_ok = !lock_ || ::CloseHandle(std::exchange(lock_, nullptr));
    return file_ok && lock_ok;
}
}
