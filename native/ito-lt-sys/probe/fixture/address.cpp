// Install the generated prefixes on a socket-free session. Return actual
// decisions only after the session has read back the entire filter.
#include "../../cpp/session/offline.hpp"
#include <iostream>
#include <stdexcept>
#include <string>

namespace {
lt::address address()
{
    std::string token;
    if (!(std::cin >> token)) throw std::runtime_error("missing address");
    return lt::make_address(token);
}

// ip_filter consumes inclusive endpoints. Refuse a malformed prefix instead
// of silently broadening it while filling the host bits.
template <typename Address>
Address last(Address const& first, unsigned length)
{
    auto bytes = first.to_bytes();
    auto const width = bytes.size() * 8;
    if (length > width) throw std::runtime_error("invalid prefix");
    for (unsigned bit = length; bit < width; ++bit) {
        auto const mask = static_cast<unsigned char>(0x80u >> (bit % 8));
        auto& octet = bytes[bit / 8];
        if (octet & mask) throw std::runtime_error("unaligned prefix");
        octet |= mask;
    }
    return Address(bytes);
}

lt::ip_filter read_rules()
{
    lt::ip_filter rules;
    unsigned count = 0;
    if (!(std::cin >> count) || !count) throw std::runtime_error("missing table");
    for (unsigned i = 0; i < count; ++i) {
        auto const first = address();
        unsigned length = 0;
        bool global = false;
        if (!(std::cin >> length >> global)) throw std::runtime_error("incomplete rule");
        lt::address const end = first.is_v4()
            ? lt::address(last(first.to_v4(), length))
            : lt::address(last(first.to_v6(), length));
        rules.add_rule(first, end, global ? 0 : lt::ip_filter::blocked);
    }
    return rules;
}
}

int main()
try {
    auto const rules = read_rules();
    lt::session session(ito::native::offline_settings(64));
    session.set_ip_filter(rules);
    auto const observed = session.get_ip_filter();
    if (session.is_listening() || !session.get_torrents().empty()) return 2;

    unsigned queries = 0;
    if (!(std::cin >> queries) || !queries) return 2;
    std::string result;
    for (unsigned i = 0; i < queries; ++i)
        result.push_back(observed.access(address()) ? '0' : '1');
    if (!(std::cin >> std::ws).eof()) return 2;
    std::cout << result << std::endl;
    return 0;
}
catch (std::exception const&) {
    std::cerr << "invalid address fixture or failed session readback\n";
    return 2;
}
