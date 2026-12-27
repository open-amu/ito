# 接入宿主

“宿主”就是使用 Ito 的应用。本页讲宿主要准备什么、按什么顺序装配、平时要循环调用什么，以及怎样退出。

**参考代码**　Ito 还没有现成的宿主示例。测试工程里的 [Host](../../tests/src/database.rs) 和[隔离网络测试](../../tests/contracts/libtorrent_peer/wan/profile.rs)把全部组件装配了一遍，可以对照着看。

## 宿主负责什么

| 宿主负责 | Ito 负责 |
|---|---|
| 判断用户是谁、有没有权限 | 按给定的授权隔离数据 |
| 选定保存目录和数据库位置 | 核对目录能不能安全使用 |
| 分配请求编号，选择会话分配方式 | 保管配置编号和存储世代，按任务分配后端实例 |
| 安排定时调用，限制线程数 | 限制同时进行的工作 |
| 判断能不能联网，例如省电、按流量计费 | 执行联网策略并核对结果 |
| 提供时钟、域名解析缓存、解锁的密钥存储 | 加密来源，请求跟踪器 |
| 播放器、界面、通知 | 数据、进度和状态变化 |

Ito 不会自己启动后台任务。宿主不调用，已提交的操作就停在“等待执行”，不会丢，也不会前进。

## 装配

1. **打开数据库。** 第一次用 `SqliteStore::create`，平时用 `SqliteStore::open`，从备份还原用 `SqliteStore::restore`。用 `store.history()` 取得配置编号和存储世代，见[数据存储](../design/storage.md#一个配置一个数据库)。
2. **创建一个 `Scheduler`。** 整个配置只能有一个，所有入口共用。
3. **打开保存目录。** `Root::register`。目录必须是空的或以前登记过的，而且只有当前用户能写，见[文件归属](../design/file-ownership.md)。
4. **分配会话。** 用 `Service::per_task` 和 `Files::per_task` 时，新任务的后端实例编号等于任务编号。已有任务保留原实例。需要固定会话的宿主仍可用 `new`。
5. **准备密钥。** 全新的配置调用一次 `Vault::provision`。以后启动只读取，不再生成，见[来源与凭据](../design/sources-and-credentials.md)。
6. **处理上次留下的事情。** 见下文“启动时”。

登记后端前重新读任务，把存储历史、任务和本进程为该任务登记过的最大会话世代交给 `registration_session`。待派发（`Ready`）的任务用记录里的会话。其他任务取记录里的世代、本进程的最大值和存储世代乘以 2³² 三者中的最大值再加一。重启或退役的事务会记下新值。

同一实例的同一世代不能同时登记两次。明确返回 `Busy` 时保留本次登记，稍后再试。结果未知时先重新读任务。

一个配置同时只能被一个进程打开，第二个会得到 `Busy`。

## 给用户授权

宿主先确认用户是谁，再调用 `SqliteStore::authorize` 得到一份授权，之后每次提交和查询都带上它。

- 重新授权会让旧授权立刻作废。`revoke` 撤销授权，连以前的回执也看不到。
- 提交操作还需要一个**请求窗口**，用 `issue_window` 签发，并规定多少秒内有效。窗口在程序重启后仍然有效。
- `set_claim_limit` 限制一个用户同时占用多少个任务的文件，默认不限制。移除后还没停好的也算在内。`set_reservation_limit` 限制预留的任务编号，默认 64 个。

正式使用时传入 `ito_runtime::SystemClock` 作为时钟。

## 添加一个下载

1. 用 `Metainfo::extract` 分出[元信息和来源](../design/sources-and-credentials.md#元信息和内容标识)。如果 `has_required_piece_layers()` 返回假，请用户提供完整的种子文件。
2. 把 `metainfo_bytes()` 交给 `Files::create_with_metainfo`。有来源时用 `Files::sources(...).create_with_metainfo` 一并提交来源列表。保存请求编号和窗口，超时后用原请求重试。
3. 用同一份元信息注册下载后端。公开种子用 `Libtorrent::with_trackers`，私有种子用 `with_private_trackers`。需要时加上 `with_discovery`、`with_listener` 或 `with_proxy`。
4. 调用 `Delivery::dispatch_files` 开始执行。
5. 调用 `pump` 直到拿到文件清单，用 `Files::select` 提交选择，再用 `Controls::drive_selection` 推动到生效。
6. 设置联网：`Network::configure` 保存策略，`prepare` 和 `drive` 下发并核对。
7. 用数据库里最新的任务调用 `start_transfer`，再用 `Network::announce` 向跟踪器要地址。

只有不带元信息的输入才使用 `Files::create` 或 `Sources::create`。自行封装后端时，`ManagedDriver::content_id` 必须转发实际登记的内容标识。第 7 步必须在选集和联网都确认之后。提前调用会返回 `Unauthorized`。

## 主循环

宿主需要定期做下面这些事，可以放在一个或几个工作线程里：

| 调用 | 做什么 | 多久一次 |
|---|---|---|
| `TransferWaiter::wait`，然后 `Libtorrent::pump` | 观察下载进度 | 每个活动任务，等待最多 25 毫秒 |
| `Recovery::recover_page` | 推动暂停、继续、停止等待办 | 提交操作后，以及定期 |
| `Controls::drive_selection` | 推动选集 | 选集生效之前 |
| `Checkpoints::periodic` | 保存进度 | 按返回的时间 |
| `Checkpoints::recheck` | 重新打开后核对已有内容 | 直到返回真 |
| `Checkpoints::drive_sharing` | 执行上传策略 | 定期 |
| `Network::drive`、`announce` | 核对联网，请求跟踪器 | 按返回的时间 |
| `Files::release` | 移除后放开文件 | 返回假时稍后再试。写者和旧宿主一起被强行结束过的，不要一直重试，见[该用哪个调用](../design/crash-recovery.md#旧写者和宿主一起消失时) |
| `Watch::prune` | 清理旧事件 | 每隔一段时间 |

几点要求：

- **不要空转。** 用 `TransferWaiter` 等待。连续调用 `pump` 会多用十几到几十倍的 CPU。
- **一个任务卡住不能影响别的。** 每次处理一页或一个任务，不要在一个任务上死等。
- **不要在界面线程里调用。** 这些调用会访问磁盘和下载后端。
- **`recover_page` 从 `None` 开始，读到空页为止。** 某个任务出错不影响同一页的其他任务，之后单独重试它。返回的状态说明任务下一步：可以创建、等待选集、保持、冻结、已释放，或缺少原来的后端。
- **核对进度**用 `Checkpoints::recheck_progress` 读取，可以显示给用户。它的 `blocked_for` 表示连续失败了多久。

## 启动时

1. 打开数据库后先调用 `recover_page` 走完所有任务，弄清每个任务停在哪里。
2. 对有检查点的种子任务，用 `Files::load_metainfo` 按授权和任务编号取回元信息，用取出的字节登记新会话。旧任务须先[补上元信息](../design/crash-recovery.md#补上元信息)。正常关闭后用 `Checkpoints::restart` 重启，推动暂停和选集确认后，循环调用 `recheck`。
3. 上次被强行结束的，按[崩溃恢复](../design/crash-recovery.md)处理。有些任务要用 `restart_after_exit` 继续，或在移除后用 `release_after_exit` 释放，宿主要提供旧进程已退出的证明。[这张表](../design/crash-recovery.md#旧写者和宿主一起消失时)说明什么状态用哪一个。
4. 从备份还原的，先用 `verify_restore` 核对，再做其他事。

## 出错时

- `Busy`：等一会儿再试，等待时间逐次加长。
- `StalePlan`：情况已变化，重新读取后再决定。
- `OutcomeUnknown`：**不知道成没成**。用原来的请求编号重试，或先查询，不要换新编号重做。
- `Corrupt`、`Unauthorized`：停下来，保留文件，提示用户。

全部错误见[错误与限制](../reference/errors-and-limits.md)，按现象查找见[故障排查](troubleshooting.md)。

## 退出

用 `ManagedShutdown`，步骤见[运行与关闭](../design/running-and-shutdown.md)。它返回 `Pending` 时，用同一个对象再次调用。

来不及也可以直接退出，数据不会错，只是下次打开要多花时间核对，部分任务还需要退出证明。
