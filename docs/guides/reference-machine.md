# 准备性能参考机

正式测量需要一台状态稳定的 macOS 机器和一块专用磁盘空间。本页讲怎样准备、每轮检查什么，以及测完怎样恢复。平时开发不需要做这些。

Windows 目前只登记了[候选设备](../../.agent/evidence/windows-host.md)。本机可做[文件与队列诊断](performance-testing.md#windows-本机诊断)，正式参考机仍须通过[完整宿主和补充验收](../plans/windows-port/tests-and-acceptance.md#完整宿主验收)。下述准备步骤仅适用于 macOS。

**对应代码**　检查在 [preflight.py](../../bench/baseline/preflight.py)，交错和补测在 [rounds.py](../../bench/baseline/rounds.py)，写入预算在 [budget.py](../../bench/baseline/budget.py)

## 要求

- Apple 芯片，内存不少于 16 GiB，最好不是日常开发用的机器。
- 用普通用户运行。
- 同一系列测量期间，不升级 macOS、Xcode 和 Rust。升级后另起一个系列。

## 准备一次

下面几步需要管理员权限，由机器的主人执行。先用 `diskutil list` 找到内置容器的名字。

1. 新建专用空间，限制为 200 GB：

   ```sh
   sudo diskutil apfs addVolume <内置容器> APFS ItoBench -quota 200g
   ```

2. 关闭它的索引和备份：

   ```sh
   sudo mdutil -i off /Volumes/ItoBench
   sudo tmutil addexclusion -v /Volumes/ItoBench
   ```

3. 允许测试账户清空系统缓存，正式测量必须设置这一项。运行 `sudo visudo -f /etc/sudoers.d/ito-purge`，写入下面一行，再用 `sudo visudo -c` 检查：

   ```text
   <测试账户> ALL=(root) NOPASSWD: /usr/sbin/purge ""
   ```

4. 在系统设置里关闭自动下载和自动安装 macOS 更新。先记下原来的设置。

`ItoBench` 不能加密，也不能设预留空间。

## 运行前检查

```sh
./tools/check.sh baseline preflight
```

没通过时会列出项目名：

| 名称 | 要求 |
|---|---|
| `power` | 接通电源，没有打开低电量模式 |
| `thermal` | 没有过热提示 |
| `awake` | 测量期间不会睡眠 |
| `updates` | 已关闭自动下载和安装更新 |
| `indexing` | 专用空间没有索引 |
| `backup` | 没有正在备份，专用空间已排除，没有本地快照 |
| `background` | 其他程序合计不超过半个 CPU 核 |
| `space` | 剩余空间是计划写入量的 1.5 倍 |
| `cold_cache` | 可以清空系统缓存。`--smoke` 短测只有冷缓存场景才需要 |

只有 `background` 会等待，其他项目不满足就直接拒绝。

## 运行

1. `./tools/check.sh baseline groups` 列出全部场景。
2. `./tools/check.sh baseline calibrate --series <系列名>` 先校准，确认种源供得上。
3. `./tools/check.sh baseline session --series <系列名> --group <场景>` 测量。`--group` 可以重复，`--compare` 指定用来对比的提交，`--archive` 指定仓库外的归档目录。
4. 加 `--smoke` 只做一次短测，结果不能用来判断达标。

每个场景先跑 5 轮。标准落在误差范围里，或波动太大时，每次加 2 轮，最多 15 轮，仍然分不清就是“未定”。种源的供应能力要明显高于被测速度，否则测到的是种源的上限，结果标为余量不足。

一次会话最多写入 1 TiB，开发机每周最多做一次完整会话。

## 其他磁盘格式

`./tools/check.sh baseline files` 用临时的磁盘镜像，在普通 APFS、区分大小写的 APFS 和日志式 HFS+ 上运行文件和恢复测试，并确认 exFAT 和 FAT32 会被拒绝。加 `--images-only` 只检查登记。它检查正确性，不测速度。

## 测完恢复

- 把更新设置改回原样。
- 删除 `/etc/sudoers.d/ito-purge`，再运行 `sudo visudo -c`。
- 确认 `ItoBench` 里没有别的数据，再撤销备份排除并删除它。
