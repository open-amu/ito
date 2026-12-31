"""A missing pair or a comparison that straddles a gate cannot qualify."""

from unittest import TestCase

from bench.network.seed_session.comparison import decide, record, verify_load


def sample(active):
    return dict(seeding=active, rate=1_000_000, first=[100] * 8, seek=[100] * 24)


def pairs():
    return [[sample(j != i % 2) for j in range(2)] for i in range(10)]


class Comparisons(TestCase):
    def test_no_pass_for_one_sided_or_incomplete_orders(self):
        self.assertTrue(decide(pairs())["passed"])
        rows = pairs()
        rows[3].reverse()
        for incomplete in (rows, pairs()[:-1], pairs() + [pairs()[0]]):
            with self.assertRaises(ValueError):
                decide(incomplete)

    def test_a_median_alone_cannot_pass_with_a_wide_interval(self):
        for key, value in (("first", 111), ("seek", 111), ("rate", 950_000)):
            rows = pairs()
            for i in range(2):
                arm = rows[i][1 - i]
                arm[key] = value if key == "rate" else [value] * len(arm[key])
            self.assertFalse(decide(rows)["passed"], key)

    def test_loss_and_duplicate_evidence_cannot_replace_a_seed_or_a_block(self):
        control = [dict(index=i, bytes=16777216, end_ns=10_000_000_000, pieces=[0, 55, 29, 46],
                        wait_ns=[125000000, 200, 300, 400]) for i in range(8)]
        sources = [dict(index=i, payload_bytes=16777216, cancels=0, repeats=0,
                        first_ns=7812510, last_ns=9_999_999_999, min_gap_ns=7812500) for i in range(8)]
        row = record(10, control, sources)
        self.assertEqual(len(row["first"]), 8)
        self.assertEqual(len(row["seek"]), 24)
        for changes in (dict(index=1), dict(payload_bytes=16777215), dict(first_ns=9),
                        dict(first_ns=4_000_000_000), dict(min_gap_ns=10_000_000),
                        dict(last_ns=10_000_000_001)):
            with self.assertRaises(ValueError):
                record(10, control, [dict(sources[0], **changes), *sources[1:]])
        for changes in (dict(index=1), dict(wait_ns=[100, 200, 300, 400]), dict(bytes=0),
                        dict(wait_ns=[1] * 3), dict(pieces=[3] * 4)):
            with self.assertRaises(ValueError):
                record(10, [dict(control[0], **changes), *control[1:]], sources)
        with self.assertRaises(ValueError):
            record(10, control[:-1], sources[:-1])

    def test_queued_work_cannot_claim_delivery_and_missing_checks_do_not_count(self):
        # state: active, reads, verified, denied, outstanding, files, buffers,
        # peak files, peak buffers, peak queue.
        full = [100, 100, 100, 0, 0, 0, 0, 1, 32, 100]
        verify_load(full, 100, 100)
        for index, bad in enumerate([99, 99, 99, 1, 1, 1, 1, 129, 33, 201]):
            invalid = full.copy()
            invalid[index] = bad
            with self.assertRaises(ValueError):
                verify_load(invalid, 100, 100)
