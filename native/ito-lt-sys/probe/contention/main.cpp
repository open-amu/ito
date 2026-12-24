// Exercise the managed upload queue without opening any socket or payload
// file. Rotate the ordinary cases on each pass to avoid fixed order effects.
#include "ito_lt.h"
#include "hits.hpp"
#include "sample.hpp"
#include "verify.hpp"
#include <libtorrent/version.hpp>
#include <algorithm>
#include <charconv>
#include <iomanip>
#include <iterator>
#include <string_view>

namespace {
int rounds(std::string_view input, int minimum, int maximum)
{
    int count = 0;
    auto const end = input.data() + input.size();
    auto const parsed = std::from_chars(input.data(), end, count);
    if (parsed.ec != std::errc{} || parsed.ptr != end || count < minimum || count > maximum)
        throw std::invalid_argument("invalid iteration count");
    return count;
}

void measure(int repeat, int pressure)
{
    using namespace contention;
    std::cout << "blocks_per_piece,piece_bytes,play_pieces,case,iteration,enqueue_us,"
                 "wait_after_enqueue_us,first_callback_us,last_callback_us,play_io,"
                 "upload_io,upload_io_before_play,upload_callbacks_before_play\n"
              << std::fixed << std::setprecision(3);
    constexpr int cases = std::size(ordinary);
    for (int size : {block, 1 << 20, 4 << 20}) {
        Payload const data(size);
        for (int pieces : {1, 2}) {
            for (int i = -1; i < repeat; ++i) {
                for (int j = 0; j < cases; ++j)
                    Sample(data, ordinary[(j + i + 1) % cases], pieces).run(i);
                if (pressure && i < pressure) {
                    for (auto scenario : stress) Sample(data, scenario, pieces).run(i);
                }
            }
            std::cout.flush();
            verify(bool(std::cout), "failed to write samples");
        }
    }
}
}

int main(int argc, char** argv)
try {
    if (ito_lt_abi_version() != ITO_LT_ABI_VERSION)
        throw std::runtime_error("native ABI version mismatch");
    if (ito_lt_library_version() != LIBTORRENT_VERSION_NUM)
        throw std::runtime_error("libtorrent version mismatch");
    if (argc == 2 && std::string_view(argv[1]) == "hits") {
        contention::measure_hits();
        return 0;
    }
    if (argc == 3 && std::string_view(argv[1]) == "verify") {
        contention::verify_pieces(rounds(argv[2], 1, 10000));
        return 0;
    }
    if (argc > 3) throw std::invalid_argument("expected [rounds [pressure rounds]]");
    int const repeat = argc > 1 ? rounds(argv[1], 1, 10000) : 100;
    int const pressure = argc > 2 ? rounds(argv[2], 0, repeat) : std::min(5, repeat);
    measure(repeat, pressure);
    return 0;
} catch (std::exception const& error) {
    std::cerr << "contention: " << error.what() << '\n';
    return 1;
}
