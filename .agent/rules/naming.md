# Naming: one word, one meaning

The glossary maps each concept to its Chinese word, its identifiers and its
meaning. Code uses the identifiers. Chinese documents use the Chinese word.

| Glossary page | Covers |
|---|---|
| [terms/core.md](terms/core.md) | Tasks, writers, control, recovery, commits, errors |
| [terms/data.md](terms/data.md) | Files, selections, playback, checkpoints, sharing |
| [terms/network.md](terms/network.md) | Network policy, sources, trackers, discovery |
| [terms/runtime.md](terms/runtime.md) | Scheduling, subscriptions, shutdown, driver, measurement |

- **N1 must** New modules, types, functions, tests and documents use the
  glossary. Add a new concept to the glossary before writing its code. [review]
- **N2 must not** Use one word for two meanings within a crate, or different
  names for the same use case in different layers. [review]
- **N3 must not** Introduce unqualified names such as `epoch`, `version`, `id`
  or `state`. Write `store_epoch`, `control_version`, `binding_id`, `delivery`. [review]
- **N4 must** Chinese documents use the Chinese words from the glossary. 恢复
  only means recovery. Backups use 还原, intent and writers use 继续. Handing an
  execution over through a checkpoint and verifying its pieces is 重启与复检. [review]
- **N5** Verbs separate the stages of one business event. The same name in two
  layers is the same event at a different stage, not the same operation.

| Layer | Form | Examples | Allowed effect |
|---|---|---|---|
| domain | Business verb returning a new value | `Task::dispatch`, `bind`, `remove` | Pure transition |
| engine | `plan_*`, `reconcile_*`, `classify` | `plan_remove` | Returns a plan or a verdict |
| ports | `CommitPlan::<event>` | `CommitPlan::bind` | Packs transition and write, no I/O |
| storage adapter | `commit`, `persist`, `record`, `apply` | `commit_transition` | Changes durable state |
| runtime | The domain verb | `Delivery::dispatch` | Calls the driver after a successful commit |
| any | `is_*`, `has_*` return `bool`; `check_*` returns `Result<()>`; `rebuild_*` only rebuilds | | The first two have no side effects |
