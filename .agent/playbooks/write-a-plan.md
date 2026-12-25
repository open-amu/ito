# Write a plan

Write one when work spans several PRs or needs the maintainer's decision first. It lives in
`docs/plans/`, in Chinese, at most 100 lines, with exactly these sections:

1. 目标: what a user or host can do afterwards.
2. 不做什么: what is deliberately left out.
3. 步骤: independently mergeable steps, in order.
4. 完成标准: observable conditions, each with the check that proves it.
5. 当前状态: what is done, what blocks the rest. Keep only the current state.

Technical detail that will outlive the plan goes to `decisions/` or `map/`. When the plan is done,
move its conclusions into the normal `docs/` pages and delete the plan once the maintainer agrees.
