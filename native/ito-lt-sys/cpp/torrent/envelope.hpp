// Direct callers of the C ABI may bypass the Rust gate. Verify the host's
// envelope before constructing torrent_info or accepting a peer's info.
#pragma once

#include <libtorrent/bdecode.hpp>
#include <algorithm>
#include <vector>

namespace ito::native::torrent {

// Keep the original byte order. Only duplicate keys are ambiguous.
// Depth is bounded by bdecode. Siblings share its sequential cursor.
inline bool unambiguous(lt::bdecode_node const& node)
{
    if (node.type() == lt::bdecode_node::int_t) {
        // int_value also returns zero for overflow.
        if (node.int_value() != 0) return true;
        auto const raw = node.data_section();
        auto const first = raw[1] == '-' ? 2 : 1;
        return raw.size() > first + 1
            && std::all_of(raw.begin() + first, raw.end() - 1, [](char c) { return c == '0'; });
    }
    if (node.type() == lt::bdecode_node::dict_t) {
        std::vector<lt::string_view> keys;
        keys.reserve(node.dict_size());
        for (int i = 0; i < node.dict_size(); ++i) {
            auto const item = node.dict_at_node(i);
            if (!unambiguous(item.second)) return false;
            keys.push_back(item.first.string_value());
        }
        if (!std::is_sorted(keys.begin(), keys.end())) std::sort(keys.begin(), keys.end());
        return std::adjacent_find(keys.begin(), keys.end()) == keys.end();
    }
    if (node.type() == lt::bdecode_node::list_t) {
        for (int i = 0; i < node.list_size(); ++i)
            if (!unambiguous(node.list_at(i))) return false;
    }
    return true;
}

// The native library interprets malformed private values as public.
// A present field requires canonical integer zero to allow discovery.
inline bool site_only(lt::bdecode_node const& info)
{
    auto const privacy = info.dict_find("private");
    if (!privacy) return false;
    auto const raw = privacy.data_section();
    return raw.size() != 3 || raw[0] != 'i' || raw[1] != '0' || raw[2] != 'e';
}

// The pinned parser treats length/files as v1, but permits missing
// piece hashes in v2 dictionaries. Do not load such a partial hybrid.
inline bool complete_formats(lt::bdecode_node const& info)
{
    auto const version = info.dict_find_int_value("meta version", -1);
    auto const tree = info.dict_find("file tree");
    if (!tree) return !info.dict_find("meta version") || version == 1;
    if (version != 2 || tree.type() != lt::bdecode_node::dict_t || !tree.dict_size()) return false;

    auto const files = info.dict_find("files");
    auto const length = info.dict_find("length");
    if (files && (length || files.type() != lt::bdecode_node::list_t || !files.list_size())) return false;
    if (length && length.type() != lt::bdecode_node::int_t) return false;
    auto const pieces = info.dict_find("pieces");
    if (files || length) return pieces && pieces.type() == lt::bdecode_node::string_t;
    return !pieces;
}

inline bool clean_envelope(lt::bdecode_node const& root)
{
    if (root.type() != lt::bdecode_node::dict_t || !unambiguous(root)) return false;
    auto const count = root.dict_size();
    if (count != 1 && count != 2) return false;
    if (root.dict_at(0).first != "info") return false;
    if (count == 1) return true;
    auto const layers = root.dict_find_dict("piece layers");
    if (!layers) return false;
    // v1 would otherwise ignore any value under this key.
    for (int i = 0; i < layers.dict_size(); ++i) {
        auto const item = layers.dict_at(i);
        if (item.first.size() != 32 || item.second.type() != lt::bdecode_node::string_t
            || !item.second.string_length() || item.second.string_length() % 32 != 0)
            return false;
    }
    return true;
}
}
