# Review a pull request

The maintainer runs the checks. A review reads code and boundary conditions. Do not run
`check.sh` or watch CI unless asked. A small probe for one suspected defect is fine, in a
separate clone.

## Steps

1. Read the PR description, then the diff in commit order. Note which behaviour changes and
   which durable format or limit is touched.
2. Walk one real call path from port to store and driver, see [overview](../map/overview.md).
   Compare each step with "Must not break" on the map page.
3. Check the usual places where defects hide:
   - a lost reply, a timeout and a definite refusal are treated differently;
   - authorization is checked again at the moment of effect, not only on entry;
   - a crash between commit and call, and between call and commit;
   - late, duplicate and contradictory evidence;
   - the last page, the empty set, the limit itself and one more than the limit;
   - an old epoch, attempt, serial or handle after a replacement;
   - locks and transactions held across a driver, file or network call;
   - budgets and handles released on every path, including failure.
4. For each suspicion, find the test that would fail. If none exists, describe the input and
   state that break it, or write a probe.
5. Check that map, evidence and decisions were updated in the same branch (D7).

## Report

- Defects first, most severe first: file and line, rule ID, how to trigger it, consequence.
- Separate what was proved by reading or by a probe from what is only suspected.
- Say plainly when nothing was found, and what was not covered.
- Do not list style remarks that the tools already enforce.
