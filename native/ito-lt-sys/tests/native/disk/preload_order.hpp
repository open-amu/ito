// A held flush places cancellation before or after the real worker copies
// a slice. Neither the network nor the host needs a clock to order them.
#pragma once

#include "preload.hpp"
#include "../../../cpp/torrent/preload.hpp"

namespace contract::disk {
inline void the_upload_gate_outlives_the_owner_but_its_grant_does_not()
{
    std::shared_ptr<ito::native::disk::Upload> gate;
    std::weak_ptr<ito::native::disk::JobBudget const> state;
    {
        ito::native::ManagedDisk host;
        gate = host.upload_gate();
        state = host.budget();
        verify(gate.get() == &host.upload() && !gate.owner_before(state) && !state.owner_before(gate),
               "gate did not share the managed state");
        verify(gate->enable(grant()), "initial grant failed");
    }
    verify(!state.expired() && !gate->status().enabled, "destruction lost the gate or kept a grant");
    gate.reset();
    verify(state.expired(), "the last gate retained the session");
}

inline void cancellation_or_a_second_connection_before_demand_forces_a_new_fill()
{
    for (bool second : {false, true}) {
        Fixture f;
        auto& gate = f.host.upload();
        ito::native::torrent::Preload plugin(f.host.upload_gate());
        lt::peer_connection_handle const peer{std::weak_ptr<lt::peer_connection>{}};
        verify(!plugin.new_connection(peer) && !f.host.statistics().jobs && gate.enable(grant()),
               "unauthorized peer armed a preview");
        auto observer = plugin.new_connection(peer);
        verify(observer && !observer->on_request({last, 5, 4}) && f.host.idle(),
               "an unvalidated request reached disk");
        auto const token = hint(f);
        f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
        f.disk->async_release_files(f.storage, [] {});
        auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
        // The preview has published its verified slot. Its completion is
        // still queued, so cancellation can retire only that reservation.
        if (second) verify(bool(plugin.new_connection(peer)), "second peer ignored");
        else gate.cancel_preview(token);
        int calls = 0;
        auto const read = [&] {
            f.disk->async_read(f.storage, {last, 5, 4}, [&](auto buffer, auto error) {
                verify(buffer && !error && std::string(buffer.data(), buffer.size()) == "nine",
                       "invalid demand bytes");
                ++calls;
            }, lt::disk_interface::force_copy);
        };
        read();
        verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "flush failed");
        auto const fresh = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
        f.next();
        f.next();
        verify(!calls && gate.status().pending == 1, "early handoff or double release");
        auto const* reply = reinterpret_cast<uint8_t const*>("last-nine");
        verify(f.host.complete(fresh, 1, reply, 9) == ITO_LT_OK, "demand failed");
        f.next();
        read();
        f.next();
        auto const stats = f.host.statistics();
        verify(f.host.idle() && calls == 2 && stats.jobs == 3 && stats.upload_bytes == 18
               && stats.upload_hits == 1 && stats.upload_misses == 1
               && gate.status().suspect < 0, "old completion discarded the new fill");
    }
}

inline void a_private_copy_survives_hint_cancellation_but_never_revocation()
{
    for (bool revoke : {false, true}) {
        Fixture f;
        auto& gate = f.host.upload();
        verify(!f.host.statistics().jobs && gate.enable(grant()), "fresh grant");
        auto const token = hint(f);
        f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
        int calls = 0;
        f.disk->async_read(f.storage, {last, 5, 4}, [&](auto buffer, auto error) {
            if (revoke) verify(!buffer && error, "revoked buffer escaped");
            else verify(buffer && !error && std::string(buffer.data(), buffer.size()) == "nine",
                        "hint cancellation rejected a copied demand");
            ++calls;
        }, lt::disk_interface::force_copy);
        // Upload FIFO followed by a flush proves the copy has completed,
        // while the network has yet to handle either upload callback.
        f.disk->async_release_files(f.storage, [] {});
        auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
        verify(!calls && gate.status().pending == 2, "lost the posted upload");
        if (revoke) verify(gate.revoke() && !gate.enable(grant()), "grant was not fenced");
        else gate.cancel_preview(token);
        f.next();
        f.next();
        verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "flush failed");
        f.next();
        auto const stats = f.host.statistics();
        verify(f.host.idle() && calls == 1 && stats.jobs == 3 && stats.upload_bytes == 9
               && stats.upload_hits == 1 && !stats.upload_misses && gate.status().suspect < 0,
               "unexpected demand outcome");
    }
}

inline void a_retired_read_cannot_fault_or_cancel_a_new_grant()
{
    Fixture f;
    auto& gate = f.host.upload();
    verify(!f.host.statistics().jobs && gate.enable(grant()), "fresh grant");
    auto const stale = hint(f).lock();
    auto const ticket = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
    verify(stale && gate.revoke() && f.host.complete(ticket, 0, nullptr, 0) == ITO_LT_OK,
           "stale read not retired");
    f.next();
    verify(f.host.idle() && gate.status().suspect < 0 && gate.enable(grant())
           && !hint(f).expired(), "retired wait marked media damage");
    gate.cancel_preview(stale);
    f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
    f.next();
    verify(f.host.idle() && gate.status().enabled && hint(f).expired()
           && f.host.statistics().upload_bytes == 18, "stale cancellation crossed grants");
}
}
