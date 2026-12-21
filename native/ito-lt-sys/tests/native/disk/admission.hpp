// Neither unverified resume state nor path-based libtorrent operations
// can open the data path. Each fresh attachment has exactly one owner.
#pragma once

#include "fixture.hpp"

namespace contract::disk {
inline void a_session_cannot_acquire_two_storage_owners()
{
    Fixture f;
    bool denied = false;
    try {
        auto second = f.params.disk_io_constructor(f.network, f.params.settings, f.counters);
        second->abort(true);
    } catch (std::logic_error const&) {
        denied = true;
    }
    verify(denied && !f.host.failed(), "duplicate worker admitted");
    auto other = f.attach(padded());
    verify(f.host.failed() && lt::storage_index_t(other) != lt::storage_index_t(f.storage),
           "second attachment aliases first");
    other.reset();
    verify(!f.host.detached(), "second holder revoked first");
}

inline void only_fresh_unlinked_storage_can_enter_the_checked_phase()
{
    for (int evidence = 0; evidence < 6; ++evidence) {
        Fixture f(padded(), false);
        lt::add_torrent_params resume;
        lt::aux::vector<std::string, lt::file_index_t> links;
        switch (evidence) {
        case 0: resume.have_pieces.resize(2, true); break;
        case 1: resume.verified_pieces.resize(2, true); break;
        case 2: resume.flags |= lt::torrent_flags::seed_mode; break;
        case 3: resume.flags |= lt::torrent_flags::no_verify_files; break;
        case 4: resume.unfinished_pieces[first].resize(2, true); break;
        case 5: links.assign(3, "borrowed"); break;
        }
        f.disk->async_check_files(f.storage, &resume, std::move(links), [](auto status, auto const& error) {
            verify(error && status == lt::status_t::fatal_disk_error, "trusted external coverage");
        });
        f.next();
        verify(!f.host.checked() && f.host.failed(), "rejected evidence opened storage");
    }
    Fixture f(padded(), false);
    f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {}, [](auto const& error) {
        verify(bool(error), "unchecked write accepted");
    });
    f.next();
    f.retired();
}

inline void priorities_must_describe_every_slot_and_exclude_padding()
{
    for (int example = 0; example < 5; ++example) {
        Fixture f;
        using Slots = lt::aux::vector<lt::download_priority_t, lt::file_index_t>;
        Slots values(3, lt::dont_download);
        switch (example) {
        case 0: break;
        case 1: values[lt::file_index_t{0}] = lt::default_priority; break;
        case 2: values[lt::file_index_t{1}] = lt::default_priority; break;
        case 3: values[lt::file_index_t{2}] = lt::top_priority; break;
        case 4: values.resize(2); break;
        }
        bool const denied = example >= 2;
        f.disk->async_set_file_priority(f.storage, values, [&](auto const& error, auto effective) {
            verify(bool(error) == denied, "wrong priority admission");
            verify(effective == (denied ? Slots(3, lt::dont_download) : values),
                   "incorrect priority vector");
        });
        f.next();
        verify(f.host.failed() == denied, "priority failure lost");
    }
}

inline void a_reset_authorizes_exactly_one_empty_picker()
{
    Fixture f;
    verify(f.host.checked() && f.host.reset() && !f.host.checked() && !f.host.reset(),
           "reset grant was reused");
    f.disk->async_check_files(f.storage, nullptr, {}, [](auto status, auto const& error) {
        verify(!error && status == lt::status_t::no_error, "explicit reset rejected");
    });
    f.next();
    verify(f.host.checked(), "empty picker did not finish");
    f.disk->async_check_files(f.storage, nullptr, {}, [](auto status, auto const& error) {
        verify(error && status == lt::status_t::fatal_disk_error, "unsolicited reset accepted");
    });
    f.next();
    verify(f.host.failed(), "ungranted reset not observable");

    Fixture other;
    lt::add_torrent_params resume;
    verify(other.host.reset(), "empty request not accepted");
    other.disk->async_check_files(other.storage, &resume, {}, [](auto status, auto const& error) {
        verify(error && status == lt::status_t::fatal_disk_error, "resume data entered reset");
    });
    other.next();
    verify(other.host.failed(), "unexpected reset data not observable");
}

inline void path_mutations_are_denied_without_consulting_the_host()
{
    Fixture f;
    f.disk->async_move_storage(f.storage, "unused", lt::move_flags_t::always_replace_files,
        [](auto status, auto const&, auto const& error) {
            verify(error && status == lt::status_t::fatal_disk_error, "path move succeeded");
        });
    f.disk->async_rename_file(f.storage, lt::file_index_t{}, "unused",
        [](auto const&, auto, auto const& error) { verify(bool(error), "rename succeeded"); });
    f.disk->async_delete_files(f.storage, {},
        [](auto const& error) { verify(bool(error), "delete succeeded"); });
    f.next();
    f.next();
    f.next();
    verify(f.disk->get_status(f.storage).empty(), "disk cached a native file");
    f.empty();
}
}
