// A fresh, isolated owner verifies only the supervisor's segment. Nothing
// on disk supplies the expected hashes or carries read authority across runs.
#include "../disk/files.hpp"
#include "../disk/recheck.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <array>
#include <charconv>
#include <iostream>
#include <stdexcept>
#include <string>
#include <string_view>

namespace {
constexpr int count = 2048;
constexpr int width = lt::default_block_size;
constexpr int period = 251;
using Bytes = std::array<char, width>;
static_assert(width == 16384);

void require(bool condition, char const* message)
{
    if (!condition) throw std::runtime_error(message);
}

std::string line(std::size_t limit)
{
    std::string input(limit + 1, '\0');
    std::cin.getline(input.data(), static_cast<std::streamsize>(input.size()));
    require(std::cin.good(), "incomplete or oversized input");
    input.resize(static_cast<std::size_t>(std::cin.gcount() - 1));
    return input;
}

struct Segment {
    probe::Pins pins{};
    probe::Pieces requested{count, false};
};

std::uint64_t number(std::string_view& field)
{
    auto const end = field.find(' ');
    require(end > 0 && end <= 20, "invalid decimal width");
    std::uint64_t result{};
    auto const value = std::from_chars(field.data(), field.data() + end, result);
    require(value.ec == std::errc{} && value.ptr == field.data() + end, "invalid identity");
    field.remove_prefix(end + 1);
    return result;
}

Segment parse(std::string_view input)
{
    Segment segment;
    for (auto& pin : segment.pins) {
        pin.device = number(input);
        pin.inode = number(input);
#ifdef _WIN32
        pin.high = number(input);
#endif
    }
    require(input.size() == count, "wrong segment width");
    for (int index = 0; index < count; ++index) {
        require(input[index] == '0' || input[index] == '1', "non-binary piece flag");
        if (input[index] == '1') segment.requested.set_bit(lt::piece_index_t{index});
    }
    return segment;
}

// The fixture is independent of the worker's input. Cache repeated digests
// so a short segment does not hash the entire synthetic torrent at startup.
lt::torrent_info trusted_fixture()
{
    lt::file_storage files;
    files.add_file("payload.bin", count * width);
    lt::create_torrent torrent(files, width, lt::create_torrent::v1_only);
    std::array<lt::sha1_hash, period> hashes{};
    Bytes bytes;
    for (int i = 0; i < period; ++i) {
        bytes.fill(static_cast<char>(i + 1));
        hashes[i] = lt::hasher(bytes).final();
    }
    for (int i = 0; i < count; ++i)
        torrent.set_hash(lt::piece_index_t{i}, hashes[i % period]);
    auto const encoded = torrent.generate_buf();
    return lt::torrent_info(encoded, lt::from_span);
}

void repair(probe::disk::Files& files, lt::torrent_info const& trusted, lt::piece_index_t piece)
{
    std::cout << "NEED " << static_cast<int>(piece) << std::endl;
    auto const hex = line(2 * width);
    require(hex.size() == 2 * width, "incomplete repair");
    Bytes data;
    auto first = hex.data();
    for (char& byte : data) {
        unsigned value{};
        auto const decoded = std::from_chars(first, first + 2, value, 16);
        require(decoded.ec == std::errc{} && decoded.ptr == first + 2, "invalid repair");
        byte = static_cast<char>(value);
        first += 2;
    }
    require(probe::disk::matches_piece(trusted, piece, data), "repair failed verification");
    auto const written = files.write(trusted.files(), {piece, 0, width}, data.data());
    require(written.payload == width && !written.boundary, "unexpected write routing");
}

int run(int argc, char* argv[], bool& ready)
{
    require(argc == 2, "expected a private directory");
    auto const segment = parse(line(sizeof(probe::Pins) / sizeof(std::uint64_t) * 21 + count));
    auto const trusted = trusted_fixture();
    probe::disk::Files files(argv[1], lt::file_index_t{0}, segment.pins);
    auto const verified = files.recheck(trusted, segment.requested);
    int delivered = 0;
    int repairs = 0;
    for (auto const piece : trusted.files().piece_range()) {
        if (!segment.requested[piece]) {
            require(!verified[piece], "unexpected possession outside segment");
            continue;
        }
        if (!verified[piece]) {
            repair(files, trusted, piece);
            ++repairs;
        }
        Bytes delivered_bytes;
        files.read(trusted.files(), {piece, 0, width}, delivered_bytes.data());
        Bytes expected;
        expected.fill(static_cast<char>(static_cast<int>(piece) % period + 1));
        require(delivered_bytes == expected, "unexpected readback");
        ++delivered;
    }
    require(files.flush() && files.pins() == segment.pins, "flush or identity failure");
    ready = true;
    std::cout << "READY " << delivered << ' ' << repairs << std::endl;
    require(line(5) == "CLOSE", "missing close request");
    require(files.close(), "close failed");
    std::cout << "CLOSED" << std::endl;
    return 0;
}
}

int main(int argc, char* argv[])
{
    bool ready = false;
    try {
        return run(argc, argv, ready);
    } catch (std::exception const& error) {
        std::cerr << "segment worker: " << error.what() << '\n';
#ifdef _WIN32
        // After READY only a supervisor kill may produce exit code 1.
        if (ready) return 2;
#endif
        return 1;
    }
}
