# Windows

本页说明 Ito 在 Windows 上的现状。核心规则、SQLite、跟踪器和凭据已有本机测试，**还不能下载**。

**对应代码**　[ito-credentials/windows](../../adapters/ito-credentials/src/windows.rs)、[ito-tracker](../../adapters/ito-tracker/src/lib.rs)

## 已经验证

Windows 11 x64 上，`ito-domain`、`ito-ports`、`ito-engine`、`ito-runtime` 和 `ito-sqlite` 通过了 MSVC 编译、Clippy、测试与文档检查。持续集成的 `Core (Windows)` 对这五个包执行相同检查。完整测试工程依赖受管文件，仍在 Linux 和 macOS 上检查。

### 跟踪器与凭据

2026-12-22，在一台 Windows 11 家庭版 25H2 x64 上，用普通用户、开着 Defender 实时保护，对两个提交（`633fc10` 和 `3c8a41c`）各跑了一遍。结果相同：

| 项目 | 结果 |
|---|---|
| 编译 | MSVC 发布版通过，没有警告 |
| HTTPS 证书 | 有效证书通过。域名不符、过期、不受信任的证书都被拒绝，请求没有发出 |
| 保存密钥 | DPAPI 保存、并发写入、拒绝损坏或挪用的文件、强制结束后重开、更换密钥都通过 |
| 单元测试 | 跟踪器 48 项、凭据 13 项，没有失败和忽略 |
| 依赖 | 只用到系统 DLL 和 VC++ 运行库，运行库是动态链接 |

密钥绑定当前 Windows 用户。换用户，或把文件复制到别的电脑，都解不开。

持续集成每次也会在 Windows 上运行同样的入口，用来提前发现问题。它以管理员身份运行，不能代替真机结果。

## 还不能做

- SQLite 还缺 Windows 专用的目录权限、链接和落盘保证。
- 文件管理和 libtorrent 桥不支持 Windows。
- 因此下载、播放、做种、监听都不可用。

## 重新检查

在 x64 的 Visual Studio 开发者终端里，以普通用户运行：

```powershell
python -X utf8 -B tools/check.py
python -X utf8 -B tools/check.py platform x86_64-pc-windows-msvc --exercise
```

- 链接时报机器类型冲突：终端是 x86 环境，要换成 x64。
- 写入密钥前就报错：先看 Defender 保护历史有没有拦截临时文件，不要靠关闭防护来通过。
- 连接已关闭的本机端口，约 2 秒后才会被拒绝，这是正常现象。
- 路径过长或没有权限：把仓库放到短路径，避开同步盘和受控文件夹。

完整的移植安排见[Windows 移植](../plans/windows-port.md)。
