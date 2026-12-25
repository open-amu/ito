// A raw ABI caller must not bypass the Rust gate or claim the owner by
// presenting an ambiguous envelope. Reject before adding any torrent.
#pragma once

#include "../length.hpp"
#include "fixture.hpp"
#include "../../../cpp/torrent/policy.hpp"

namespace contract::torrent {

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
    for (auto const& field : {"7:privatei1e7:privatei0e", "7:privatei2e", "7:privatei-0e",
                              "7:private1:1", "7:privatei01e", "8:url-list0:"}) {
        auto raw = clean;
        raw.insert(raw.size() - 2, field);
        verify(load(session, raw) == ITO_LT_INVALID, "ambiguous or source-bearing info");
    }
    // Unknown extensions must obey the same integer grammar as layout fields.
    for (auto const& number : {"-0", "-01", "01", "9223372036854775808",
                               "-9223372036854775808", "18446744073709551616"}) {
        auto raw = clean;
        raw.insert(raw.size() - 2, std::string("1:zld1:vi") + number + "eee");
        verify(load(session, raw) == ITO_LT_INVALID, "noncanonical extension integer");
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
