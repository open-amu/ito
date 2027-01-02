# Kotlin SDK：接口

本页是接口的草案，还没有实现，名称可能变化。它直接对应 Rust 的[宿主接口](../host-interface/calls.md)，每个调用保证什么以那一页为准。总体安排见 [Kotlin SDK](../kotlin-sdk.md)。

## 基本接口

```kotlin
interface ItoClient {
    suspend fun info(): EngineInfo
    suspend fun add(id: HostTaskId, torrent: Torrent, options: AddOptions): Receipt
    suspend fun select(task: TaskId, files: FileChoice, expected: ControlVersion? = null): Receipt
    suspend fun pause(task: TaskId, expected: ControlVersion? = null): Receipt
    suspend fun resume(task: TaskId, expected: ControlVersion? = null): Receipt
    suspend fun remove(task: TaskId, expected: ControlVersion? = null): Receipt
    suspend fun configureTask(task: TaskId, edit: TaskEdit, expected: ControlVersion? = null): Receipt
    suspend fun recheck(task: TaskId): Receipt
    suspend fun files(task: TaskId): List<FileEntry>
    fun watch(): Flow<ListUpdate>
    suspend fun openReader(task: TaskId, file: FileId, timeout: Duration): PlaybackReader
}

interface PlaybackReader {
    suspend fun readAt(offset: Long, into: ByteArray, timeout: Duration): ReadStatus
    fun cancel()
}
```

| 调用 | 含义 | 应用要做的 |
|---|---|---|
| `info` | 版本、包含的后端、当前能用的能力 | 按结果决定显示哪些功能 |
| `add` | 返回时已经存盘 | 先把自己起的编号存好，不确定时用同一编号再调一次 |
| `select`、`pause`、`resume`、`remove` | 返回时意图已经存盘，不代表已经做完 | 从 `watch` 看实际状态 |
| `configureTask` | 一次提交一项[任务设置](../task-management.md)，包括[上传目标](../sessions-and-seeding/seeding.md#应用怎样使用) | 替换或删除跟踪器要核对版本 |
| `recheck` | 重新核对已下载的内容，见[受阻之后](../host-interface/unblocking.md#主动重新核对) | 从 `watch` 看进度 |
| `files` | 每个文件的名字、大小、进度和完整路径，见[保存的文件](../host-interface/saved-files.md#应用能拿到什么) | 只把下完的文件交给其他程序打开 |
| `watch` | 先给完整列表，再给变化的行 | 按任务编号覆盖 |
| `openReader` | 等到可以播放时返回 | 离开页面时取消并释放 |

## 用法

```kotlin
val torrent = Torrent.parse(bytes)
val film = torrent.files.first { it.path.last().endsWith(".mkv") }
val options = AddOptions(files = FileChoice.Only(listOf(film.id)))
val task = client.add(HostTaskId(row.uuid), torrent, options).task
client.watch().collect { update -> show(update) }
```

停止收集只结束这一次订阅，不影响下载。

备份、还原和整份配置的清点放在持有配置的对象上。[确认旧程序已退出](../host-interface/unblocking.md)和主动复检都按任务和当前授权办理，放在 `ItoClient` 上。

## Kotlin 这一层做什么

- 把阻塞调用放到工作线程，包成 `suspend` 和 `Flow`。协程取消时调用 Rust 的 `cancel`。
- **不做**重试、续期、保存编号、缓存列表和解析种子。发现缺少这类能力时，去改 `ito-profile`。
- 停止整个引擎是 `shutdown`，只有持有配置的一方能调用。生成的 `close()` 只释放一个引用，不代表引擎已经停下。

## 跨语言的规定

- 用 UniFFI 生成绑定，版本固定。Android 和桌面用它的 Kotlin 绑定，iOS 用 Swift 绑定，再实现 Kotlin 定义的接口并在启动时注入。
- 公共代码不直接引用 Swift 模块。
- 事件由应用拉取，可以取消，条数和字节都有上限。不从 Rust 回调进应用。
- 要主动释放，重复释放没有副作用，不依赖垃圾回收。
- 释放顺序：不接受新会话 → 取消等待 → 等正在返回的调用和读取结束 → 释放订阅、会话和原生对象。
- 位置和长度用非负的 64 位整数，检查溢出、越界和空范围。
- 播放数据写进应用提供的缓冲区，最多复制一次。UniFFI 0.33.0 为这种参数生成的 Swift 代码不能编译，动手时先试最新版本。仍不能编译时，iOS 改为由 Rust 返回一段自有数据，同样只复制一次。

## 兼容

- 同一个主版本只增加可选字段。遇到不认识的命令、权限或必需能力就拒绝执行。
- SDK、生成的代码和原生库作为一个整体升级和退回。

## 上游资料

- UniFFI：[版本记录](https://github.com/mozilla/uniffi-rs/blob/main/CHANGELOG.md)、[Kotlin 与 JNA](https://mozilla.github.io/uniffi-rs/latest/kotlin/gradle.html)、[对象释放](https://mozilla.github.io/uniffi-rs/latest/kotlin/lifetimes.html)
- Kotlin：[与 Objective-C、Swift 互相调用](https://kotlinlang.org/docs/native-objc-interop.html)
