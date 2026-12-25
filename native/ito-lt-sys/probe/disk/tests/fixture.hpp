// Drive the public disk interface on one io_context, without any network calls.
#pragma once

#include "../files.hpp"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/download_priority.hpp>
#include <libtorrent/file_storage.hpp>
#include <libtorrent/peer_request.hpp>
#include <libtorrent/performance_counters.hpp>
#include <cerrno>
#include <chrono>
#include <cstdlib>
#include <stdexcept>
#ifdef _WIN32
#include <random>
#else
#include <fcntl.h>
#include <sys/file.h>
#include <unistd.h>
#endif

namespace probe::tests {
namespace fs = std::filesystem;
using Priorities = lt::aux::vector<lt::download_priority_t, lt::file_index_t>;
constexpr int block = lt::default_block_size;
constexpr lt::piece_index_t first{0};

inline void require(bool condition, char const* message)
{
    if (!condition) throw std::runtime_error(message);
}

struct Workspace {
    fs::path root;

    Workspace()
    {
#ifdef _WIN32
        std::random_device random;
        for (unsigned attempt = 0; attempt < 16; ++attempt) {
            root = fs::temp_directory_path() / ("ito-disk-" + std::to_string(random()));
            if (fs::create_directory(root)) return;
        }
        throw std::runtime_error("temporary directory unavailable");
#else
        auto name = (fs::temp_directory_path() / "ito-disk-XXXXXX").string();
        require(::mkdtemp(name.data()) != nullptr, "temporary directory unavailable");
        root = name;
#endif
    }

    bool locked() const
    {
#ifdef _WIN32
        try {
            disk::Descriptor guard(root);
            require(guard.close(), "lock probe failed");
            return false;
        } catch (std::system_error const& error) {
            if (error.code() == std::errc::operation_would_block ||
                error.code() == std::errc::resource_unavailable_try_again) return true;
            throw;
        }
#else
        int const fd = ::open(root.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
        require(fd >= 0, "cannot inspect directory");
        int const result = ::flock(fd, LOCK_EX | LOCK_NB);
        int const code = errno;
        require(::close(fd) == 0 && (!result || code == EWOULDBLOCK), "lock probe failed");
        return result != 0;
#endif
    }

    ~Workspace()
    {
        std::error_code error;
        fs::remove_all(root, error);
    }
};

struct Fixture {
    Workspace workspace;
    lt::io_context network;
    lt::settings_pack settings;
    lt::counters counters;
    Disk host;
    std::unique_ptr<lt::disk_interface> disk = host.constructor()(network, settings, counters);
    lt::storage_holder storage;

    static lt::file_storage layout_for(bool padded)
    {
        lt::file_storage layout;
        if (padded) {
            layout.add_file("fixture/selected", 8);
            layout.add_file("fixture/pad", block - 8, lt::file_storage::flag_pad_file);
            layout.add_file("fixture/next", 16);
        } else {
            layout.add_file("fixture/before", 7);
            layout.add_file("fixture/selected", block);
            layout.add_file("fixture/after", block);
        }
        layout.set_piece_length(block);
        layout.set_num_pieces(padded ? 2 : 3);
        return layout;
    }

    explicit Fixture(bool padded = false, bool fresh = true)
        : Fixture(layout_for(padded), fresh) {}

    explicit Fixture(lt::file_storage const& layout, bool fresh = true)
    {
        storage = disk->new_torrent({layout, nullptr, "", lt::storage_mode_sparse, {}, {}}, {});
        if (fresh) {
            disk->async_check_files(storage, nullptr, {}, [](auto status, auto const& error) {
                require(status == lt::status_t::no_error && !error, "rejected fresh storage");
            });
            next();
        }
    }

    void next()
    {
        require(network.run_one_for(std::chrono::seconds(5)) == 1, "missing completion");
    }

    void choose(int file, bool allowed)
    {
        Priorities priorities(3, lt::dont_download);
        priorities[lt::file_index_t(file)] = lt::default_priority;
        disk->async_set_file_priority(storage, priorities, [&](auto const& error, auto result) {
            require(bool(error) != allowed, "incorrect selection decision");
            require(result == (allowed ? priorities : Priorities(3, lt::dont_download)),
                    "incorrect effective selection");
        });
        next();
    }

    void write(int piece, std::string const& data, int expected_error = 0)
    {
        lt::peer_request request{lt::piece_index_t(piece), 0, int(data.size())};
        disk->async_write(storage, request, data.data(), {}, [=](auto const& error) {
            require(error.ec.value() == expected_error, "incorrect write decision");
        });
        next();
    }

    void read(lt::peer_request request, std::string expected)
    {
        disk->async_read(storage, request, [=](lt::disk_buffer_holder buffer, auto const& error) {
            if (expected.empty()) {
                require(error && !buffer, "invalid or sparse read accepted");
            } else {
                require(!error && buffer && std::string(buffer.data(), buffer.size()) == expected,
                        "incorrect read");
            }
        });
        next();
    }
};
}
