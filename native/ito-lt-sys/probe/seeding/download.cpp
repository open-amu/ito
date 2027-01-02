// The first deadline is already active on every writer before any payload
// is released. Later seeks skip even partially written pieces.
#include "download_file.hpp"
#include <algorithm>
#include <ctime>
#ifdef __APPLE__
#include <mach/mach_time.h>
#endif

namespace seeding::transfer {
constexpr uint64_t second = 1'000'000'000;

// Match CPython 3.11 time.monotonic_ns(). Darwin CLOCK_MONOTONIC
// includes suspended time and has a different epoch.
uint64_t now()
{
#ifdef __APPLE__
    mach_timebase_info_data_t unit{};
    check(mach_timebase_info(&unit) == KERN_SUCCESS && unit.denom, "no clock conversion");
    auto const ticks = mach_absolute_time();
    return ticks / unit.denom * unit.numer + ticks % unit.denom * unit.numer / unit.denom;
#else
    timespec t{};
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "no monotonic clock");
    return uint64_t(t.tv_sec) * second + uint64_t(t.tv_nsec);
#endif
}

// One picker and managed disk worker per writer. The host rotates over
// all eight exchanges, with a single scratch buffer and one read per task.
class Writer {
    uint64_t owner_ = 0;
    File file_;
    unsigned read_ = 0;
    uint64_t issued_ = 0;

    bool inspect(ito_lt_snapshot& view)
    {
        ito_lt_file file{};
        auto const status = ito_lt_torrent_inspect(owner_, &view, &file, 1);
        if (status == ITO_LT_BUSY) return false;
        check(status == ITO_LT_OK && !view.loss_epoch && !view.needs_recheck && !view.paused
              && view.file_count == 1 && view.piece_length == width && file.bytes == length
              && !file.padding, "invalid download state");
        return true;
    }

    void request(Download& row)
    {
        constexpr unsigned targets[] = {0, 55, 29, 46};
        auto p = targets[read_];
        for (unsigned n = 0; !file_.untouched(p); ++n) {
            check(n < pieces, "no cold seek left");
            p = (p + 1) % pieces;
        }
        uint32_t have = 1;
        check(ito_lt_torrent_have(owner_, p, &have) == ITO_LT_OK && !have,
              "playback target already available");
        row.pieces[read_] = p;
        issued_ = now();
        check(ito_lt_torrent_request_read(owner_, read_ + 1, p, 0, 0, 0) == ITO_LT_OK,
              "cannot request playback");
    }

    void playback(Download& row, uint64_t start, uint8_t* bytes)
    {
        constexpr unsigned seconds[] = {0, 1, 3, 5};
        if (!issued_) {
            if (now() - start >= seconds[read_] * second) request(row);
            return;
        }
        uint32_t size = 0;
        auto const status = ito_lt_torrent_poll_read(owner_, read_ + 1, bytes, width, &size);
        if (status == ITO_LT_BUSY) return;
        check(status == ITO_LT_OK && size == width, "missing download playback");
        file_.verify(row.pieces[read_], bytes);
        row.wait_ns[read_] = now() - (read_ ? issued_ : start);
        issued_ = 0;
        ++read_;
    }

public:
    ~Writer() { if (owner_) ito_lt_torrent_close(owner_); }

    void prepare(std::filesystem::path const& root, unsigned index, uint16_t port,
                 uint8_t* bytes, Download& row)
    {
        file_.create(root, index);
        auto const uri = magnet(index, bytes);
        check(ito_lt_torrent_open_swarm(256, &port, 1, rate, rate, 1, &owner_) == ITO_LT_OK,
              "cannot open writer");
        check(ito_lt_torrent_load_magnet(owner_, reinterpret_cast<uint8_t const*>(uri.data()),
                                        uint32_t(uri.size())) == ITO_LT_OK, "cannot admit download");
        auto const deadline = now() + 15 * second;
        bool sent = false;
        for (;;) {
            check(now() < deadline, "download setup timed out");
            if (!file_.serve(owner_, bytes)) file_.await_write(owner_);
            ito_lt_snapshot view{};
            if (!inspect(view) || !view.idle) continue;
            check(view.checked && !view.payload_bytes && !view.transferring, "early download");
            if (sent) {
                check(view.priorities == 2, "selection not confirmed");
                break;
            }
            constexpr uint8_t yes = 1;
            check(ito_lt_torrent_select(owner_, &yes, 1) == ITO_LT_OK, "selection refused");
            sent = true;
        }
        request(row);
        check(ito_lt_torrent_start(owner_) == ITO_LT_OK, "cannot start download");
        ito_lt_swarm peer{};
        check(ito_lt_torrent_swarm(owner_, &peer) == ITO_LT_OK && peer.plaintext_peers == 1
              && !peer.incoming_peers && !peer.encrypted_peers && !peer.upload_enabled
              && peer.download_limit == rate && peer.upload_limit == rate && !peer.accepted_bytes,
              "unverified download transport");
    }

    void await_write() const { file_.await_write(owner_); }

    bool advance(Download& row, uint64_t start, uint8_t* bytes)
    {
        bool const busy = file_.serve(owner_, bytes);
        if (row.end_ns) return busy;
        ito_lt_snapshot view{};
        check(inspect(view) && view.checked && view.transferring && view.priorities == 2
              && view.payload_bytes <= length, "lost download grant");
        if (read_ < row.pieces.size()) playback(row, start, bytes);
        if (!file_.complete() || !view.idle || read_ < row.pieces.size()) return busy;
        ito_lt_swarm peer{};
        check(ito_lt_torrent_swarm(owner_, &peer) == ITO_LT_OK && !peer.uploaded_bytes
              && !peer.upload_enabled && !peer.upload_fault, "unverified download meter");
        if (peer.accepted_bytes == length) {
            check(view.payload_bytes == length, "unexpected wire total");
            row.bytes = peer.accepted_bytes;
            row.end_ns = now();
        }
        return busy;
    }

    void finish(uint8_t* bytes)
    {
        check(ito_lt_torrent_close(owner_) == ITO_LT_OK, "cannot close download");
        owner_ = 0;
        file_.finish(bytes);
    }
};
}

namespace seeding {
Downloads download(std::filesystem::path const& root, uint16_t port, std::function<uint64_t()> start)
{
    using namespace transfer;
    // Isolation uses no writers. Only paired trials require the fixed workload.
    check(ITO_LT_MAX_SESSIONS == 8, "paired seed-session requires exactly eight download slots");
    check(std::filesystem::is_directory(root) && std::filesystem::is_empty(root) && port,
          "invalid download directory or port");
    Downloads rows;
    std::array<Writer, ITO_LT_MAX_SESSIONS> writers;
    std::vector<uint8_t> buffer(ITO_LT_MAX_TRANSFER);
    for (unsigned i = 0; i < writers.size(); ++i)
        writers[i].prepare(root, i, port, buffer.data(), rows.tasks[i]);
    auto const before = now();
    rows.start_ns = start();
    check(before <= rows.start_ns && rows.start_ns <= now(), "different start clocks");
    unsigned cursor = 0;
    for (;;) {
        check(now() < rows.start_ns + 60 * second, "download timed out");
        bool busy = false;
        unsigned finished = 0;
        for (unsigned i = 0; i < writers.size(); ++i) {
            busy |= writers[i].advance(rows.tasks[i], rows.start_ns, buffer.data());
            if (rows.tasks[i].end_ns) ++finished;
        }
        if (finished == writers.size()) break;
        if (!busy) writers[cursor++ % writers.size()].await_write();
    }
    for (auto const& task : rows.tasks) rows.end_ns = std::max(rows.end_ns, task.end_ns);
    // All downloads are accepted by the native picker before the extra
    // independent whole-file audit, so its cost cannot bias later writers.
    for (auto& writer : writers) writer.finish(buffer.data());
    return rows;
}
}
