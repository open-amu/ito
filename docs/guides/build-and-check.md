# 构建与检查

本页讲怎样编译 Ito、提交前运行什么检查，以及测试放在哪里。

## 只编译核心部分

不需要 libtorrent。准备好 rustup、C 编译器和 Python 3.11，然后：

```sh
rustup toolchain install
./tools/check.sh
```

Rust 版本由 [rust-toolchain.toml](../../rust-toolchain.toml) 固定。这一条命令依次检查代码风格、项目文档、工具自身的测试、数据库升级脚本、包之间的依赖、格式、Clippy、单元测试、文档和测试工程。任何一步失败都会停下。

在仓库里运行时，两个工作区共用[编译设置](../../.cargo/config.toml)。调试构建只对内嵌的 SQLite 库开启二级优化，保留调试断言和溢出检查。第一次编译这个库会多花一点时间。发布构建不受影响。

先运行一次 `cargo fetch --locked` 和 `cargo fetch --locked --manifest-path tests/Cargo.toml`，之后设置 `CARGO_NET_OFFLINE=true` 就可以断网运行。

Linux 和 macOS 上的 `check.sh` 把参数交给 [check.py](../../tools/check.py)。Windows x64 在 MSVC 开发者终端中运行 `python -X utf8 -B tools/check.py`，检查范围见 [Windows](../platforms/windows.md)。

## 编译 libtorrent 部分

Windows 11 x64 使用 MSVC 和 Ninja，见 [Windows 原生桥](../platforms/windows.md#原生桥)。以下命令适用于 macOS 和 Linux，需要 Git、curl、CMake 3.20 以上、Make 和 C++17 编译器。

```sh
python3 -B tools/native/fetch.py
./tools/check.sh native
```

第一条下载固定版本的 libtorrent 和 Boost，并核对摘要。下载一次后，编译不再需要网络，可以用 `fetch.py --offline` 确认齐全。第二条编译并运行原生测试和与本机对端的传输测试。

| 命令 | 用途 |
|---|---|
| `./tools/check.sh native --release` | 发布版 |
| `./tools/check.sh native --sanitizer address` | Linux 内存错误检查。受管配置和契约测试并行执行，两者都要通过。Windows 使用 `python -X utf8 -B tools/check.py native --release --sanitizer address` |
| `./tools/check.sh native --sanitizer undefined` | 检查未定义行为，只支持 Linux |
| `python3 -B tools/native/verify.py` | 只核对来源，不改动任何东西 |

编译前会核对子模块是否干净。有未提交的改动时会拒绝，不会替你覆盖。

## 改了什么，跑什么

| 改动 | 至少运行 |
|---|---|
| 核心包 | `cargo test -p <包名> --locked`，再跑 `tests/` 里对应的测试 |
| 数据库 | `cargo test -p ito-sqlite --locked` 和 `python3 -B tools/migrations/check_migrations.py` |
| 单个行为测试 | `cargo test --manifest-path tests/Cargo.toml --locked --test <名称>` |
| 下载后端或 C++ 桥 | `./tools/check.sh native`，涉及内存时加地址检查 |
| 联网 | 再加 `./tools/check.sh network wan`，只能在 Linux 上运行 |
| 只改文档 | `python3 -B tools/documents/check_documents.py`，检查链接、目录和篇幅，不用编译 |

推送前 `./tools/check.sh` 要在本机全部通过，持续集成会再跑一遍。它不包含 libtorrent 部分，改了那部分要另外运行。

## 测试放在哪里

| 位置 | 内容 |
|---|---|
| 各包 `src/` 里的 `tests` | 单个规则和函数 |
| [tests/contracts](../../tests/contracts) | 从外部看到的行为，把各层装配起来测 |
| [tests/faults](../../tests/faults) | 强行结束进程，再检查恢复结果 |
| [tests/platform](../../tests/platform) | 真实文件系统 |
| [native/ito-lt-sys/tests](../../native/ito-lt-sys/tests) | C++ 桥 |

`tests/` 是独立的工程。新增顶层测试文件时，要在 [tests/Cargo.toml](../../tests/Cargo.toml) 里登记。

隔离网络测试在没有外网的 Linux 网络空间里，用假的公网地址搭出完整的跟踪器、节点和网关，不会接触真实网络。

Linux 持续集成用 [remount.sh](../../tools/ci/remount.sh) 在 XFS、ext4 和 Btrfs 上检查重新挂载，需要管理员权限。核心检查还会在每种文件系统上[换容器恢复任务](../../tools/ci/container_restart.py)，并检查[交接锁后的写入](../../adapters/ito-volume-sys/tests/late-writes.c)。单独运行 `cargo test` 不会创建回环设备或容器。

解除回环设备关联时，最多用 10 秒等待设备事件处理完并[确认镜像已分离](../../tools/ci/loop_detach.py)。若关联仍在、编号已给其他镜像或结果不明，检查失败并保留测试目录。清理时不会再对这个编号发一次解除命令。

三个文件系统各用一台 Linux 虚拟机回放两个工作区的核心测试。在挂载前先编译好，挂载后只把测试数据放到卷上。三组都必须通过。

原生检查只编译一份，在同一台机器上依次挂载三种文件系统。每次重新挂载后先跑桥接层和驱动测试，再并行跑受管配置测试和跨层契约测试。两组各用自己的进程和临时目录，都结束后才卸载。任一组失败或发现被忽略的用例，整轮都不能通过。

## 持续集成

GitHub 上必须通过的结果只有 `CI result`。[工作流](../../.github/workflows/ci.yml)按改动范围分配检查。计划内的作业和必需步骤都要成功，缺少结果、取消或意外跳过都会失败。范围外的作业必须明确跳过。

草稿 PR 跳过全部 Apple 作业，仍按范围运行 [Windows 原生检查](../platforms/windows.md#持续集成)。PR 转为可审核后，以下 Apple 作业可并行运行。

| 作业 | 检查范围 |
|---|---|
| `Core (macOS)` | 每次检查两个工作区 |
| `Native (macOS, debug)` | 涉及原生代码时运行 `./tools/check.sh native` |
| `iOS and Apple platforms` | 涉及平台代码时构建 iOS 设备版平台库，并在 macOS 和模拟器上检查证书与钥匙串。涉及原生代码时链接 iOS 设备版引擎，并在模拟器上检查恢复 |

手动运行或推送到 `main` 时也按上述范围检查。需要原生检查时，另由 `Native (macOS, release)` 独立运行 `./tools/check.sh native --release`。

## 常见问题

- **普通编译没有 libtorrent**：正常。不打开 `native` 功能时只编译外壳。
- **`cargo clean` 之后要重新下载**：Boost 缓存在 `target/` 里，会一起删掉。没有另外保存的测量数据也在那里。
- **换了编译器却没有重新编译**：设置 `CC`、`CXX` 会触发重新配置，但在原路径替换编译器不会，要清理对应目录。
- **内存检查版和普通版**：使用不同的目录，不要混用产物。

更多见[故障排查](troubleshooting.md)。编写代码要遵守的约定见[开发规范](development-rules.md)。
