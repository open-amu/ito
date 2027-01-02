# A voluntary check follows the current choice

**Decision.** Accept one scoped command and receipt. Preserve the desired
state. Coalesce calls until the request ends. Even a second pause cancels
one, as do removal and a change of intent or files. Retire the old writer
before taking new evidence. Use the [direct worker](no-direct-reads.md)
for complete inherited groups. Revoke completion on damage. Allow
[replacement](replacing-missing-files.md) only while the new execution
is unsent and the original claim and owner remain authorized.

A completed direct worker retires under the same rule whether the coordinator
sweeps it or the next admission finds it first. Its operation can fail under an
old grant. Check the successor independently. Never transfer a grant or accept
a prior hash from that refusal. A panic or terminal store failure still blocks
admission. A reader on a continuing writer still sees its previous error once.
See the [renewal regression](../evidence/direct-recheck.md#renewal-between-sweep-and-admission).

For a partial selection, require a fresh paused picker and a full scan.
The first generation can have this obligation without an earlier meter.
A lost creation still requires proof. Never turn an unsuccessful pin into
a priority acknowledgement. Preserve the request through retirement and
check the same choice after handoff. Only the matching dispatch may seal
the scan. Persist the original receipt and final sequence across pruning.

**Why.** A check can outlive the caller, a writer and a shutdown. The
previous result can already be stale when the check starts. Waiting for
the next periodic seal or matching a duplicate selection cannot prove
that all bytes were read again. See [results](../evidence/requested-recheck.md).

**Rejected.** Implicit pause and resume would lose a concurrent edit.
A second file verifier would have independent quotas and miss revocation.
Replaying the old picker grant after losing a result could issue a second
action. Replacing on ordinary open could duplicate a moved file.

**Open again when** a live picker can prove a new complete read under
the same grant, cancellation, transfer and crash boundaries.
