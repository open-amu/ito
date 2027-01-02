// Preserve native numbering when a link has been sanitized to an
// ordinary empty file. Only the original entry can disambiguate it.
#pragma once

#include "ito_lt.h"
#include "envelope.hpp"
#include <libtorrent/file_storage.hpp>
#include <vector>

namespace ito::native::torrent {
template<class Page>
bool pages(size_t count, Page visit)
{
    for (size_t first = 0; first < count; first += ITO_LT_FILE_PAGE)
        if (!visit(first, std::min(first + ITO_LT_FILE_PAGE, count))) return false;
    return true;
}

// One observation may span many pages. Its length and every page
// must agree with the requested selection or preference.
template<class Expected, class Position>
bool matches_pages(Expected const& expected, Position actual, size_t count)
{
    return expected.size() == count && pages(count, [&](size_t first, size_t end) {
        return std::equal(expected.begin() + first, expected.begin() + end, actual + first);
    });
}

class Members {
    std::vector<bool> hidden_;
    bool private_ = true;

    static bool link(lt::bdecode_node const& entry)
    {
        return entry.dict_find_string_value("attr").find('l') != lt::string_view::npos;
    }

    bool tree(lt::bdecode_node const& node, lt::file_storage const& files, int& index)
    {
        if (node.type() != lt::bdecode_node::dict_t) return false;
        for (int i = 0; i < node.dict_size(); ++i) {
            auto const entry = node.dict_at(i);
            if (!entry.first.empty()) {
                if (!tree(entry.second, files, index)) return false;
                continue;
            }
            while (index < files.num_files() && files.pad_file_at(lt::file_index_t{index})) ++index;
            if (index >= files.num_files() || entry.second.type() != lt::bdecode_node::dict_t)
                return false;
            if (link(entry.second)) hidden_[index] = true;
            ++index;
        }
        return true;
    }

public:
    bool inspect(lt::bdecode_node const& info, lt::file_storage const& files)
    {
        private_ = site_only(info);
        hidden_.assign(files.num_files(), false);
        // A hybrid's v1 empty entries can differ in both number and
        // position. The installed slots always come from its v2 tree.
        if (auto const root = info.dict_find_dict("file tree")) {
            int index = 0;
            if (!tree(root, files, index)) return false;
        } else if (auto const entries = info.dict_find_list("files")) {
            if (entries.list_size() != files.num_files()) return false;
            for (int i = 0; i < entries.list_size(); ++i)
                hidden_[i] = link(entries.list_at(i));
        }
        for (auto slot : files.file_range()) {
            int const index = static_cast<int>(slot);
            if (files.file_flags(slot) & lt::file_storage::flag_symlink) hidden_[index] = true;
            if (hidden_[index] && files.file_size(slot) != 0) return false;
            if (files.pad_file_at(slot)) hidden_[index] = true;
        }
        return true;
    }
    size_t size() const { return hidden_.size(); }
    bool site() const { return private_; }
    bool selectable() const
    {
        return std::find(hidden_.begin(), hidden_.end(), false) != hidden_.end();
    }
    bool hidden(lt::file_index_t slot) const { return hidden_.at(static_cast<int>(slot)); }
};
}
