# Windows 移植：原生构建与网络

本页规定 libtorrent 桥在 Windows 上的构建方式、网络接口核对，以及代理模式下的证书校验。总体安排见[Windows 移植](../windows-port.md)。

## 原生桥

- **构建脚本**
  - Windows 只接受主机等于目标的 `x86_64-pc-windows-msvc`。
  - 要求在 VS 开发者环境中运行：`INCLUDE`、`LIB` 已设置，`cl.exe` 可用。
  - 生成器用 Ninja，VS 生成器不产生编译审计需要的 `compile_commands.json`。
  - 链接 `ito_lt.lib`、`torrent-rasterbar.lib`，以及系统库：
    - 上游无条件链接的 `bcrypt`、`mswsock`、`ws2_32`、`iphlpapi`、`crypt32`（`debug` 关键字只作用于其后的 `dbghelp`）；
    - `advapi32`，libtorrent 在没有 OpenSSL 时用其中的 CryptoAPI 计算哈希。
  - 不链接 libstdc++ 或 libc++。
- **Python 解释器**　Windows 上的 `python3` 可能命中应用商店的执行别名。三个补丁模块（Discovery、PeerRead、Handshake）和测试对端都使用构建脚本指定的解释器。
  - `build.rs` 在 Windows 上要求环境变量 `PYTHON3` 是解释器的绝对路径，不按名字查找；
  - 以 `-DPython3_EXECUTABLE=` 传给 CMake；
  - CMake 一律调用 `${Python3_EXECUTABLE}`。

  Unix 行为不变。
- **C 运行库**　不论 Cargo profile，都传入 `CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL`。从不使用 `/MDd`，因为 Rust 总是链接发布版 CRT。若决策改为静态运行库，Rust 与 CMake 同时切到 `/MT`，由审计核对两侧一致。
- **编译宏**　libtorrent 用目录作用域的 `add_definitions` 设置 `_WIN32_WINNT=0x0A00`，这个宏不会传给桥的目标。Boost.Asio 依据它选择实现，两侧不同会造成同名定义不一致。规定：
  - 在顶层 `CMakeLists.txt` 引入 libtorrent 之前，全局设置 `_WIN32_WINNT=0x0A00`、`WINVER=0x0A00`、`NOMINMAX`；
  - 编译审计要求 libtorrent、桥与测试对端的预处理宏完全一致。
- **警告参数**　桥按编译器区分：
  - MSVC 用 `/W4 /WX /permissive- /utf-8 /Zc:__cplusplus /bigobj`；
  - GCC、Clang 保持现有参数。
- **补丁**　被改写的上游文件中，`peer_connection.cpp`、`bt_peer_connection.cpp`、`peer_list.cpp` 没有 Windows 分支。`dht_tracker.cpp` 有 1 处、`session_impl.cpp` 有 10 处，都是错误码判断与头文件包含。生成的源码原样在 MSVC 上编译。另新增一处 Windows 补丁：
  - **内容**：上游在 IPv6 的 UDP 套接字（`udp_socket.cpp`）和监听套接字（`session_impl.cpp`）上设置 `PROTECTION_LEVEL_UNRESTRICTED`，允许经 Teredo 边缘穿越的入站。规定删除这两处，交给系统默认值。
  - **生成**：[dht_source.py](../../../tools/native/dht_source.py) 增加 `udp_socket.cpp` 的受检副本，替换未命中时构建失败。
  - **理由**：这与"公网自动映射保持关闭"一致，Ito 的地址表也把 Teredo 前缀归为保留地址。
  - **测试**：ctest 直接构造 `aux::udp_socket`，用它的 `get_option` 读回 `IPV6_PROTECTION_LEVEL`。监听套接字的那一处由生成器的替换断言保证。
- **ABI**　头文件只用定宽整数与 `enum`，不含 `long`、`bool`。在 MSVC 上运行现有的 ABI 布局示例。
- **测试对端**　`probe_seed`、`probe_client`、`probe_address` 等测试对端在 `probe/` 下加一层可移植接口：
  - 带偏移的读写；
  - 2^62 处的单字节锁；
  - 刷新与文件身份；
  - 用 `WSAPoll` 替代 `poll`。

  裸驱动与受管路径在各平台使用同一套存储语义。

  Windows 的 TCP 临时端口可能落在 UDP 保留段。需要同号端口的[回环测试](../../../native/ito-lt-sys/cpp/torrent/loopback/port.hpp)先让系统分配 UDP 端口，再试绑同号 TCP。释放两个临时套接字后，会话只尝试指定端口，竞争失败时拒绝启动。公网监听仍使用授权端口。
- **审计工具**　Windows 上使用随 MSVC 工具集分发的 `dumpbin`，版本随工具集固定：
  - `dumpbin /imports` 检查直接依赖，允许系统 DLL、UCRT 的 `api-ms-win-crt-*`、`VCRUNTIME140*.dll`、`MSVCP140.dll`；
  - `dumpbin /symbols` 与 `lib /list` 核对静态库符号和归档成员。逐个比对编译产物、两个静态库和 Rust 归档中的原生对象；
  - 对最终程序核对链接映射表、映像时间戳、可执行节地址和函数来源。只为受管目录查询放行 `shell32.dll` 和 `combase.dll`；
  - `compilation.py` 同时解析 cl 的 `/D`、`/I` 写法。
- **消毒器**　MSVC 的 AddressSanitizer 支持 x64，没有 UndefinedBehaviorSanitizer，UBSan 的取舍见[支持范围](../windows-port.md#目标)。Windows 的 ASan 通道：
  - 使用 `/fsanitize=address` 与 `/MD`，链接 `clang_rt.asan_dynamic` 运行库和配套的运行库桩。发布配置开启上游断言后，回溯还要链接 `dbghelp`；
  - 运行原生检查与契约测试。
- **调试信息与缓存**　设置 `CMAKE_MSVC_DEBUG_INFORMATION_FORMAT=Embedded`（`/Z7`）。ccache 不能缓存 `/Zi` 产生的 PDB。

## 驱动网络

- **接口核对**
  - **问题**：libtorrent 在 Windows 上把适配器的 `AdapterName`（GUID 字符串）填作接口名，而 `if_nametoindex` 接受的是 `ConvertInterfaceLuidToName` 那一套名称，两边对不上。
  - **改法**：Windows 分支直接调用 `GetAdaptersAddresses`：
    - 找到状态为 Up、单播地址表含全部授权地址的那一个适配器；
    - 该适配器的 `IfIndex`，以及非 0 的 `Ipv6IfIndex`，都必须等于授权索引。
  - **不升级 ABI**：微软文档不保证 `IfIndex` 与 `Ipv6IfIndex` 相等，不相等时直接判定未分配，沿用[当前 C ABI](../../../native/ito-lt-sys/include/ito_lt.h)。
  - **测试**：匹配逻辑抽成纯函数，用合成的适配器表做原生测试。
- **多播接口限制**
  - **做法**：Windows 接收端开启 `IP_PKTINFO`，经 `WSAIoctl` 取得 `WSARecvMsg` 后读取，每个数据报都要求附带 `IN_PKTINFO`，且 `ipi_ifindex` 等于打开时由本机地址解析出的接口索引。
  - **核对时机**：每次 `verify` 重新解析一次。地址迁到其他接口或消失时核对失败，撤销本地发现。
  - **丢弃规则**：其他接口的数据报丢弃，并计入本轮预算，与畸形数据报相同。截断的数据报同样丢弃。
  - **实现位置**：`ito-lt-sys` 的 Windows 多播模块。
- **端口复用**　本地发现接收端保留 `SO_REUSEADDR`：
  - 6771 是多个 BT 客户端共用的公认端口，独占会让其他客户端或 Ito 自己绑定失败；
  - BEP 14 只走多播，内容是未经信任的建议，每次拨号仍要单独受理，被抢绑只会损失建议。
- **端口独占**　TCP 监听、uTP 与 DHT 端口必须独占。上游对这些套接字设置 `SO_EXCLUSIVEADDRUSE`，但忽略设置失败。规定：
  - ctest 在 `aux::udp_socket` 上读回该选项；
  - 契约测试在会话监听期间以 `SO_REUSEADDR` 抢绑三个端口，必须全部失败；
  - 只测过同一账号。跨账号实测暂缓，见[完整宿主验收第 5 项](tests-and-acceptance.md#验收项)。
- **子进程继承**　Windows 构建使用[受检的 Boost.Asio 头文件副本](../../../tools/native/asio_source.py)，创建套接字时设置 `WSA_FLAG_NO_HANDLE_INHERIT`。核对编译器搜索顺序及实际依赖。[回归测试](../../../native/ito-lt-sys/tests/native/transport/inheritance.hpp)让子进程保持运行，检查父进程能重新绑定端口且对端已观察到连接关闭。
- **测试**　报文的接口判断用合成 `IN_PKTINFO` 做单元测试。[双网卡验收](tests-and-acceptance.md#补充验收)暂缓，多网卡隔离未经实测。

## 代理与证书吊销

**规定**（2026-12-23 经维护者确认）　代理模式使用只查缓存的 Windows 证书链引擎。保留系统信任根和服务器随握手提供的在线证书状态协议（OCSP）响应。不得联网查询 OCSP、下载证书吊销列表（CRL）或获取中间证书。直连与 Unix 保持原有行为。

**上游与补丁**　先向上游提交配置项，未合并前以受检补丁固定。上游已有[配置提案 #238](https://github.com/rustls/rustls-platform-verifier/pull/238)，尚未单独限制吊销查询。rustls-platform-verifier 0.7.1 只有内部测试根引擎启用了 URL 缓存限制，公开的附加根接口不能满足要求。保留[受检补丁](../../../adapters/ito-wintrust-sys/build.rs)，等上游同时满足系统信任、两类缓存限制及同一组测试后再移除。

**已实现**　[跟踪器](../../../adapters/ito-tracker/src/tls.rs)核对最终代理设置后才选择校验器。每次握手使用独立证书链引擎。系统缓存与对端提供的证书不足以建链时，拒绝公告。已验证两种配置顺序和[本机证书获取行为](../../../.agent/evidence/windows-proxy-tls.md)。

**宿主限制**　[代理网关整机出站验收](tests-and-acceptance.md#验收项)暂缓。Windows 宿主不得同时开放强制代理和 HTTPS 跟踪器。macOS 见 [Apple 证书校验出站核对](../mobile-and-desktop-checks.md#代理与证书检查)。
