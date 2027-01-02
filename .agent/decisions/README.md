# Decisions

One page per choice or rejected option, so that nobody has to try it twice. Each page says what was
decided, why, and what would justify opening it again.

| Page | In one line |
|---|---|
| [task-management](task-management.md) | One accepted edit, ordered admission, root identity and verified transport continuity |
| [file-reopen](file-reopen.md) | Measure renewed identity and fresh pins separately before changing member custody |
| [linux-replays](linux-replays.md) | Give each core replay its own runner and overlap independent native suites within a mount |
| [exit-needs-independent-proof](exit-needs-independent-proof.md) | Only a qualified process-lifetime lock can replace the independent process survey for an in-process writer |
| [recorded-completion](recorded-completion.md) | Record the last seal for the effective choice and carry it only across a valid handoff |
| [export-and-delete](export-and-delete.md) | Issue a rename once and delete only reviewed allocations after release |
| [mobile-storage](mobile-storage.md) | Start at private app parents, retain volume checks and withhold exit proof |
| [language-bindings](language-bindings.md) | Generate direct calls with an optional adapter and no second host |
| [requested-recheck](requested-recheck.md) | A receipt requests fresh evidence for the current selection without changing download intent |
| [replacing-missing-files](replacing-missing-files.md) | Preserve physical custody until a missing member has a fresh durable identity |
| [recovery-reviews](recovery-reviews.md) | A managed caller may return reviewed facts only with independent verification |
| [full-recheck-after-restart](full-recheck-after-restart.md) | Every restart hashes all candidate pieces again |
| [host-feedback](host-feedback.md) | Explain failed calls and network exclusions without changing grants or retrying work |
| [managed-keys](managed-keys.md) | Publish a profile write version only after a confirmed insertion |
| [system-dns](system-dns.md) | Query absolute names off the announcement path, keep pending lookups out of site failover |
| [host-task-id](host-task-id.md) | One scoped application key and immutable receipt for an addition with a pending first choice |
| [import-limits](import-limits.md) | Page or queue large inputs while preserving independent verification of delivered bytes |
| [metainfo-with-claim](metainfo-with-claim.md) | Admit routing-free metainfo with the files and bind future writers to the recorded content |
| [retire-changed-paths](retire-changed-paths.md) | Changed names can deny a seal without keeping a joined writer alive |
| [saved-files](saved-files.md) | Keep private support files and pinned visible names under one root and one claim |
| [torrent-names](torrent-names.md) | Bind portable names to native slots and retain only the title on release |
| [list-updates](list-updates.md) | One managed list position through paging, pruning and transient observations |
| [managed-waits](managed-waits.md) | One deadline per admission, renewable custody only on verified delivery |
| [no-direct-reads](no-direct-reads.md) | Use the writer's verified read slot, then a pinned group after retirement |
| [reads-through-own-handles](reads-through-own-handles.md) | All driver I/O goes through file handles that Ito verified |
| [playback-decision-reuse](playback-decision-reuse.md) | One successful authorization is reused while the store is unchanged |
| [playback-target](playback-target.md) | The 10% p95 target stays, 16 KiB pieces are only recorded |
| [no-seed-deadline-shortcut](no-seed-deadline-shortcut.md) | A cheaper read request for complete torrents brought too little |
| [one-disk-worker](one-disk-worker.md) | One serial disk worker, no extra hash thread |
| [batched-writeback](batched-writeback.md) | macOS starts writeback at a 128 MiB span, Windows flushes in the background every 8 MiB per file |
| [output-space](output-space.md) | A full output volume can leave partial bytes. Keep the original writer for sync and retirement |
| [drain-wakeups](drain-wakeups.md) | A returned file workspace wakes live retirements that contended for it |
| [session-queue](session-queue.md) | Retire one eligible writer per waiting task and protect playback through handoff |
| [hosts-wait](hosts-wait.md) | Hosts wait on a hint instead of calling `pump` in a loop |
| [shared-discovery](shared-discovery.md) | Share one table per family and retire topic grants independently |
| [wire-topic](wire-topic.md) | Match the first handshake without changing stored content identity |
| [managed-listening](managed-listening.md) | Keep a stable block through withdrawal and release only after the real driver joins |
| [listener-replacement](listener-replacement.md) | A final observed closure permits one endpoint choice on the same writer |
| [outbound-ipv6](outbound-ipv6.md) | Direct IPv6 without a listener cannot grant inbound traffic or widen a previous send |
| [network-budget-shares](network-budget-shares.md) | Version the divisor for running sessions and keep aggregate activation checks |
| [managed-uploads](managed-uploads.md) | Persist an application goal independently of a writer grant and retain the first proven stop |
| [read-only-seeding](read-only-seeding.md) | Keep completed-task handoff off after an inconclusive download comparison |
| [session-slots](session-slots.md) | Separate read-only capacity from download admission and writer proof |
| [session-connections](session-connections.md) | Default to 100 connections per desktop task and 500 total. Cap each task at 200 independently of disk pressure |
| [throughput-claims](throughput-claims.md) | No public throughput claim before the judged comparison |
| [private-tracker-switch](private-tracker-switch.md) | Keep one site per private writer through verified withdrawal and a fresh grant |
| [tracker-renewal](tracker-renewal.md) | A disconnected replacement route can request fresh candidates after the station minimum and a local floor |
| [platform-tls-and-proxy](platform-tls-and-proxy.md) | Trackers run in Rust with system certificates, libtorrent has no TLS |
| [volume-levels](volume-levels.md) | Volumes are classified by probing, weaker guarantees are reported |
| [windows-scope](windows-scope.md) | Windows 11 x64 first, equal guarantees, no platform trait |

Template: a title, then **Decision**, **Why**, **Rejected**, **Open again when**. At most 40 lines.
