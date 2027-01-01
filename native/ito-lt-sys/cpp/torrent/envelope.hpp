// Direct callers of the C ABI may bypass the Rust gate. Verify the host's
// envelope before constructing torrent_info or accepting a peer's info.
#pragma once

#include <libtorrent/bdecode.hpp>

namespace ito::native::torrent {

// bdecode has bounded the depth. Walk siblings in order on the same node
// so libtorrent's list_at and dict_at cursors advance in linear time.
inline bool canonical_integers(lt::bdecode_node const& node)
{
    if (node.type() == lt::bdecode_node::int_t) {
        auto const raw = node.data_section();
        // has_soft_error only checks positive leading zeros. int_value
        // maps magnitude overflow to zero, whose sole spelling is i0e.
        if (raw[1] == '-' && raw[2] == '0') return false;
        return node.int_value() != 0 || (raw.size() == 3 && raw[1] == '0');
    }
    if (node.type() == lt::bdecode_node::dict_t) {
        for (int i = 0; i < node.dict_size(); ++i)
            if (!canonical_integers(node.dict_at(i).second)) return false;
    } else if (node.type() == lt::bdecode_node::list_t) {
        for (int i = 0; i < node.list_size(); ++i)
            if (!canonical_integers(node.list_at(i))) return false;
    }
    return true;
}

inline bool canonical(lt::bdecode_node const& root)
{
    // A successful bdecode alone permits duplicate keys, unsorted dictionaries
    // and leading zeros. Do not let two readers select different metadata.
    char diagnostic[64]{};
    return !root.has_soft_error(diagnostic) && canonical_integers(root);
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

inline bool clean_info(lt::bdecode_node const& info)
{
    if (!info || info.type() != lt::bdecode_node::dict_t) return false;
    for (auto key : {"announce", "announce-list", "nodes", "url-list", "httpseeds", "magnet-uri"})
        if (info.dict_find(key)) return false;
    if (auto const privacy = info.dict_find("private")) {
        // dict_find_int_value treats a malformed field as public.
        auto const raw = privacy.data_section();
        if (raw.size() != 3 || raw[0] != 'i' || (raw[1] != '0' && raw[1] != '1')
            || raw[2] != 'e') return false;
    }
    return complete_formats(info);
}

inline bool clean_envelope(lt::bdecode_node const& root)
{
    if (root.type() != lt::bdecode_node::dict_t || !canonical(root)) return false;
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
