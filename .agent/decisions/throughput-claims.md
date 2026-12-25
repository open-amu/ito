# No throughput claim before the judged comparison

**Decision.** Do not state that Ito reaches a certain share of libtorrent's speed. The target is 95% of the bare
driver on a local network. It is judged only by the reference session of `./tools/check.sh baseline`.

**Why.** All numbers so far are short diagnostics. Several of them ran into rate caps or into differences between the
start phases of the two arms. The judged session writes hundreds of gigabytes to the disk (its calibration alone
wrote 231 GB), so it runs only when a statement is needed.

**Allowed.** Quoting a diagnostic together with its limits, as the evidence pages do.

**Open again when** a release or a user-facing document needs the statement.

Numbers so far: [download-and-writeback](../evidence/download-and-writeback.md), [seeding](../evidence/seeding.md).
