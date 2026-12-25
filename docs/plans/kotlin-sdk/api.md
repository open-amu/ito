# Kotlin SDK：接口

本页是接口的草案，还没有实现，名称可能变化。总体安排见 [Kotlin SDK](../kotlin-sdk.md)。

## 基本接口

```kotlin
interface ItoClient {
    suspend fun info(): EngineInfo
    suspend fun submit(command: Command): Receipt
    suspend fun receipt(requestId: RequestId): ReceiptLookup
    suspend fun operation(id: OperationId): Operation
    suspend fun snapshot(page: PageToken? = null): SnapshotPage
    fun watch(after: Cursor): Flow<ChangeBatch>
    suspend fun openPlayback(task: TaskId, file: FileId): Playback
    suspend fun close()
}

interface Playback {
    suspend fun setWindow(offset: Long, length: Long): WindowId
    suspend fun awaitRange(window: WindowId, range: ByteRange): ReadLease
    suspend fun release()
}
```

| 调用 | 含义 | 应用要做的 |
|---|---|---|
| `info` | 版本、包含的后端、当前能用的能力 | 按结果决定显示哪些功能 |
| `submit` | 返回时已经存盘 | 先保存请求编号，超时用原编号查询 |
| `receipt` | 找到、没有、已过期、数据库换过 | 没有找到不代表后端没做 |
| `operation` | 等待、执行、待核实、成功、失败、被取代 | 下载有没有完成要看任务状态 |
| `snapshot`、`watch` | 当前状态和之后的变化 | 处理重复和过期 |
| `openPlayback` | 打开播放 | 离开页面时释放 |

`close()` 只释放客户端和它的订阅、读取。停止整个引擎是另一个操作，只有持有引擎的一方能做。

## 简便写法

```kotlin
val engine = Ito.create { storageDirectory = downloadDir }
val task = engine.download { url = "https://example.com/video.mp4" }
task.progress.collect { println(it.downloadSpeed) }
```

发送之前先保存请求编号，收到回执后才返回任务。停止收集进度只结束这一次订阅，不影响下载。

## 跨语言的规定

- 用 UniFFI 生成绑定，版本固定。Android 和桌面用它的 Kotlin 绑定，iOS 用 Swift 绑定，再实现 Kotlin 定义的接口并在启动时注入。
- 公共代码不直接引用 Swift 模块。
- 事件由应用拉取，可以取消，条数和字节都有上限。不从 Rust 回调进应用。
- 要主动释放，重复释放没有副作用，不依赖垃圾回收。
- 释放顺序：不接受新会话 → 取消等待 → 等正在返回的调用和读取结束 → 释放订阅、会话和原生对象。
- 位置和长度用非负的 64 位整数，检查溢出、越界和空范围。
- 播放数据不经过普通的消息传递，避免反复复制。

## 兼容

- 同一个主版本只增加可选字段。遇到不认识的命令、权限或必需能力就拒绝执行。
- SDK、生成的代码和原生库作为一个整体升级和退回。

## 上游资料

- UniFFI：[版本记录](https://github.com/mozilla/uniffi-rs/blob/main/CHANGELOG.md)、[Kotlin 与 JNA](https://mozilla.github.io/uniffi-rs/latest/kotlin/gradle.html)、[对象释放](https://mozilla.github.io/uniffi-rs/latest/kotlin/lifetimes.html)
- Kotlin：[与 Objective-C、Swift 互相调用](https://kotlinlang.org/docs/native-objc-interop.html)
