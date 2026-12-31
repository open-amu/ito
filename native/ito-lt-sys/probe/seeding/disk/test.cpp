// Exercise the actual storage callbacks with no peer or timing dependency.
// A release is observable only after the last holder has returned its credit.
#include "../disk.hpp"
#include "ito_lt.h"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/hasher.hpp>
#include <libtorrent/peer_request.hpp>
#include <libtorrent/performance_counters.hpp>
#include <libtorrent/session_handle.hpp>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <vector>

namespace {
namespace fs = std::filesystem;
constexpr int block = ITO_LT_BLOCK;
constexpr lt::piece_index_t piece{0};
constexpr auto upload = lt::disk_interface::force_copy;

void require(bool ok, char const* message)
{
    if (!ok) throw std::runtime_error(message);
}

struct Workspace {
    fs::path path;
    Workspace()
    {
        auto name = (fs::temp_directory_path() / "ito-seeding-XXXXXX").string();
        require(::mkdtemp(name.data()) != nullptr, "cannot create disposable root");
        path = name;
    }

    ~Workspace()
    {
        std::error_code error;
        fs::remove_all(path, error);
    }
};

std::string bytes(unsigned index)
{
    return std::string(block, char(index + 1)) + std::string(block, char(index + 2));
}

struct Trial {
    Workspace root;
    lt::io_context io;
    lt::settings_pack settings;
    lt::counters counters;
    seeding::Disk host;
    std::unique_ptr<lt::disk_interface> disk = host.constructor()(io, settings, counters);
    std::array<lt::storage_holder, 100> owners;
    std::shared_ptr<lt::torrent_info> latest;
    std::vector<lt::disk_buffer_holder> held;
    int sent = 0, denied = 0;

    void next() { require(io.run_one() == 1, "missing disk reply"); }

    void attach(unsigned index, bool valid = true)
    {
        auto const name = "seed" + std::to_string(index);
        auto const data = bytes(index);
        std::ofstream(root.path / name, std::ios::binary) << data;
        lt::file_storage files;
        files.add_file(name, 2 * block);
        lt::create_torrent torrent(files, 2 * block, lt::create_torrent::v1_only);
        torrent.set_hash(piece, lt::hasher(data.data(), 2 * block).final());
        auto meta = torrent.generate_buf();
        lt::add_torrent_params add;
        add.ti = std::make_shared<lt::torrent_info>(meta, lt::from_span);
        latest = add.ti;
        add.info_hashes = add.ti->info_hashes();
        add.flags |= lt::torrent_flags::upload_mode;
        add.flags &= ~(lt::torrent_flags::auto_managed | lt::torrent_flags::paused);
        add.have_pieces.resize(1, valid);
        auto const generation = host.authorize(index, root.path, *add.ti);
        owners[index] = disk->new_torrent({add.ti->files(), nullptr, root.path.string(),
                                            lt::storage_mode_sparse, {}, add.info_hashes.v1}, {});
        disk->async_check_files(owners[index], &add, {}, [valid](auto status, auto const& error) {
            require(valid == (status == lt::status_t::no_error) && valid != bool(error),
                    "incorrect resume authorization");
        });
        next();
        auto const row = host.snapshot().seeds[index];
        require(row.ready == valid && !row.removed && row.generation == generation, "bad admission");
    }

    void read(unsigned index, int offset = 0, bool hold = false)
    {
        disk->async_read(owners[index], {piece, offset, block},
            [this, index, offset, hold](lt::disk_buffer_holder value, auto const& error) {
                if (error) {
                    require(!value, "rejected read exposed bytes");
                    ++denied;
                    return;
                }
                require(value && value.size() == block
                        && std::string(value.data(), block) == bytes(index).substr(offset, block),
                        "unverified block or wrong owner");
                ++sent;
                if (hold) held.push_back(std::move(value));
            }, upload);
    }

    void remove(unsigned index)
    {
        bool stopped = false;
        disk->async_stop_torrent(owners[index], [&] { stopped = true; });
        while (!stopped) next();
        owners[index].reset();
    }
};

void bounded_dispatch()
{
    Trial t;
    t.host.gate(true);
    for (unsigned i = 0; i < 100; ++i) t.attach(i);
    for (unsigned i = 0; i < 100; ++i) t.read(i, 0, true);
    auto const pending = t.host.snapshot();
    require(pending.gated && pending.queued == 100 && !pending.buffers && !pending.peak_files,
            "gate admitted file reads or charged buffers");
    for (auto const& row : pending.seeds)
        require(row.ready && row.outstanding == 1 && !row.verified, "missing sender at gate");
    t.host.gate(false);
    while (t.sent < 32) t.next();
    auto const full = t.host.snapshot();
    require(full.buffers == 32 && full.peak_buffers == 32 && full.queued == 68, "wrong send bound");
    t.remove(0);
    require(!t.host.snapshot().seeds[0].removed, "forgot a handed-off buffer");
    t.held.clear();
    while (t.sent < 100) {
        t.next();
        t.held.clear();
    }
    auto const drained = t.host.snapshot();
    require(drained.seeds[0].removed && !drained.files && drained.peak_files == 1
            && !drained.buffers && drained.peak_buffers == 32 && drained.peak_queue == 100,
            "send credits or payload descriptors leaked");
    for (auto const& row : drained.seeds)
        require(row.reads == 1 && row.verified == 1 && !row.denied && !row.outstanding,
                "incorrect completed sender counts");
}

void remove_while_gated()
{
    Trial t;
    t.attach(0);
    t.attach(1);
    auto const old = static_cast<lt::storage_index_t>(t.owners[1]);
    t.host.gate(true);
    t.read(0);
    t.read(1);
    t.remove(1);
    auto const retired = t.host.snapshot();
    require(t.denied == 1 && !t.sent && retired.seeds[1].removed && retired.seeds[1].denied == 1
            && retired.queued == 1 && !retired.peak_files, "stop missed a gated read");
    t.attach(1);
    require(t.host.snapshot().seeds[1].generation > retired.seeds[1].generation, "reused generation");
    t.disk->remove_torrent(old);
    bool stale = false;
    t.disk->async_read(old, {piece, 0, block}, [&](auto value, auto const& error) {
        stale = error && !value;
    }, upload);
    require(stale && t.host.snapshot().seeds[1].ready, "late work crossed generations");
    t.read(1, block);
    t.host.gate(false);
    while (t.sent < 2) t.next();
    require(t.host.snapshot().seeds[1].reads == 1, "old callback changed current count");
}

void corruption_and_removal()
{
    Trial t;
    for (unsigned i = 0; i < 3; ++i) t.attach(i);
    t.read(0);
    t.next();
    require(t.sent == 1, "failed initial read");
    std::fstream(t.root.path / "seed0", std::ios::binary | std::ios::out | std::ios::in)
        .seekp(block).put('!');
    fs::remove(t.root.path / "seed1");
    for (unsigned i = 0; i < 3; ++i) t.read(i);
    while (t.sent + t.denied < 4) t.next();
    auto const facts = t.host.snapshot();
    require(t.sent == 2 && t.denied == 2 && facts.seeds[0].reads == 2
            && facts.seeds[0].verified == 1 && facts.seeds[0].denied == 1
            && !facts.seeds[0].ready && !facts.seeds[1].ready && facts.seeds[2].verified == 1,
            "cold or previously sent bad piece escaped, or sibling failed");
    require(facts.seeds[0].bad_hash == 1 && !facts.seeds[0].missing
            && facts.seeds[1].missing == 1 && !facts.seeds[1].bad_hash
            && !facts.seeds[2].bad_hash && !facts.seeds[2].missing,
            "disk denial did not distinguish a damaged piece from a missing file");
}

void abort_full_queue()
{
    Trial t;
    t.attach(0);
    t.host.gate(true);
    for (unsigned i = 0; i < 201; ++i) t.read(0);
    require(t.denied == 1 && t.host.snapshot().queued == 200, "metadata queue overflow");
    t.disk->abort(false);
    t.disk->abort(true);
    t.io.run();
    auto const row = t.host.snapshot().seeds[0];
    require(!row.outstanding && row.reads == 201 && row.denied == 201 && !t.sent && t.denied == 201,
            "shutdown stranded a reply or allowed a send");
    require(!row.bad_hash && !row.missing, "pressure or abort counted as a payload fault");
}

void detached_before_reply()
{
    Trial t;
    t.attach(0);
    t.host.gate(true);
    bool delivered = false;
    t.disk->async_read(t.owners[0], {piece, 0, block}, [&](auto buffer, auto const& error) {
        auto const at_reply = t.host.snapshot().seeds[0];
        require(!buffer && error && !at_reply.removed && at_reply.outstanding == 1,
                "removal passed the cancellation callback");
        delivered = true;
    }, upload);
    t.owners[0].reset();
    require(!t.host.snapshot().seeds[0].removed, "removal passed an undelivered read");
    bool refused = false;
    try {
        t.host.authorize(0, t.root.path, *t.latest);
    } catch (std::logic_error const&) { refused = true; }
    require(refused, "new generation overtook a late reply");
    t.next();
    require(delivered && t.host.snapshot().seeds[0].removed,
            "late read survived detachment");
    t.attach(0);
    t.host.gate(false);
    t.read(0);
    t.next();
    require(t.sent == 1 && !t.host.snapshot().seeds[0].denied, "old reply survived reattachment");
}

void detached_during_reply()
{
    Trial t;
    t.attach(0);
    bool delivered = false;
    t.disk->async_read(t.owners[0], {piece, 0, block}, [&](auto buffer, auto const& error) {
        require(buffer && !error, "verified block missing");
        t.owners[0].reset();
        buffer.reset();
        auto const at_reply = t.host.snapshot().seeds[0];
        require(!at_reply.removed && at_reply.outstanding == 1,
                "removal passed the success callback");
        delivered = true;
    }, upload);
    t.next();
    auto const drained = t.host.snapshot();
    require(delivered && drained.seeds[0].removed && !drained.buffers,
            "delivery retained its buffer");
}

void replaced_file()
{
    Trial t;
    t.attach(0);
    auto const path = t.root.path / "seed0";
    auto const original = t.root.path / "moved";
    fs::rename(path, original);
    fs::copy_file(original, path);
    t.read(0);
    t.next();
    auto const row = t.host.snapshot().seeds[0];
    require(!row.ready && !row.verified && row.denied == 1 && t.denied == 1 && !t.sent,
            "matching bytes granted access to another inode");
    require(!row.bad_hash && !row.missing, "changed identity counted as a payload fault");
}

void read_only()
{
    Trial t;
    t.attach(0, false);
    t.read(0);
    t.attach(1);
    auto& storage = t.owners[1];
    bool refused = false;
    std::string data(block, '!');
    require(!t.disk->async_write(storage, {piece, 0, block}, data.data(), {}, [&](auto const& error) {
        refused = bool(error);
    }), "write left an observer waiting");
    t.next();
    require(refused && t.denied == 1, "write or empty proof accepted");
    t.disk->async_move_storage(storage, (t.root.path / "other").string(), {}, [](auto status,
        auto const&, auto const& error) {
        require(status == lt::status_t::fatal_disk_error && error, "move authorized");
    });
    t.disk->async_rename_file(storage, lt::file_index_t{0}, "other", [](auto const&, auto,
        auto const& error) { require(bool(error), "rename authorized"); });
    t.disk->async_delete_files(storage, lt::session_handle::delete_files, [](auto const& error) {
        require(bool(error), "delete authorized");
    });
    t.disk->async_set_file_priority(storage, {}, [](auto const& error, auto priorities) {
        require(error && priorities.empty(), "priority change authorized");
    });
    for (int i = 0; i < 4; ++i) t.next();
    t.read(1, -1);
    t.read(1, block + 1);
    bool copied = false;
    t.disk->async_read(storage, {piece, 0, block}, [&](auto buffer, auto const& error) {
        copied = !buffer && error;
    });
    require(copied && t.denied == 3 && !t.host.snapshot().peak_files,
            "invalid range or non-peer request reached storage");
    t.read(1);
    t.next();
    require(t.sent == 1, "refused write changed the file");
}
}

int main()
try {
    bounded_dispatch();
    remove_while_gated();
    corruption_and_removal();
    abort_full_queue();
    detached_during_reply();
    detached_before_reply();
    replaced_file();
    read_only();
    return 0;
} catch (std::filesystem::filesystem_error const&) {
    std::cerr << "fixture access failed\n";
    return 1;
} catch (std::exception const& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
