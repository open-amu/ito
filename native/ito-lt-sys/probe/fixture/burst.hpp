// Independent encrypted listeners share read-only source bytes. Each
// advertises a disjoint pair of pieces so every connection must contribute.
#pragma once

#include "receiver.hpp"
#include "source.hpp"
#include "../throughput/sample.hpp"

#include <libtorrent/magnet_uri.hpp>
#include <array>
#include <filesystem>
#include <iostream>
#include <memory>
#include <string>
#include <vector>

namespace probe {
inline int burst(std::filesystem::path const& directory)
{
    constexpr int sources = 8;
    constexpr int width = 4 * throughput::mib;
    constexpr int per_source = 2;
    static_assert(sources * width * per_source == throughput::length);
    auto const data = directory / "burst";
    if (!std::filesystem::create_directory(data)) throw std::runtime_error("expected fresh seeds");
    std::filesystem::current_path(data);
    auto const sample = throughput::generate(width);

    auto config = isolated(Role::seed, true);
    using sp = lt::settings_pack;
    config.settings.set_bool(sp::enable_ip_notifier, false);
    config.settings.set_int(sp::upload_rate_limit, 0);
    config.settings.set_int(sp::allowed_fast_set_size, 0);
    config.settings.set_int(sp::alert_mask, lt::alert_category::error | lt::alert_category::status);

    std::array<std::unique_ptr<lt::session>, sources> sessions;
    std::array<lt::torrent_handle, sources> handles;
    for (int i = 0; i < sources; ++i) {
        sessions[i] = std::make_unique<lt::session>(config);
        std::vector<lt::piece_index_t> offered;
        for (int j = 0; j < per_source; ++j) offered.emplace_back(i * per_source + j);
        auto const info = std::make_shared<lt::torrent_info>(*sample);
        handles[i] = load_seed(*sessions[i], data, info, offered);
        auto const port = ready_port(*sessions[i], handles[i], offered);
        std::cout << (i ? " " : "") << port;
    }
    lt::add_torrent_params identity;
    identity.info_hashes = sample->info_hashes();
    std::cout << '\n' << lt::make_magnet_uri(identity) << std::endl;

    std::string command;
    while (std::getline(std::cin, command)) {
        if (command != "uploaded") throw std::invalid_argument("unexpected burst command");
        for (int i = 0; i < sources; ++i) {
            auto const status = handles[i].status();
            if (status.errc || status.total_payload_download)
                throw std::runtime_error("unexpected source transfer");
            std::cout << (i ? " " : "") << status.total_payload_upload;
        }
        std::cout << std::endl;
    }
    return std::cin.eof() ? 0 : 1;
}
}
