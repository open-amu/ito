// A reservation must displace the oldest piece before the worker allocates
// its fill buffer. Weak references let us check retention without payload I/O.
#pragma once

#include "upload.hpp"
#include "layout.hpp"

namespace contract::disk {
inline void upload_reservations_obey_the_byte_limit_before_allocating_payloads()
{
    using Upload = ito::native::disk::Upload;
    constexpr int mib = 1 << 20;
    constexpr std::pair<int, int> limits[] = {{mib, 16}, {2 * mib, 8}, {4 * mib, 4}, {8 * mib, 4}, {128 * mib, 4}};
    for (auto const& [width, slots] : limits) {
        auto files = sized(width, slots + 1);
        lt::create_torrent torrent(files, width, lt::create_torrent::v1_only);
        auto const hash = lt::hasher("slot", 4).final();
        for (int i = 0; i <= slots; ++i) torrent.set_hash(lt::piece_index_t{i}, hash);
        auto metadata = std::make_shared<lt::torrent_info>(torrent.generate_buf(), lt::from_span);
        Upload gate;
        verify(!gate.enable({}) && !gate.status().enabled && !gate.acquire(first),
               "missing geometry granted upload access");
        verify(gate.enable({metadata, std::vector<bool>(slots + 1, true)}), "grant failed");
        auto reserve = [&](int index) {
            lt::piece_index_t const piece{index};
            auto const permission = gate.acquire(piece);
            verify(bool(permission), "missing upload permit");
            char byte = '?';
            auto entry = gate.lookup(permission, {piece, 0, 1}, &byte);
            verify(byte == '?', "empty reservation supplied a byte");
            gate.release();
            verify(entry && entry->index == piece && entry->verified.empty()
                   && gate.current(entry) && !gate.status().pending, "wrong reservation");
            return entry;
        };
        std::vector<std::weak_ptr<Upload::Piece>> resident;
        for (int i = 0; i < slots; ++i) resident.emplace_back(reserve(i));
        for (auto const& entry : resident)
            verify(gate.current(entry.lock()), "piece evicted below the byte budget");

        auto oldest = resident[1].lock();
        verify(reserve(0) == resident[0].lock(), "touch replaced a resident slot");
        resident.emplace_back(reserve(slots));
        verify(!gate.current(oldest), "evicted reservation stayed current");
        oldest.reset();
        verify(resident[1].expired(), "eviction retained the obsolete piece");
        for (int i = 0; i <= slots; ++i)
            if (i != 1) verify(gate.current(resident[i].lock()), "wrong slot evicted");
        verify(gate.revoke(), "revocation did not close the grant");
        for (auto const& entry : resident)
            verify(entry.expired(), "revocation retained an upload reservation");
    }
}
}
