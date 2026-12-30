# Keep names in native payload order

**Decision.** A trusted extractor maps each non-padding native slot to its
original name. Match v1 slots including gaps. For v2 and hybrid layouts walk
the file tree, compare lengths and nonempty roots, and skip native padding.
A list with one payload can still require a directory. A canonical encoding
label may survive next to the original info and layers. Strip it before the
strict native checks. No other outer field gains admission.

Commit the resulting display data with the receipt. Write the title last to
close the list. On release keep the original title, dimensions and digests.
Erase the envelope and individual names. A backup can still contain both.
A lower-level admission without display data has no title. Application-owned
lists can outlive release. See the [evidence](../evidence/torrent-names.md).

**Why.** A hybrid can use different empty-file positions in its two tables.
Guessing an ID from a displayed row would select a different file. Decoder
tables and detection can change. Do this work once, at the caller's request.
A newer reading of the same torrent cannot change the accepted names.

Keep the title inline in a managed row and recheck ownership on each page.
The lower-level cursor continues to carry fixed projections. Compute file
coverage only from the exact sealed or observed bitmap. Count the intersection
with that file and keep unknown separate from zero. A missing seal cannot
borrow an older meter's verified bytes.

**Rejected.** Copying arbitrary labels into native registration would widen
the routing boundary. Keeping the envelope after release exposes individual
names. Storing live progress in another table would require independent
invalidation across pause, handoff and rejection. Inferring it from the task
total miscounts shared boundaries and padding.

**Open again when** the slot or title bound changes, or a supported native
layout stops matching the stored mapping. Recheck delivery and picker budgets.
