# 能力清单

本页列出每项能力有没有用真实的 libtorrent 测过、强行结束程序后能不能恢复，以及对应的测试。功能介绍见[能做什么](../overview/capabilities.md)。

“隔离网络”指没有外网的 Linux 环境，跟踪器、节点和网关都由测试搭建。它能证明规则正确，不能证明在真实网络上的表现。

## 任务与数据

| 能力 | 真实后端 | 强杀后恢复 | 测试 |
|---|---|---|---|
| 添加、暂停、继续、移除、重复提交 | 已测 | 已测 | [restart.rs](../../tests/faults/restart.rs)、[intent.rs](../../tests/contracts/intent.rs) |
| [多个保存目录与排队顺序](../design/task-management.md) | 已测双目录和八个会话排队，未测热拔盘 | 已测派发前强退和队列提交前后中断 | [目录恢复和排队](../../.agent/evidence/task-management.md) |
| 单任务上限和文件先后 | 隔离网络测过限速，回环测试中优先文件先写入并完成核验 | 已测设置存盘后、派发前强退 | [传输实测](../../.agent/evidence/task-transfer.md)、[派发前中断](../../crates/ito-profile/src/client/edit/tests/interruption.rs) |
| 按需查看已连接的对端 | 驱动测过加密回环，受管接口另测授权变更和关停 | 名单不存盘 | [握手和查询](../../.agent/evidence/task-transfer.md#on-demand-peer-observations) |
| [导出和删除](../design/export-and-delete.md) | 已测 | 本地 APFS 上测过改名前后、隔离和清理中断，未测拔盘 | [八处强退并重开两次](../../.agent/evidence/export-and-delete.md) |
| 答复丢失后查询，不重复创建 | 已测 | 已测 | [lost_reply.rs](../../tests/faults/lost_reply.rs)、[delivery.rs](../../tests/contracts/delivery.rs) |
| 程序与后端同时死亡 | 已测，需要[退出证明](../platforms/README.md#进程退出证明) | 已测 | [lost_writer.rs](../../tests/faults/lost_writer.rs)、[offline.rs](../../tests/faults/offline.rs) |
| Windows 11 x64 接手首次封存前的任务 | [重新挂载检查](../platforms/windows.md#重新挂载检查)用测试后端 | 本地 NTFS 上已测强行结束和连续打开两次，范围见[实测记录](../../.agent/evidence/windows-exit-proof.md) | [丢锁与重开](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen.rs)、[句柄继承](../../tests/platform/windows/locks/inheritance.rs) |
| 另一个 Linux 容器接手尚未封存的任务 | 用测试后端核对任务和文件占用 | 已测 arm64 的 Btrfs，以及 [x64 的 XFS、ext4 和 Btrfs](../../.agent/evidence/linux-exit-proof.md#linux-x64-ci) | [容器测试](../../tools/ci/container_restart.py)、[接手和再次打开](../../tests/src/bin/remount_probe/process_lock.rs) |
| 停止写者，分批确认，放开文件 | 已测 | 已测 | [libtorrent/stop.rs](../../tests/contracts/libtorrent/stop.rs) |
| 发现多个写者时冻结 | 已测 | 已测 | [lost_writer/historical.rs](../../tests/faults/lost_writer/historical.rs) |
| 提交一半时死亡 | 不涉及 | 已测 | [atomicity.rs](../../tests/faults/atomicity.rs) |
| 备份、还原、核对 | 已测 | 已测 | [restore.rs](../../tests/contracts/restore.rs)、[lost_writer/restore.rs](../../tests/faults/lost_writer/restore.rs) |
| 旧版本数据库升级 | 不涉及 | 已测 | [ito-sqlite 的升级测试](../../adapters/ito-sqlite/src/open/tests) |
| 快照、订阅、分段 | 已测 | 已测，受管配置重开后从完整列表开始 | [watch.rs](../../tests/contracts/watch.rs) |
| 限额和紧急名额 | 已测 | 不涉及 | [limits.rs](../../tests/contracts/limits.rs) |
| 正常关闭 | 已测 | 已测 | [shutdown.rs](../../tests/faults/shutdown.rs)、[checkpoint/closing.rs](../../tests/faults/checkpoint/closing.rs) |

## 文件与内容

| 能力 | 真实后端 | 强杀后恢复 | 测试 |
|---|---|---|---|
| 登记目录，防止两个进程共用 | 已测 | 已测 | [platform/roots.rs](../../tests/platform/roots.rs)、[managed.rs](../../tests/faults/managed.rs) |
| 选择和改选文件，保留可用分片 | 已测 | 已测 | [faults/selection.rs](../../tests/faults/selection.rs)、[libtorrent/reselection.rs](../../tests/contracts/libtorrent/reselection.rs) |
| v1、v2、混合种子 | 已测 | 已测 | [libtorrent/formats.rs](../../tests/contracts/libtorrent/formats.rs) |
| 多来源下载，来源中断后继续 | 已测 | 已测 | [libtorrent_peer/swarm.rs](../../tests/contracts/libtorrent_peer/swarm.rs) |
| 播放任意一段，多个读者 | 已测 | 已测 | [libtorrent/playback.rs](../../tests/contracts/libtorrent/playback.rs)、[checkpoint/playback.rs](../../tests/faults/checkpoint/playback.rs) |
| 播放时发现坏片并重新下载 | 已测 | 已测 | [playback/recheck.rs](../../tests/contracts/libtorrent/playback/recheck.rs) |
| 保存进度，重新核对 | 已测 | 已测 | [faults/checkpoint.rs](../../tests/faults/checkpoint.rs) |
| [受管上传](../design/seeding.md) | 已测真实对端收到数据，按字节数停止，重开后拒绝同一请求 | 已测首次许可前强杀、连续重开和还原 | [隔离传输](../../tests/contracts/libtorrent_peer/wan/managed/upload.rs)、[配置恢复](../../tests/faults/profile/sharing.rs) |
| 自行装配时边下边传、下完做种、按目标停止 | 已测 | 已测 | [swarm/sharing.rs](../../tests/contracts/libtorrent_peer/swarm/sharing.rs)、[checkpoint/seeding.rs](../../tests/faults/checkpoint/seeding.rs) |

## 联网

都在隔离网络里测试，包括关闭能力后断开连接，以及强行结束后需要重新授权。

| 能力 | 测试 |
|---|---|
| 默认全关，打开和收回 | [contracts/network.rs](../../tests/contracts/network.rs)、[libtorrent/network.rs](../../tests/contracts/libtorrent/network.rs) |
| HTTP 和 UDP 跟踪器 | [wan/tracker.rs](../../tests/contracts/libtorrent_peer/wan/tracker.rs) |
| HTTPS 跟踪器、私有种子 | [wan/tls.rs](../../tests/contracts/libtorrent_peer/wan/tls.rs)、[network/private.rs](../../tests/contracts/libtorrent/network/private.rs) |
| 纯 v2 种子联网下载 | [UDP、HTTP、DHT 各自找到对端并下载](../../tests/contracts/libtorrent_peer/wan/discovery/v2.rs)，核对首次握手和完整文件 |
| 纯 IPv6 下载、DHT 端口公告 | [无 IPv4 路由](../../tests/contracts/libtorrent_peer/wan/discovery/ipv6_only.rs)、[由实际公告的端口连入](../../tests/contracts/libtorrent_peer/wan/discovery/announcement.rs) |
| DHT、PEX | [wan/discovery.rs](../../tests/contracts/libtorrent_peer/wan/discovery.rs)、[wan/pex.rs](../../tests/contracts/libtorrent_peer/wan/pex.rs) |
| 只连出的 IPv6 | [独立检查无监听和撤权](../../tests/contracts/libtorrent_peer/wan/tracker_ipv6/outbound.rs) |
| 监听、uTP、IPv6 | [驱动](../../tests/contracts/libtorrent_peer/wan/inbound.rs)和[受管端口与站点](../../tests/contracts/libtorrent_peer/wan/managed/listening.rs) |
| NAT-PMP 端口映射 | [申请与回收](../../tests/contracts/libtorrent_peer/wan/gateway.rs)和[受管网关与失败回退](../../tests/contracts/libtorrent_peer/wan/managed/listening/mapping.rs) |
| SOCKS5 代理 | [wan/proxy.rs](../../tests/contracts/libtorrent_peer/wan/proxy.rs) |
| 本地发现 | [wan_lan.py](../../tools/native/wan_lan.py) |
| 地址过滤 | [libtorrent/address.rs](../../tests/contracts/libtorrent/address.rs) |

真实公网只做过几次一次性测试，见[性能数据](performance.md#公网样本)。

## 来源与密钥

| 能力 | 情况 |
|---|---|
| 来源加密、重复提交、补充、随任务清除 | 已测，见[files/sources.rs](../../tests/contracts/files/sources.rs) |
| 修改公开跟踪器和查询状态 | 测过[替换、清空和中断恢复](../../.agent/evidence/task-sources.md)，以及[公告间隔、撤权和关停](../../.agent/evidence/tracker-edits.md)。私有种子的地址修改保持关闭 |
| 换密钥途中程序被杀 | 已在 macOS 钥匙串和 [Windows DPAPI](../../.agent/evidence/windows-contracts.md#crash-evidence) 上测试，见[faults/keychain.rs](../../tests/faults/keychain.rs) |
| 各系统的密钥存储 | 见[平台支持](../platforms/README.md) |

## 只有组件测试或实验

| 内容 | 情况 |
|---|---|
| 从磁力链接取得清单 | 只在本机对端上测试，公网入口没有开放 |
| 对端连接加密 | 只在本机对端上测试 |
| 只核对变化的部分 | 只做过实验，正式代码仍全部核对 |

## 测试没有覆盖的

- 八个会话同时满速传输。
- 程序恰好在 C++ 函数内部执行时被杀。
- 用旧版本程序打开新数据库。测试使用旧格式的样本，没有运行旧程序。
- 真实的断电。测试用强行结束进程代替。
