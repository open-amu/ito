# Ito

Ito 是一个用 Rust 写的下载引擎，供其他应用嵌入使用。目前支持 BitTorrent，由 libtorrent 收发数据。

它的重点是**出错时也不乱**：每个操作先记账再执行，每个文件同时只归一个任务，每段内容核对过才交出去。程序被强行结束后重新打开，会先弄清楚上次停在哪里，再继续。

## 能做什么

- 从种子文件下载，选择和改选文件，暂停、继续、移除。
- 边下边播，读取文件的任意一段。
- 做种，按上传量、比例或时长自动停止。
- 逐项打开联网能力：跟踪器、DHT、PEX、uTP、IPv6、监听、代理等，默认全部关闭。
- 崩溃恢复、数据库备份和还原。

macOS、Linux 和 Windows 11 x64（仅限本地 NTFS）可以使用。Android 和 iOS 还没有完成验收。只有 Rust 接口，没有发布版本，也没有命令行程序。各项能力和限制见[能做什么](docs/overview/capabilities.md)和[平台支持](docs/platforms/README.md)。

## 试着运行

需要 rustup、C 编译器和 Python 3.9 以上：

```sh
rustup toolchain install
./tools/check.sh
```

这会编译核心部分并运行全部检查。加上 libtorrent：

```sh
python3 -B tools/native/fetch.py
./tools/check.sh native
```

第二组还需要 Git、curl、CMake 3.20 以上、Make 和 C++17 编译器。详见[构建与检查](docs/guides/build-and-check.md)。

## 文档

从[文档目录](docs/README.md)开始，常用的几篇：

- [Ito 是什么](docs/overview/introduction.md)
- [接入宿主](docs/guides/embedding.md)
- [整体结构](docs/overview/architecture.md)
- [故障排查](docs/guides/troubleshooting.md)
- [路线图](docs/plans/roadmap.md)

应用可以依赖哪些事，见[Ito 的保证](docs/overview/guarantees.md)。编程助手请看 [AGENTS.md](AGENTS.md)。

## 代码在哪里

| 目录 | 内容 |
|---|---|
| `crates/` | 规则、接口、规划和执行，不依赖具体的数据库和下载后端 |
| `adapters/` | SQLite、文件系统、跟踪器、密钥 |
| `drivers/`、`native/` | libtorrent 后端和 C++ 桥 |
| `tests/` | 把各层装配起来的测试，含强行结束进程的测试 |
| `bench/`、`tools/` | 性能测量和检查脚本 |

## 许可

Ito 使用 Apache-2.0。libtorrent 使用 BSD-3-Clause，Boost 使用 BSL-1.0。
