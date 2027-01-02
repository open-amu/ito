# Ito 文档

这里说明 Ito 现在是什么样、怎样使用和修改。只写已经实现的情况，将来的安排都在“计划”里。

第一次来，从 [Ito 是什么](overview/introduction.md)开始。

## 想了解什么，看哪一篇

| 我想…… | 看这里 |
|---|---|
| 知道 Ito 能不能满足需要 | [能做什么](overview/capabilities.md)、[Ito 的保证](overview/guarantees.md)、[平台支持](platforms/README.md) |
| 把 Ito 放进自己的应用 | [接入宿主](guides/embedding.md) |
| 看懂代码结构 | [整体结构](overview/architecture.md)、[任务的一生](design/task-lifecycle.md) |
| 编译和跑测试 | [构建与检查](guides/build-and-check.md) |
| 写代码、提交和评审要遵守什么 | [开发规范](guides/development-rules.md) |
| 查一个错误 | [故障排查](guides/troubleshooting.md)、[错误与限制](reference/errors-and-limits.md) |
| 知道有多快 | [性能数据](reference/performance.md) |
| 知道接下来做什么 | [路线图](plans/roadmap.md) |
| 查一个词的意思 | [术语表](reference/glossary.md) |

## 全部目录

### 总览

- [Ito 是什么](overview/introduction.md)：解决什么问题，适合谁
- [能做什么](overview/capabilities.md)：功能、没有的功能和限制
- [Ito 的保证](overview/guarantees.md)：应用可以放心依赖的事，以及不保证的事
- [整体结构](overview/architecture.md)：分层、每个包的职责、一次操作怎样走完

### 设计

一篇讲一个主题，说明现在怎样工作、为什么这样。

- [任务的一生](design/task-lifecycle.md)：从添加到移除
- [调整下载任务](design/task-management.md)
- [数据怎样保存](design/storage.md)：数据库、授权、备份、升级
- [文件归属](design/file-ownership.md)：保存目录、独占和放开
- [导出副本和删除数据](design/export-and-delete.md)
- [选择文件](design/file-selection.md)：选择和改选
- [崩溃恢复](design/crash-recovery.md)：程序被强行结束之后
- [播放](design/playback.md)：边下边播
- [上传与做种](design/seeding.md)：什么时候上传，什么时候停
- [联网](design/networking.md)：逐项打开、地址检查、代理、监听
- [来源与凭据](design/sources-and-credentials.md)：跟踪器网址、加密和密钥
- [快照与订阅](design/subscriptions.md)：界面怎样不漏变化
- [运行与关闭](design/running-and-shutdown.md)：限额和正常退出
- [libtorrent 怎样接入](design/libtorrent-integration.md)：分工、线程、构建

### 指南

- [接入宿主](guides/embedding.md)
- [构建与检查](guides/build-and-check.md)
- [开发规范](guides/development-rules.md)
- [故障排查](guides/troubleshooting.md)
- [性能测试](guides/performance-testing.md)
- [受管配置的开销](guides/profile-measurements.md)
- [准备性能参考机](guides/reference-machine.md)

### 平台

- [平台支持](platforms/README.md)
- [macOS 与 iOS](platforms/apple.md)
- [Windows](platforms/windows.md)
- [Android](platforms/android.md)

### 参考

- [术语表](reference/glossary.md)
- [能力清单](reference/capability-list.md)：每项能力测到什么程度
- [性能数据](reference/performance.md)
- [错误与限制](reference/errors-and-limits.md)

### 计划

- [路线图](plans/roadmap.md)
- [受管配置](plans/managed-profile.md)：[分层、接口和命名](plans/managed-profile/design.md)、[推动与关闭](plans/managed-profile/driving.md)、[保存元信息](plans/managed-profile/metainfo.md)、[编号与退出证明](plans/managed-profile/identity-and-exit.md)
- [任务状态](plans/task-status.md)
- [边下边播时的重复下载](plans/playback-cancels.md)
- [宿主接口](plans/host-interface.md)：[调用与规定](plans/host-interface/calls.md)、[保存的文件](plans/host-interface/saved-files.md)、[受阻之后](plans/host-interface/unblocking.md)、[重新打开](plans/host-interface/reopening.md)、[找到对端](plans/host-interface/network.md)
- [种子导入与大分片](plans/import-limits.md)
- [会话、排队和做种](plans/sessions-and-seeding.md)：[直接播放已下完的文件](plans/sessions-and-seeding/direct-playback.md)、[排队和分配](plans/sessions-and-seeding/queueing.md)、[做种会话](plans/sessions-and-seeding/seeding.md)、[一次选很多文件](plans/sessions-and-seeding/many-files.md)
- [监听、uTP 和 IPv6](plans/listening-and-ipv6.md)
- [任务管理](plans/task-management.md)
- [移动端引擎](plans/mobile-engine.md)
- [Windows 移植](plans/windows-port.md)：[打开、加锁与权限](plans/windows-port/files-and-locks.md)、[身份、落盘与数据库](plans/windows-port/identity-and-durability.md)、[原生构建与网络](plans/windows-port/native-and-network.md)、[测试与真机验收](plans/windows-port/tests-and-acceptance.md)
- [磁盘支持](plans/volume-support.md)：[三个等级的规定](plans/volume-support/levels.md)
- [各平台待验收项目](plans/mobile-and-desktop-checks.md)
- [导出和删除文件](plans/export-and-delete.md)
- [HTTP 下载和更多后端](plans/http-downloads.md)：[各个后端的规定](plans/http-downloads/drivers.md)、[更换后端](plans/http-downloads/switching.md)
- [Kotlin SDK](plans/kotlin-sdk.md)：[接口](plans/kotlin-sdk/api.md)、[打包](plans/kotlin-sdk/packaging.md)
- [后台程序和远程管理](plans/background-and-remote.md)：[后台程序](plans/background-and-remote/local-service.md)、[远程管理](plans/background-and-remote/remote-access.md)、[多台设备](plans/background-and-remote/several-machines.md)
- [发布](plans/release.md)

## 其他资料

- [.agent](../.agent/INDEX.md)：给编程助手看的英文资料，包括代码地图、规则、测量记录和各项决定的原因。

## 怎样维护

- 改了行为，在同一次改动里更新对应的页面。
- 一件事只写在一个地方，别处用链接。
- 每篇不超过 150 行，计划不超过 100 行。新页面要加进上面的目录。改完运行 `python3 -B tools/documents/check_documents.py`。
- 说明页里不写阶段编号、修改经过和“以后再做”。
- 计划固定五节：目标、不做什么、步骤、完成标准、当前状态。做完后把结论写进说明页，再删除计划。
