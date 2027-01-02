# 性能测试

本页讲怎样测量 Ito 的速度、延迟和 CPU，以及怎样判断结果能不能算数。已有的结果见[性能数据](../reference/performance.md)。

**对应代码**　[bench/baseline](../../bench/baseline/run.py) 负责判定，[bench/network](../../bench/network) 提供各类场景。Windows 直接调用 [check.py](../../tools/check.py)，Unix 可用 [check.sh](../../tools/check.sh)。

## 先弄清要问什么

测之前写下要回答的问题、唯一改变的条件、指标和判定标准。看到结果再定标准没有意义。

**诊断**用来找原因，通常跑几分钟，不下结论。**正式测量**用来判断是否达标，对环境和样本数有更严格的要求。

选能回答问题的最小规模。多源下载和播放都会写大量数据，先算好要写多少，准备种源、两边各自的写入和失败重来都要算进去。

## 比较的方法

绝对数字换一台机器就变，所以看**比值**：

- **Ito 对裸驱动**：同一份 libtorrent，一边由 Ito 管理，一边直接调用。裸驱动也必须重新算校验值，否则等于让它少做一半工作。
- **改动前对改动后**：两个提交交错运行。

两边按“甲乙、乙甲”的顺序交替，抵消发热和缓存带来的变化。两边用同一台机器、同一块磁盘、同样的编译参数和数据。

## 命令

| 想知道 | 命令 |
|---|---|
| 热缓存播放，正式 | `./tools/check.sh network playback --hot-v1 prepare`，再 `preflight`，最后 `run` |
| 播放，快速诊断 | `./tools/check.sh network playback --rounds 5` |
| 边下边播时的等待和重复载荷 | [受管配置](profile-measurements.md#首次读取和拖动)在隔离的 Linux 上运行。直接用 libtorrent 对照读法时，在 macOS 或 Linux 上运行 `./tools/check.sh network playback --cancels` |
| 下载速度和排队情况 | `./tools/check.sh network throughput`，检查排队时加 `--pressure owner --reuse-slots` |
| 上传速度 | `./tools/check.sh network throughput --seeding paired`，多个接收者用 `receivers` |
| 边下边传、边下边播 | `./tools/check.sh network mixed duplex wait`、`mixed playback wait` |
| 上传时播放会不会卡 | `./tools/check.sh network contention` |
| 大分片读取、拖动、上传和重开 | 隔离 Linux 上执行 `./tools/check.sh network capacity --profile pieces`。用 128 MiB 和 1 GiB 单文件对比 1、4 MiB 分片的下载，把参数换成 `--profile pieces-control`。见[实测口径](../../.agent/evidence/import-limits.md) |
| 同时开多个会话 | `./tools/check.sh network capacity`，另见[受管配置的开销](profile-measurements.md) |
| 模拟广域网 | `./tools/check.sh network wan --release`，只能在 Linux 上运行 |
| macOS 写回 | `./tools/check.sh baseline writeback spread`、`baseline managed-writeback` |
| 参考机检查 | `./tools/check.sh baseline preflight` |
| 参考机正式测量 | `./tools/check.sh baseline calibrate`，再 `baseline session` |

`baseline` 类命令只能在 macOS 上以普通用户运行，正式测量需要名为 `ItoBench` 的专用卷。`baseline groups` 列出全部场景。

用 `--cancels` 测三种分片，每种跑四轮。每轮比较只下载、逐片读和 8 MiB 窗口读。36 次传输共写 4,608 MiB 载荷。按[实测口径](../../.agent/evidence/playback-cancels.md)区分重复请求和实际收到的重复字节。

热缓存播放要求参与编译的文件没有未提交的改动，`docs/`、`.agent/`、`README.md` 和 `AGENTS.md` 除外。

## Windows 本机诊断

在普通用户的 x64 MSVC 开发者终端中启用项目 Python 环境，仓库和临时目录都放在本地 NTFS。先按[原生桥说明](../platforms/windows.md#原生桥)准备锁定的依赖。停止其他构建，接通电源。文件开销单独用 `python -X utf8 -B tools/check.py windows-io` 检查。

- [文件诊断](../../bench/file_io/diagnostic.py)先检查 NTFS 目录刷新。普通文件和受管文件各运行四次，两两交换顺序。每次追加 1,024 个 16 KiB 块，随即读回并逐块核对，单独计时关闭和刷新。每轮完整诊断共写 128 MiB 逻辑负载。编译、日志、身份锁和文件系统元数据另计。
- 文件诊断样本保存在 `target/windows-diagnostics/` 下，开始一次就记一次预算，失败即停止。临时负载会清理，受管根的身份锁按正常规则保留。进程写入量包含管道，无法据此计算硬盘实际写入量。

### 同一提交的网络对照

两台机器各自按顺序运行以下三条网络命令。Mac 把 `python -X utf8 -B tools/check.py` 换为 `./tools/check.sh`。比较各自机器上的倍数，保持分片大小和场景一致。队列结果见 `target/ci/contention/`，吞吐和播放的每条测量在标准输出各占一行 JSON。保留失败记录。

```powershell
python -X utf8 -B tools/check.py network contention
python -X utf8 -B tools/check.py network throughput
python -X utf8 -B tools/check.py network playback --rounds 100
```

[队列诊断](../../tools/native/contention.py)在内存中模拟宿主，轮换上传条件并记录前台读取的回调时间。它不测网络速度。

| 场景 | 怎样算倍数 |
|---|---|
| 内存争用 | 同一分片大小和读取片数，上传队列有 32 项且未命中缓存时的 `last_callback_us` 除以关闭上传时的值，分别算 p50 和 p95 |
| 加密回环吞吐 | 对每档分片分别读下载和做种的 `ratio`。每档三对交错试验，取 Ito 速率中位数除以裸驱动速率中位数。Windows 的 CPU 时间和写入计数覆盖受测进程的两个方向，含启动和清理 |
| 加密回环播放 | 固定分片、读取方式和是否跳转，分别算开启上传与关闭上传的 p50、p95 之比。每组 100 个样本，不解读 p99 |

播放诊断要求每档开启上传的试验在下载结束前实际发出数据。只有待处理的请求不能证明上传已经开始。任何一组失败都会输出该组的 `failed` 记录并立即停止。

吞吐含对照共 14 次，每次种源、受测端和接收端各写 64 MiB，共 2,688 MiB。播放的种源和发送端合计写 768 MiB，每个完整接收端再计 64 MiB，三次中断的末尾接收端各预留 64 MiB。失败尝试另计。运行前自行预留写入量，工具不会按此预算截断。

这些诊断不清空系统缓存，不写入正式基线。Windows 不支持 `capacity`、`mixed`、`--seeding`、`--pressure`、`--hot-v1`、`--cancels` 和正式基线。适用范围见[候选机数据](../reference/performance.md#windows-候选机诊断)。

### Windows 下载中的检查点和播放

在本地 NTFS 上接电，以普通用户单独运行。预留至少 5 GiB 空间，保存标准输出中的 JSON 和失败日志。失败后不自动重试。

```powershell
python -X utf8 -B tools/check.py network throughput --checkpoints
```

默认下载一个 4 GiB 文件。追加 `--files 4 --file-mib 1024` 下载 4 个 1 GiB 文件，两者均限速 56 MiB/s。追加 `--files 256 --file-mib 7` 下载 256 个 7 MiB 文件，合计 1.75 GiB，限速 24 MiB/s。明文回环种源按需生成 1 MiB 分片。首次保存空检查点，之后按调度器返回的间隔保存并读回 SQLite 记录。下载必须超过 60 秒，期间至少两次保存的已校验分片数要递增。关闭后按文件编号顺序核对整体 SHA-256。多文件组支持 2 至 256 个等大的整 MiB 文件，总计 4,096 或 1,792 MiB。按各文件累计成功写入每满 8 MiB 的先后推算后台句柄切换。

独立播放线程在 16 个已校验分片之间轮换，按总偏移定位文件，每次读取 64 KiB，常规读取之间等待 100 毫秒。开始刷新时再唤醒一次读取，单独统计。用同一单调时钟核对刷新、读取和进度查询的时间交集。唤醒本身不能证明发生了等待。停止阶段分别记录卸载载荷文件和关闭基础文件的耗时。

## Windows 提前刷盘对照

在 x64 Windows 本机插电，停止其他构建和下载，以普通用户在 NTFS 上运行 `python -X utf8 -B tools/check.py windows-writeback --run`。两轮合计约 14 分钟，最多写入 84,000 MiB 载荷。每次使用新文件，读回核对全部字节后清理。失败会保留本次预算记录并停止。

程序独立于引擎。一个线程连续向新位置写入 16 KiB，每 50 毫秒读取 1 MiB，每次持续 70 秒。首次检查点在第 30 秒，下一次从上一次结束再等 30 秒。两次必须完成，第二次结束至少 5 秒后仍要有读写完成。最后一次刷盘单列。

第一轮以 50 MiB/s 按 A、B、C 的顺序运行，再以 150 MiB/s 按 C、B、A 运行。第二轮将全部顺序反转。A 只在检查点和结束时刷盘。B 每写入 128 MiB 由后台线程用独立打开的句柄刷盘，最多一个请求在途。C 在相同位置由写线程刷盘。三组检查点都由写线程自己刷新，B 的计时包括等后台请求结束。

分别记录调用耗时和从计划时刻到完成的等待，保留错过的读取时刻。写入最多追赶 2 毫秒，速率按实际字节数除以 70 秒计算。结果文件在 `target/windows-diagnostics` 下本次目录的 `arms.jsonl`，计入子进程的校验和清理开销。

两轮两档都满足条件才能选用。优先选 B，要求读写最长等待不超过 50 毫秒，每次检查点耗时小于 50 毫秒。否则考虑 C，要求读写、提前刷新和检查点的最长等待均小于 100 毫秒，并且相对同轮同档 A 的速率下降小于 5%。都不满足时保留 A。该诊断不能替代引擎下载中的播放验证。

### Windows 分散写入

插电并满足上面的运行条件后，执行 `python -X utf8 -B tools/check.py windows-writeback --run --scattered`。两轮约 10 分钟，最多写入 56,000 MiB。每组新建稀疏文件，按固定的乱序写入 1 MiB 分片，片内按顺序写入 16 KiB 块。模拟播放时只读已完整写入的分片。关闭后按实际位置核对每块、空洞和文件末尾。

第一轮依次运行 A 低速、B 低速、B 高速、A 高速，第二轮顺序相反。速率、每组时长、检查点、恢复要求与上面的对照相同。只比较 A 和 B。

B 的每次检查点都必须短于 50 毫秒，每次读写等待不超过 50 毫秒。若同轮同档 A 的最长单次写入耗时超过 50 毫秒，只把 B 的读写等待上限改为该值的 1.25 倍。这里取 A 的写入调用耗时，不含排队等待刷新。该放宽仅适用于这次对照。任何一组未达标都保留 A。

### Windows 刷盘批量

运行 `python -X utf8 -B tools/check.py windows-writeback --run --batches`。沿用分散写入的文件布局、时长和检查点间隔，只改 B 的刷盘批量。先按 150 MiB/s 依次测 128、32、8、8、32、128 MiB，最多写入 63,000 MiB。

两次都达标的批量中取最大值。每次检查点须短于 50 毫秒，从计划时刻算起的每次读写等待不得超过 50 毫秒，不放宽。只对选出的批量按 50 MiB/s 再测两次，最多另写 7,000 MiB。两次都达标才进入引擎对照。没有合格批量或低速确认未通过时保留 A。

## 运行环境

正式测量开始前会自动检查供电、温度、睡眠设置、可用空间和系统负载。Windows 网络诊断没有这项自动检查，运行者需自行确认已接通电源、空间充足，且无系统更新、索引、备份等重负载。运行期间不要编译或使用浏览器。

环境检查没过的一轮可以重测。**不能因为结果不好看就重测**，被放弃的轮次也要保留。

## 判定

| 结果 | 条件 |
|---|---|
| 下载速度达标 | 是裸驱动的 95% 以上，而且误差范围全部在 95% 以上 |
| 播放延迟达标 | 第 95 百分位不超过裸驱动的 110%，误差范围也不超过 |
| 改动造成退步 | 速度低于 97%、每 GiB 的 CPU 或写入高于 105%、内存或延迟高于 110% |
| 未定 | 标准落在误差范围里面。这不等于通过 |

“第 95 百分位”指 100 次里排第 95 的那次，用来反映偶尔变慢的情况。每次运行不足 1,000 个样本时，不报告第 99 百分位。

除速度外，还要一起报告每 GiB 用了多少 CPU、写了多少磁盘。

## 容易误判的地方

- 达到限速后，libtorrent 会停下来等下一次分配额度，看起来像卡顿。限速要高于预期速度。
- 传输刚开始的几秒和稳定后不同，短测会把启动过程算进去。
- 整台机器的磁盘写入量包含其他程序。
- Linux 虚拟机只用来比较差异，不能用来判断达标。
- 16 KiB 的分片，计算校验比一次权限检查还快，比值必然偏高。

## 公网测试

[smoke.py](../../tools/network/smoke.py) 用来在获得授权的环境里，下载允许分发的公开文件。它自己不带种子和下载程序，默认每周最多一次，限制流量和时间。持续集成只运行它的离线测试，目前没有安排定期执行。

## 记录结果

写清楚提交、日期、机器、命令、数据和适用范围，更新[性能数据](../reference/performance.md)。原始数据不进仓库，只记录摘要值。放弃的方案也要写明原因，免得以后重复尝试。
