# Decisions

One page per choice or rejected option, so that nobody has to try it twice. Each page says what was
decided, why, and what would justify opening it again.

| Page | In one line |
|---|---|
| [exit-needs-independent-proof](exit-needs-independent-proof.md) | A free lock, a missing process or driver never proves that a writer is gone. One process-lifetime lock is the planned exception |
| [full-recheck-after-restart](full-recheck-after-restart.md) | Every restart hashes all candidate pieces again |
| [metainfo-with-claim](metainfo-with-claim.md) | Admit routing-free metainfo with the files and bind future writers to the recorded content |
| [no-direct-reads](no-direct-reads.md) | Playback data comes from libtorrent's read alert only |
| [reads-through-own-handles](reads-through-own-handles.md) | All driver I/O goes through file handles that Ito verified |
| [playback-decision-reuse](playback-decision-reuse.md) | One successful authorization is reused while the store is unchanged |
| [playback-target](playback-target.md) | The 10% p95 target stays, 16 KiB pieces are only recorded |
| [no-seed-deadline-shortcut](no-seed-deadline-shortcut.md) | A cheaper read request for complete torrents brought too little |
| [one-disk-worker](one-disk-worker.md) | One serial disk worker, no extra hash thread |
| [batched-writeback](batched-writeback.md) | macOS starts writeback at a 128 MiB span, Windows flushes in the background every 8 MiB per file |
| [hosts-wait](hosts-wait.md) | Hosts wait on a hint instead of calling `pump` in a loop |
| [network-budget-shares](network-budget-shares.md) | Commit a fixed session divisor with each policy and keep aggregate admission checks |
| [throughput-claims](throughput-claims.md) | No public throughput claim before the judged comparison |
| [platform-tls-and-proxy](platform-tls-and-proxy.md) | Trackers run in Rust with system certificates, libtorrent has no TLS |
| [volume-levels](volume-levels.md) | Volumes are classified by probing, weaker guarantees are reported |
| [windows-scope](windows-scope.md) | Windows 11 x64 first, equal guarantees, no platform trait |

Template: a title, then **Decision**, **Why**, **Rejected**, **Open again when**. At most 40 lines.
