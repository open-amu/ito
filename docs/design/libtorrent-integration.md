# libtorrent 怎样接入

Ito 用 libtorrent 收发数据，但不让它决定文件写到哪里、什么算下完。本页讲两者怎样分工、有哪些线程，以及构建时怎样保证用的是同一份 libtorrent。

**对应代码**　Rust 一侧在 [ito-libtorrent](../../drivers/ito-libtorrent/src/backend.rs)，C++ 桥在 [ito-lt-sys](../../native/ito-lt-sys/src/lib.rs)，两边的接口是 [ito_lt.h](../../native/ito-lt-sys/include/ito_lt.h)。

## 分工

| 事情 | 谁负责 |
|---|---|
| 连接、协议、挑选下一个分片 | libtorrent |
| 打开、读写、关闭文件 | Ito。libtorrent 不知道文件路径 |
| 算校验值 | 桥里的磁盘线程。数据写入后从同一个文件读回来再算 |
| 哪些文件要下、能不能联网、能不能上传 | Ito |
| 恢复数据 | Ito 的数据库。不使用 libtorrent 的 resume 数据 |

用自己的文件读写，是因为一个任务的文件只能由它自己写，见[文件归属](file-ownership.md)。从文件读回再校验，是因为内存里的数据正确，不能说明磁盘上的也正确。

## 一个会话对应一个任务

每个任务使用独立的 libtorrent 会话，一个程序最多同时 8 个。这样一个任务出错或关闭时不影响别的任务，联网设置也可以分别收回。

会话先登记，再派发。登记只占一个名额，不碰文件，也不联网。等任务派发成功，会话才拿到打开好的文件。会话关闭后，它的编号不再使用。

## 线程

| 线程 | 做什么 |
|---|---|
| 宿主线程 | 调用 `pump` 查看进度、推动待办 |
| 属主线程 `ito-libtorrent` | 独占原始文件句柄和 libtorrent 句柄，负责读写、完整刷盘和核对 |
| Windows 刷盘线程 `ito-writeback` | 只用单独打开并核对过的句柄[提前刷盘](file-ownership.md#windows-上的提前写盘)，一次处理一个请求 |
| 磁盘通知线程 `ito-libtorrent-disk` | 发现有新的磁盘请求时叫醒属主线程 |
| 桥的磁盘线程 | 排队处理 libtorrent 的读写和校验，一次交给属主一个请求 |
| libtorrent 的网络线程 | 收发数据 |

属主线程自己会处理磁盘请求，所以宿主暂时不调用 `pump`，下载也能继续。宿主仍要定时调用，才能知道进度并完成暂停、改选等操作。

`TransferWaiter` 让宿主睡着等，有动静时被叫醒，最长等 25 毫秒。被叫醒只说明“去看看”，不说明发生了什么。不要空转，空转时每 GiB 消耗的 CPU 是等待方式的十几到几十倍，见[性能数据](../reference/performance.md)。

## 磁盘请求

- 一次请求最多 1 MiB，不跨分片。相邻的读或写会合并。
- 待完成的写入和校验达到 64 个时，网络一侧放慢接收，等这些请求全部完成或取消后再恢复。
- 校验时一边读下一兆，一边算上一兆，用两个 1 MiB 的缓冲。
- 分片校验失败，这一片重新下载。
- 取消时先收回交出去的请求，再等磁盘线程结束，最后释放内存。

libtorrent 会在内存里跳过它认为已有的数据。Ito 只承认自己写过并核对过的部分，未写过的区域即使读出了零也不算完成。

## 错误和丢失通知

- C++ 的异常不会越过桥，都变成错误码。指针只在一次调用内有效。
- libtorrent 的通知可能因为队列满而丢失。发现丢失后，先关闭传输，重新查询实际状态，再继续。不会根据“没有新通知”作判断。
- 桥和 Rust 两边的接口版本不一致时拒绝启动。版本号见[桥的头文件](../../native/ito-lt-sys/include/ito_lt.h)。

## 构建时的保证

- libtorrent 固定在 v2.0.16，作为子模块放在 `native/ito-lt-sys/vendor/libtorrent`，从不直接修改。
- 需要的几处改动在编译时生成到输出目录：查看握手中的连接（[handshake_source.py](../../tools/native/handshake_source.py)）、标记为上传而发起的磁盘读取（[peer_source.py](../../tools/native/peer_source.py)）、检查 DHT 的目标地址（[dht_source.py](../../tools/native/dht_source.py)）并丢弃过期查询的答复（[dht_transactions.py](../../tools/native/dht_transactions.py)）。上游代码对不上时编译失败。
- 来源、版本和摘要写在 [sources.lock](../../native/ito-lt-sys/sources.lock)，编译前逐一核对，不会使用系统里已安装的 libtorrent。
- 一个程序只能链接一份 libtorrent，检查脚本会核对符号和编译参数。
- 不使用 OpenSSL。HTTPS 只用于跟踪器，由 Rust 一侧处理。

不打开 `native` 功能时，整个工作区不需要 libtorrent 也能编译。

## 升级 libtorrent

升级会影响磁盘接口、通知和上面几处改动，要当作一次单独的改动：更新子模块和 `sources.lock`，确认几处改动仍能对上，两边接口有变化时提高版本号，再运行完整的原生检查和隔离网络测试。

## 想继续了解

- 不联网的测试：[contracts/libtorrent.rs](../../tests/contracts/libtorrent.rs)
- 与本机对端传输：[contracts/libtorrent_peer.rs](../../tests/contracts/libtorrent_peer.rs)
- 桥自己的测试：[native/ito-lt-sys/tests](../../native/ito-lt-sys/tests)
- 编译方法：[构建与检查](../guides/build-and-check.md)
