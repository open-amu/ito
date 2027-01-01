# Ito 是什么

Ito 是一个用 Rust 写的下载引擎，供其他应用嵌入使用。它本身没有界面，也不是可以直接运行的程序。目前支持 BitTorrent，由 libtorrent 负责实际传输。

## 它解决什么问题

直接使用下载库，最难的往往不是下载，而是出错的时候：

- 点了“添加”，等待超时，到底有没有添加成功？再点一次会不会变成两个任务？
- 程序被强行结束，重开后哪些内容是真的下好了？
- 移除任务后，旧的下载还没停，新任务就开始写同一个文件，怎么办？
- 播放器读到一段全是零的内容，是文件坏了还是还没下到？

Ito 把这些情况当作主要工作来处理：每个操作都先记账再执行，每个文件同时只归一个任务，每一段内容都核对过才交出去。不能确定的时候停下来，不猜。

## 适合谁

适合需要在自己的应用里加入下载、边下边播和[上传](../design/seeding.md)的开发者。每个应用使用自己的一份 Ito，数据、文件和设置互不影响，用户不需要另外安装下载软件。

应用负责界面、用户身份、什么时候联网、怎样播放。Ito 负责任务、文件、恢复和核对。两边的分工见[接入宿主](../guides/embedding.md)。

## 现在做到了哪里

- BitTorrent 的下载、选择文件、边下边播和崩溃恢复都已在 macOS、Linux 和 [Windows 11 x64](../platforms/windows.md)（仅限本地 NTFS）上测试过。这些平台也测过[自行装配时的做种](../design/seeding.md#自行装配)。
- 完整接口由 Rust 提供，部分方法可[生成 Kotlin 和 Swift 代码](../../.agent/evidence/bindings.md)。尚未发布，接口可能变化。
- Android 和 iOS 还没有完成验收。
- 没有 HTTP 下载、远程控制和命令行程序。

详细清单见[能做什么](capabilities.md)和[平台支持](../platforms/README.md)，接下来的安排见[路线图](../plans/roadmap.md)。

## 接着读什么

- 想用它：[能做什么](capabilities.md) → [Ito 的保证](guarantees.md) → [接入宿主](../guides/embedding.md)
- 想改它：[整体结构](architecture.md) → [任务的一生](../design/task-lifecycle.md) → [构建与检查](../guides/build-and-check.md)
- 不认识某个词：[术语表](../reference/glossary.md)
