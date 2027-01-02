// A truncated caller buffer, a hidden link, or an invalid last flag
// must not accidentally enable a valid prefix on the live picker.
#pragma once

#include "fixture.hpp"
#include <algorithm>
#include <chrono>
#include <thread>
#include <vector>

namespace contract::torrent {
inline void only_a_complete_mask_can_change_the_picker()
{
    constexpr uint32_t count = 8195;
    std::string raw = "d4:infod5:filesl";
    for (uint32_t i = 0; i < count; ++i) {
        if (i == ITO_LT_FILE_PAGE) {
            raw += "d4:attr1:l6:lengthi0e4:pathl1:le12:symlink pathl1:0ee";
            continue;
        }
        if (i == ITO_LT_FILE_PAGE - 1) {
            raw += "d4:attr1:p6:lengthi0e4:pathl1:pee";
            continue;
        }
        auto const name = std::to_string(i);
        raw += "d6:lengthi1e4:pathl" + std::to_string(name.size()) + ":" + name + "ee";
    }
    raw += "e4:name1:x12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    auto const* bytes = reinterpret_cast<uint8_t const*>(raw.data());
    ito_lt_metainfo info{};
    verify(ito_lt_torrent_inspect_metainfo(bytes, contract::abi_length(raw.size()), &info,
               nullptr, 0) == ITO_LT_OK && info.file_count == count, "wrong slot count");
    auto const session = open_session(64);
    verify(load(session, raw) == ITO_LT_OK, "multi-page load");
    ito_lt_snapshot snapshot{};
    verify(ito_lt_torrent_inspect(session, &snapshot, nullptr, 0) == ITO_LT_OK
        && snapshot.file_count == count && !snapshot.priorities, "count granted authority");
    std::vector<ito_lt_file> files(count, ito_lt_file{9, 3, 5});
    verify(ito_lt_torrent_inspect(session, &snapshot, files.data(), count - 1) == ITO_LT_INVALID
        && files.front().bytes == 9 && files[count - 2].bytes == 9, "published a partial layout");
    auto scratch = transfer();
    auto wait = [&](uint32_t proof) {
        auto const end = std::chrono::steady_clock::now() + std::chrono::seconds(5);
        do {
            ito_lt_request job{};
            verify(ito_lt_torrent_poll(session, &job, scratch.data(),
                contract::abi_length(scratch.size())) == ITO_LT_OK, "disk poll");
            if (job.ticket)
                verify(job.kind == ITO_LT_FLUSH && ito_lt_torrent_complete(
                    session, job.ticket, 1, nullptr, 0) == ITO_LT_OK, "unexpected data access");
            verify(ito_lt_torrent_inspect(session, &snapshot, files.data(), count) == ITO_LT_OK
                && snapshot.file_count == count, "wrong live count");
            if (snapshot.checked && snapshot.idle && snapshot.priorities == proof) return;
            std::this_thread::yield();
        } while (std::chrono::steady_clock::now() < end);
        verify(false, "missing priority readback");
    };
    wait(0);
    std::vector<uint8_t> enabled(count, 1);
    for (auto index : {ITO_LT_FILE_PAGE - 1, int(ITO_LT_FILE_PAGE)}) {
        verify(files[index].padding && !files[index].bytes
            && ito_lt_torrent_select(session, enabled.data(), count) == ITO_LT_INVALID,
            "hidden entry became selectable");
        enabled[index] = 0;
    }
    enabled.back() = 2;
    verify(ito_lt_torrent_select(session, enabled.data(), count) == ITO_LT_INVALID,
        "invalid tail priority accepted");
    wait(0);
    verify(std::none_of(files.begin(), files.end(), [](auto file) { return file.enabled; }),
        "rejected selection enabled a prefix");
    enabled.back() = 1;
    verify(ito_lt_torrent_select(session, enabled.data(), count) == ITO_LT_OK, "all pages refused");
    wait(2);
    for (uint32_t i = 0; i < count; ++i)
        verify(files[i].enabled == enabled[i], "incomplete priority readback");
    uint32_t matches = 2;
    verify(ito_lt_torrent_prefer_files(session, enabled.data(), count) == ITO_LT_OK
        && ito_lt_torrent_inspect_preferences(session, enabled.data(), count, &matches)
               == ITO_LT_OK && matches == 1, "unable to read all preference pages");
    // This file shares a piece with every other selected file. Piece
    // priority alone cannot prove that the last page was installed.
    enabled.back() = 0;
    verify(ito_lt_torrent_inspect_preferences(session, enabled.data(), count, &matches)
               == ITO_LT_OK && matches == 0, "ignored a tail preference mismatch");
    verify(ito_lt_torrent_close(session) == ITO_LT_OK, "multi-page close");
    verify(ito_lt_torrent_inspect(session, &snapshot, nullptr, 0) == ITO_LT_STALE,
        "closed session leaked a count");
}
}
