# 整体结构

本页讲代码分成哪几层、每个包负责什么，以及一次操作怎样穿过各层。第一次读代码可以从这里开始。

## 分层

```mermaid
flowchart TD
    H["宿主应用"] --> M["ito-profile 受管配置"]
    H --> R["ito-runtime 执行"]
    M --> R
    M --> E
    M --> P
    M --> D
    M --> S
    M --> F
    M --> N
    M --> T
    R --> E["ito-engine 规划"]
    R --> P["ito-ports 接口"]
    E --> P
    P --> D["ito-domain 规则"]
    S["ito-sqlite 数据库"] --> P
    F["ito-fs 文件"] --> P
    N["ito-tracker、ito-credentials"] --> P
    T["ito-libtorrent 下载后端"] --> P
    T --> L["ito-lt-sys 与 libtorrent 的桥"]
```

箭头表示“可以使用”。`ito-runtime` 通过 `ito-ports` 里的接口调用数据库和下载后端。`ito-profile` 可以把它和具体实现装配在一起，启用 `native` 后才引入 libtorrent。宿主也可以直接装配各个执行入口。

| 目录 | 包 | 负责什么 | 不能做什么 |
|---|---|---|---|
| `crates/` | `ito-domain` | 任务、选集、分享、联网的规则 | 读写文件、看时间、调用系统 |
| | `ito-ports` | 各种外部能力的接口 | 放具体实现 |
| | `ito-engine` | 根据事实算出“接下来该提交什么” | 直接执行 |
| | `ito-runtime` | 读事实、提交计划、调用后端、控制限额 | 重复写业务规则 |
| | [`ito-profile`](../../crates/ito-profile/src/lib.rs) | 装配受管配置的数据库、文件、凭据和下载后端 | 绕过执行入口直接改任务表 |
| `adapters/` | `ito-sqlite` | 保存一切记录 | 调用下载后端 |
| | `ito-fs`、`ito-volume-sys` | 文件归属、锁、磁盘识别 | |
| | `ito-winfs-sys` | Windows 句柄、文件权限、字节锁、命名流和目录刷新 | 处理网络接口 |
| | `ito-tracker`、`ito-credentials` | 跟踪器请求、来源加密 | |
| `drivers/` | `ito-libtorrent` | 把 libtorrent 变成符合接口的下载后端 | 决定输出路径、写任务表 |
| `native/` | `ito-lt-sys` | C++ 桥，隔离 libtorrent 的类型和异常 | |

允许的依赖写在 [architecture.json](../../tools/architecture/architecture.json)，检查脚本会拒绝多余的依赖。文件里还列着 `itod`、`ito-ffi`、`ito-aria2` 等尚未创建的包。

前三个包不依赖标准库，也不能使用 `unsafe`。这样规则可以单独测试，不需要数据库和网络。

## 一次操作怎样穿过各层

以移除任务为例：

1. 宿主调用 `Service::submit`。
2. `ito-runtime` 从数据库读出任务当前的事实。
3. `ito-engine` 用 `ito-domain` 的规则算出一份**提交计划**：新的状态、需要满足的条件和要留下的待办。
4. `ito-sqlite` 在一个事务里再次核对条件，通过后把状态、事件和回执一起写入。
5. 事务结束之后，`ito-runtime` 才调用下载后端发出停止。
6. 后端的答复再走一遍 2 到 4，写回数据库。

计划和执行分开，好处是：算计划时不会产生任何影响，过期的计划会在第 4 步被拒绝，重新算一次就行。

## 几条贯穿全部代码的约定

- 先提交，后调用。提交之后程序死掉，重开时知道有一件事没有结果。
- “没找到”不等于“没有”。
- 数据库事务里不调用后端、网络和文件。
- 已校验、已选中、可播放、可上传是四件不同的事，分别判断。
- 每一层只相信自己核对过的结果，不相信别人转述的状态。

## 其他目录

| 目录 | 内容 |
|---|---|
| `tests/` | 独立的测试工程，把各层装配起来，含强杀进程的测试 |
| `bench/` | 性能测量程序 |
| `tools/` | 检查脚本，入口是 [check.py](../../tools/check.py)，Unix 也可以用 [check.sh](../../tools/check.sh) |
| `limits/` | Rust 和 C++ 共用的上限值 |
| `.agent/` | 给编程助手看的英文资料：代码位置、规则、步骤和证据 |

## 接着读什么

按顺序读这几个文件，可以看完一次移除的全过程：[acceptance.rs](../../crates/ito-ports/src/acceptance.rs)、[service.rs](../../crates/ito-runtime/src/service.rs)、[commands/remove.rs](../../crates/ito-engine/src/commands/remove.rs)、[task/remove.rs](../../crates/ito-domain/src/task/remove.rs)、[commit.rs](../../adapters/ito-sqlite/src/commit.rs)、[control.rs](../../crates/ito-runtime/src/control.rs)。
