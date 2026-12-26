# 性能测试

本页讲怎样测量 Ito 的速度、延迟和 CPU，以及怎样判断结果能不能算数。已有的结果见[性能数据](../reference/performance.md)。

**对应代码**　[bench/baseline](../../bench/baseline/run.py) 负责判定，[bench/network](../../bench/network) 是各种场景，入口是 [check.sh](../../tools/check.sh)。

## 先弄清要问什么

测之前写下四件事：要回答的问题、只改变哪一样、看哪个数字、到多少算通过。看到结果再定标准没有意义。

测量分两种：

- **诊断**：找原因，跑几分钟，不下结论。
- **正式测量**：判断达没达标，条件严格，样本多。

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
| 下载速度 | `./tools/check.sh network throughput` |
| 下载排队情况 | `./tools/check.sh network throughput --pressure owner --reuse-slots` |
| 上传速度 | `./tools/check.sh network throughput --seeding paired`，多个接收者用 `receivers` |
| 边下边传、边下边播 | `./tools/check.sh network mixed duplex wait`、`mixed playback wait` |
| 上传时播放会不会卡 | `./tools/check.sh network contention` |
| 同时开多个会话 | `./tools/check.sh network capacity` |
| 模拟广域网 | `./tools/check.sh network wan --release`，只能在 Linux 上运行 |
| macOS 写回 | `./tools/check.sh baseline writeback spread`、`baseline managed-writeback` |
| 参考机检查 | `./tools/check.sh baseline preflight` |
| 参考机正式测量 | `./tools/check.sh baseline calibrate`，再 `baseline session` |

`baseline` 类命令只能在 macOS 上以普通用户运行，正式测量需要名为 `ItoBench` 的专用卷。`baseline groups` 列出全部场景。

热缓存播放要求参与编译的文件没有未提交的改动，`docs/`、`.agent/`、`README.md` 和 `AGENTS.md` 除外。

## Windows 本机诊断

在普通用户的 x64 MSVC 开发者终端中启用项目 Python 环境，仓库放在本地 NTFS。先按[原生桥说明](../platforms/windows.md#原生桥)准备锁定的依赖。停止其他构建，接通电源，逐项运行。

```powershell
python -X utf8 -B tools/check.py windows-io
python -X utf8 -B tools/check.py network contention
```

- [文件诊断](../../bench/file_io/diagnostic.py)先检查 NTFS 目录刷新。普通文件和受管文件各运行四次，两两交换顺序。每次追加 1,024 个 16 KiB 块，随即读回并逐块核对，单独计时关闭和刷新。每轮完整诊断共写 128 MiB 逻辑负载。编译、日志、身份锁和文件系统元数据另计。
- 样本保存在 `target/windows-diagnostics/` 下，开始一次就记一次预算，失败即停止。临时负载会清理，受管根的身份锁按正常规则保留。进程写入量包含管道，无法据此计算硬盘实际写入量。
- [队列诊断](../../tools/native/contention.py)在内存中模拟宿主，轮换上传条件并记录前台读取的回调时间。它不测网络速度。

两项都不清空系统缓存，不写入正式基线系列。适用范围见[候选机数据](../reference/performance.md#windows-候选机诊断)。

## 运行环境

开始前会自动检查，不满足就拒绝：接通电源、没有过热、不会睡眠、没有系统更新、索引、备份和其他重负载、空间足够。运行期间不要编译或使用浏览器。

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

- 达到限速后，libtorrent 每秒会停一下等额度，看起来像卡顿。限速要高于预期速度。
- 传输刚开始的几秒和稳定后不同，短测会把启动过程算进去。
- 整台机器的磁盘写入量包含其他程序。
- Linux 虚拟机只用来比较差异，不能用来判断达标。
- 16 KiB 的分片，计算校验比一次权限检查还快，比值必然偏高。

## 公网测试

[smoke.py](../../tools/network/smoke.py) 用来在获得授权的环境里，下载允许分发的公开文件。它自己不带种子和下载程序，默认每周最多一次，限制流量和时间。持续集成只运行它的离线测试，目前没有安排定期执行。

## 记录结果

写清楚提交、日期、机器、命令、数据和适用范围，更新[性能数据](../reference/performance.md)。原始数据不进仓库，只记录摘要值。放弃的方案也要写明原因，免得以后重复尝试。
