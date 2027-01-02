// A raw ABI caller must not bypass the Rust gate or claim the owner by
// presenting an ambiguous envelope. Reject before adding any torrent.
#pragma once

#include "../length.hpp"
#include "fixture.hpp"
#include "../../../cpp/torrent/policy.hpp"
#include <algorithm>
#include <array>
#include <cstddef>

namespace contract::torrent {

static_assert(sizeof(ito_lt_metainfo) == 64 && offsetof(ito_lt_metainfo, v1) == 8
              && offsetof(ito_lt_metainfo, v2) == 28
              && offsetof(ito_lt_metainfo, has_required_piece_layers) == 60);

inline void offline_comparison_rejects_bad_counts_before_hashing()
{
    auto const raw = metadata();
    auto const* hash = reinterpret_cast<uint8_t const*>(raw.data() + raw.size() - 22);
    uint8_t payload[] = {'a', 'b', 'c'};
    ito_lt_piece_hashes expected{};
    verify(ito_lt_torrent_verify_piece(&expected, payload, 3) == ITO_LT_INVALID,
           "accepted no digest");
    std::copy_n(hash, 20, expected.v1);
    expected.has_v1 = 1;
    verify(ito_lt_torrent_verify_piece(nullptr, payload, 3) == ITO_LT_INVALID
           && ito_lt_torrent_verify_piece(&expected, nullptr, 3) == ITO_LT_INVALID
           && ito_lt_torrent_verify_piece(&expected, expected.v1, 3) == ITO_LT_INVALID
           && ito_lt_torrent_verify_piece(&expected, payload, 0) == ITO_LT_INVALID
           && ito_lt_torrent_verify_piece(&expected, payload, ITO_LT_MAX_PIECE + 1) == ITO_LT_INVALID
           && ito_lt_torrent_verify_piece(&expected, payload, 3) == ITO_LT_OK,
           "invalid offline piece input");
    payload[2] = 'd';
    verify(ito_lt_torrent_verify_piece(&expected, payload, 3) == ITO_LT_PIECE_RECHECK_REQUIRED,
           "accepted changed file");
    expected.payload = 4;
    expected.width = ITO_LT_BLOCK;
    verify(ito_lt_torrent_verify_piece(&expected, payload, 3) == ITO_LT_INVALID,
           "v2 overread treated as damage");
    expected.payload = 3;
    expected.width = 2;
    verify(ito_lt_torrent_verify_piece(&expected, payload, 3) == ITO_LT_INVALID,
           "v2 tree smaller than the piece");
}

inline void metainfo_requires_bounded_disjoint_storage()
{
    auto const raw = metadata();
    auto const* data = reinterpret_cast<uint8_t const*>(raw.data());
    auto const length = contract::abi_length(raw.size());
    ito_lt_metainfo result{};
    result.piece_length = 42;
    ito_lt_metainfo_file record{{9, 2, 3}, {7}};
    for (auto capacity : {0u, ITO_LT_MAX_TOKENS + 1u, UINT32_MAX})
        verify(ito_lt_torrent_inspect_metainfo(data, length, &result, &record, capacity) == ITO_LT_INVALID,
               "invalid metainfo capacity accepted");
    for (auto size : {0u, length - 1u, ITO_LT_MAX_META + 1u})
        verify(ito_lt_torrent_inspect_metainfo(data, size, &result, &record, 1) == ITO_LT_INVALID,
               "invalid metainfo length accepted");
    alignas(std::max_align_t) std::array<uint8_t, 128> input{};
    verify(length <= input.size(), "metainfo fixture too long");
    std::copy(raw.begin(), raw.end(), input.begin());
    auto const original = input;
    auto* header = reinterpret_cast<ito_lt_metainfo*>(input.data());
    auto* slot = reinterpret_cast<ito_lt_metainfo_file*>(input.data());
    verify(ito_lt_torrent_inspect_metainfo(input.data(), length, header, &record, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect_metainfo(input.data(), length, &result, slot, 1) == ITO_LT_INVALID
           && input == original, "metainfo overwritten by its own output");
    verify(ito_lt_torrent_inspect_metainfo(nullptr, length, &result, &record, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect_metainfo(data, length, nullptr, &record, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect_metainfo(data, length, &result, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect_metainfo(data, length, reinterpret_cast<ito_lt_metainfo*>(&record),
                                               &record, 1) == ITO_LT_INVALID
           && result.piece_length == 42 && record.file.bytes == 9
           && record.file.padding == 2 && record.file.enabled == 3 && record.root[0] == 7,
           "invalid metainfo outputs changed");
    verify(ito_lt_torrent_inspect_metainfo(data, length, &result, &record, 1) == ITO_LT_OK
           && result.piece_length == ITO_LT_BLOCK && result.file_count == 1
           && result.has_required_piece_layers == 1 && record.file.bytes == 3
           && !record.file.padding && !record.file.enabled && !record.root[0],
           "missing offline layout");
}

inline void inspect_hidden_entries_without_granting_registration(uint64_t session)
{
    ito_lt_metainfo result{};
    ito_lt_metainfo_file files[2]{};
    auto const read = [&](std::string const& raw, uint32_t capacity) {
        return ito_lt_torrent_inspect_metainfo(reinterpret_cast<uint8_t const*>(raw.data()),
                                               contract::abi_length(raw.size()), &result, files, capacity);
    };
    auto const torrent = [](std::string const& entries) {
        return "d4:infod5:filesl" + entries
            + "e4:name1:x12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    };
    std::string const payload = "d6:lengthi3e4:pathl1:aee";
    std::string const padding = "d4:attr1:p6:lengthi3e4:pathl1:bee";
    auto const valid = torrent(payload + padding);
    verify(read(valid, 1) == ITO_LT_INVALID && !result.file_count && !files[0].file.bytes
           && read(valid, 2) == ITO_LT_OK && result.file_count == 2
           && !files[0].file.padding && files[1].file.padding, "layout copied only in part");

    verify(read(torrent(padding), 2) == ITO_LT_OK && result.file_count == 1
           && files[0].file.padding && files[0].file.bytes == 3 && !files[0].file.enabled
           && load(session, torrent(padding)) == ITO_LT_INVALID,
           "a padding-only layout must keep its identity without enabling a transfer");
    for (auto const& extra : {"d4:attr1:p6:lengthi0e4:pathl1:bee",
                              "d4:attr1:l6:lengthi0e4:pathl1:be12:symlink pathl1:aee"}) {
        verify(read(torrent(payload + extra), 2) == ITO_LT_OK && files[1].file.padding
            && !files[1].file.bytes && !files[1].file.enabled, "hidden file became a payload");
    }
    auto const incomplete = std::string("d4:infod9:file treed1:yd0:d6:lengthi32768e11:pieces root32:")
        + std::string(32, 'r') + "eee12:meta versioni2e4:name1:x12:piece lengthi16384eee";
    verify(read(incomplete, 2) == ITO_LT_OK && result.file_count == 1 && files[0].file.bytes == 32768
           && result.has_required_piece_layers == 0 && load(session, incomplete) == ITO_LT_INVALID,
           "v2 metainfo identity and offline admission confused");
}

inline void only_clean_envelopes_are_admitted(uint64_t session)
{
    auto const clean = metadata();
    auto const body = clean.substr(1, clean.size() - 2);
    for (auto const& field : {"8:announce16:http://127.0.0.1", "13:announce-listllee",
                              "7:comment0:", "9:httpseedsle", "4:infode"})
        verify(load(session, std::string("d") + field + body + "e") == ITO_LT_INVALID,
               "untrusted outer field before info");
    for (auto const& field : {"10:magnet-uri0:", "5:nodesle", "8:url-list16:http://127.0.0.1",
                              "12:piece layersle", "12:piece layersd1:k1:ve",
                              "12:piece layersde12:piece layersde", "1:z0:"})
        verify(load(session, "d" + body + field + "e") == ITO_LT_INVALID,
               "untrusted outer field after info");
    for (auto const& field : {"7:privatei1e7:privatei0e", "7:privatei2e8:url-list0:7:privatei0e",
                              "07:privatei1e1:z0:7:privatei0e"}) {
        auto raw = clean;
        raw.insert(raw.size() - 2, field);
        verify(load(session, raw) == ITO_LT_INVALID, "ambiguous or source-bearing info");
    }
    // Unknown extensions must obey the same integer grammar as layout fields.
    for (auto const& number : {"9223372036854775808",
                               "-9223372036854775808", "18446744073709551616"}) {
        auto raw = clean;
        raw.insert(raw.size() - 2, std::string("1:zld1:vi") + number + "eee");
        verify(load(session, raw) == ITO_LT_INVALID, "noncanonical extension integer");
    }
    for (auto const& field : {"7:privatei2e", "7:privatei-0e", "7:private1:1", "07:private01:0",
                              "7:privatei01e", "7:privatei00e", "7:privatele"}) {
        auto raw = clean;
        raw.insert(raw.size() - 2, std::string(field) + "8:url-list0:");
        ito::native::torrent::Members members;
        auto parsed = ito::native::torrent::parse(
            reinterpret_cast<uint8_t const*>(raw.data()), contract::abi_length(raw.size()), &members);
        verify(parsed && members.site() && parsed->web_seeds().empty(), "non-public field lost");
    }
    auto raw = clean;
    // Both signed magnitude boundaries are valid. Opaque strings can contain
    // bytes resembling an invalid integer without acquiring its semantics.
    raw.insert(raw.size() - 2, "7:privatei1e1:zl4:i-0ei0ei9223372036854775807e"
                               "d1:vi-9223372036854775807eee");
    auto const parsed = ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(raw.data()), contract::abi_length(raw.size()));
    verify(parsed && parsed->priv() && parsed->trackers().empty() && parsed->web_seeds().empty()
           && parsed->nodes().empty(), "private source or identity changed");
    auto const info = parsed->info_section();
    verify(std::string(info.data(), static_cast<std::size_t>(info.size())) == raw.substr(7, raw.size() - 8),
           "identity bytes changed");
}
}
