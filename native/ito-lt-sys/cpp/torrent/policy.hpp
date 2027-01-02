// The only metainfo that crosses into libtorrent is the immutable info
// dictionary and its piece layers. No outer URL, peer or resume key survives.
#pragma once

#include "ito_lt.h"
#include "download_only.hpp"
#include "envelope.hpp"
#include "members.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/aux_/merkle_tree.hpp>
#include <libtorrent/bdecode.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/torrent_info.hpp>
#include <memory>
#include <set>
#include <vector>

namespace ito::native::torrent {

inline bool safe_layout(lt::torrent_info const& metadata)
{
    auto const& files = metadata.files();
    if (!metadata.is_valid() || files.num_files() < 1
        || metadata.piece_length() <= 0 || metadata.piece_length() > ITO_LT_MAX_PIECE
        || (metadata.info_hashes().has_v2() && (metadata.piece_length() < ITO_LT_BLOCK
            || (metadata.piece_length() & (metadata.piece_length() - 1)) != 0))
        || metadata.num_pieces() < 1
        || metadata.num_pieces() > ITO_LT_MAX_PIECES || metadata.is_i2p()
        || !metadata.trackers().empty() || !metadata.web_seeds().empty() || !metadata.nodes().empty())
        return false;
    // A nonempty layout may consist entirely of hidden entries.
    // Its identity can be inspected, but no such session may load.
    return files.total_size() > 0;
}

inline std::shared_ptr<lt::torrent_info> parse_metainfo(uint8_t const* data, uint32_t length, Members& members)
{
    lt::load_torrent_limits limits;
    limits.max_decode_tokens = ITO_LT_MAX_TOKENS;
    limits.max_buffer_size = ITO_LT_MAX_META;
    limits.max_pieces = ITO_LT_MAX_PIECES;
    lt::error_code error;
    lt::span<char const> bytes{reinterpret_cast<char const*>(data), static_cast<int>(length)};
    auto const root = lt::bdecode(bytes, error, nullptr, limits.max_decode_depth,
                                  limits.max_decode_tokens);
    if (error || root.data_section().size() != bytes.size() || !clean_envelope(root)) return {};
    auto const info = root.dict_find_dict("info");
    if (!info || !complete_formats(info)) return {};

    // Use the original slice. Identity and piece layers must remain byte-exact.
    std::shared_ptr<lt::torrent_info> metadata;
    try {
        metadata = std::make_shared<lt::torrent_info>(bytes, limits, lt::from_span);
    } catch (lt::system_error const&) {
        return {};
    }
    if (!safe_layout(*metadata) || !members.inspect(info, metadata->files())) return {};
    return metadata;
}

inline bool has_required_piece_layers(lt::torrent_info const& metadata)
{
    if (!metadata.info_hashes().has_v2()) return true;
    auto const& files = metadata.files();
    std::set<lt::sha256_hash> checked;
    for (auto slot : files.file_range()) {
        if (files.pad_file_at(slot) || !files.file_size(slot)) continue;
        if (!files.root_ptr(slot)) return false;
        if (files.file_size(slot) <= metadata.piece_length()) continue;
        // The parser checked shape. Apply the same file-root check as
        // initialize_merkle_trees even if there will never be a session.
        auto const layer = metadata.piece_layer(slot);
        if (layer.empty()) return false;
        if (!checked.insert(files.root(slot)).second) continue;
        lt::aux::merkle_tree tree(files.file_num_blocks(slot), files.blocks_per_piece(),
                                  files.root_ptr(slot));
        if (!tree.load_piece_layer(layer)) return false;
    }
    return true;
}

inline std::shared_ptr<lt::torrent_info> parse(uint8_t const* data, uint32_t length, Members* output = nullptr)
{
    Members members;
    auto& slots = output ? *output : members;
    auto metadata = parse_metainfo(data, length, slots);
    if (!metadata || !slots.selectable() || !has_required_piece_layers(*metadata)) return {};
    return metadata;
}

// Only exact topics may enter the upstream parser. In particular, reject
// peers, trackers and priority ranges before they can allocate anything.
inline lt::info_hash_t topics(uint8_t const* data, uint32_t length)
{
    lt::string_view const uri{reinterpret_cast<char const*>(data), length};
    if (uri.substr(0, 8) != "magnet:?") return {};
    auto rest = uri.substr(8);
    bool v1 = false;
    bool v2 = false;
    for (;;) {
        auto const end = rest.find('&');
        auto field = rest.substr(0, end);
        if (!v1 && field.size() == 52 && field.substr(0, 12) == "xt=urn:btih:") {
            v1 = true;
            field.remove_prefix(12);
        } else if (!v2 && field.size() == 80 && field.substr(0, 16) == "xt=urn:btmh:1220") {
            v2 = true;
            field.remove_prefix(16);
        } else return {};
        if (field.find_first_not_of("0123456789abcdefABCDEF") != lt::string_view::npos)
            return {};
        if (end == lt::string_view::npos) break;
        rest.remove_prefix(end + 1);
    }
    lt::error_code error;
    auto const hashes = lt::parse_magnet_uri(uri, error).info_hashes;
    if (error || hashes.has_v1() != v1 || hashes.has_v2() != v2) return {};
    return hashes;
}

inline bool matches(lt::torrent_info const& metadata, lt::info_hash_t const& expected, Members& members)
{
    // Hybrid metadata may supply an additional hash. It cannot replace
    // even one requested topic with another (including truncated v2).
    auto const actual = metadata.info_hashes();
    if ((expected.has_v1() && expected.v1 != actual.v1)
        || (expected.has_v2() && expected.v2 != actual.v2) || !safe_layout(metadata))
        return false;
    lt::load_torrent_limits limits;
    limits.max_decode_tokens = ITO_LT_MAX_TOKENS;
    auto const bytes = metadata.info_section();
    if (bytes.empty() || bytes.size() > ITO_LT_MAX_META) return false;
    lt::error_code error;
    auto const info = lt::bdecode(bytes, error, nullptr, limits.max_decode_depth,
                                  limits.max_decode_tokens);
    return !error && info.type() == lt::bdecode_node::dict_t
        && info.data_section().size() == bytes.size() && unambiguous(info)
        && complete_formats(info) && members.inspect(info, metadata.files()) && members.selectable();
}

inline lt::add_torrent_params admission(std::shared_ptr<lt::torrent_info> metadata)
{
    namespace flag = lt::torrent_flags;
    lt::add_torrent_params params;
    params.ti = std::move(metadata);
    // Register before add_torrent. The upload_mode flag only blocks downloads.
    params.extensions.emplace_back([](lt::torrent_handle const&, lt::client_data_t) {
        return std::make_shared<DownloadOnly>();
    });
    // ManagedDisk ignores this required placeholder. On Unix a relative
    // path makes libtorrent call getcwd during admission, which can fail
    // after the grant when no file descriptor is available.
#ifdef _WIN32
    params.save_path = ".";
#else
    params.save_path = "/";
#endif
    params.flags = flag::duplicate_is_error | flag::apply_ip_filter | flag::upload_mode
        | flag::default_dont_download | flag::disable_pex | flag::disable_dht | flag::disable_lsd
        | flag::override_trackers | flag::override_web_seeds;
    if (params.ti) params.file_priorities.assign(params.ti->num_files(), lt::dont_download);
    return params;
}
}
