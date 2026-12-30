# Kotlin SDK：打包

本页规定应用怎样选择后端，以及构建工具怎样找到或编译对应的原生库。总体安排见 [Kotlin SDK](../kotlin-sdk.md)。下面的名称都是草案。

## 应用怎样写

```kotlin
ito {
    buildMode = BuildMode.PREBUILT
    drivers {
        libtorrent()
        aria2()
    }
    desktop {
        deployment = Deployment.MANAGED   // 使用随包提供的后台程序
        drivers { aria2Rpc() }
    }
}
```

- 外层写所有平台共用的后端，`desktop`、`android`、`ios` 里只写额外的。合并后去掉重复。
- 默认嵌入到应用进程，只有桌面能选后台程序。
- 一个应用的每个平台，只能由一个模块决定用哪些后端。
- 坐标先用 `io.github.open-amu`，插件叫 `io.github.open-amu.ito`，包名是 `io.github.openamu.ito`，版本是 `0.1.0-SNAPSHOT`。正式发布之前都可以改，只发布到本机目录。
- 第一版只有 `libtorrent()`。写了其他后端或后台程序时，构建失败并说明还不支持。

| 写法 | 编译开关 | 要求 |
|---|---|---|
| `libtorrent()` | `driver-libtorrent` | 包含 libtorrent |
| `aria2()` | `driver-aria2` | 包含 aria2 的库 |
| `aria2Rpc()` | `driver-aria2-rpc` | 只连接已有服务，不能包含 aria2 的库 |
| `gopeed()` | `driver-gopeed` | 带上对应版本的辅助程序，只限桌面 |

## 两种来源

- **预编译**（默认）：找一个后端、平台、架构和版本都完全一致的发布包。找不到就报错，列出要的组合和现有的组合。同时找到两个也报错。
- **源码**：必须明确选择。固定源码、工具链和依赖的版本，每个平台和组合用单独的输出目录，避免混入旧文件。

预编译只准备常用的组合，不准备全部，因为组合数随后端数量成倍增加。

## 构建时检查

- 清单记录版本、后端、平台、架构、文件名和 SHA-256。缓存里的文件也要核对。
- 平台不支持某个后端，缺少某个架构，出现重复的原生库，或者 SDK 与插件版本不一致，都让构建失败。
- 不用 `pickFirst` 掩盖重复的库。每个后端单独带一份引擎会造成同名冲突，所以每个平台的后端必须一起编译成一个库。

## 各平台的产物

| 平台 | 产物 | 要检查 |
|---|---|---|
| Android | AAR，按架构存放 `libito_ffi.so` | 混淆、依赖库、16 KiB 内存页 |
| 桌面嵌入 | JVM 绑定和 DLL、dylib 或 so | 加载、释放、签名、运行库 |
| 桌面后台程序 | 客户端和 `itod` | 能连接上，界面进程不再包含一份引擎 |
| iOS | 真机和模拟器的 XCFramework、Swift 适配 | 在 Xcode 里链接，启动时注入 |

iOS 只添加 Maven 依赖是不够的。优先由应用的共享模块提供一个很小的接口，不把整个 SDK 暴露给 Swift。

## 上游资料

- Kotlin：[多平台依赖](https://kotlinlang.org/docs/multiplatform/multiplatform-add-dependencies.html)、[发布多平台库](https://kotlinlang.org/docs/multiplatform/multiplatform-publish-lib-setup.html)、[构建原生框架](https://kotlinlang.org/docs/multiplatform/multiplatform-build-native-binaries.html)
- Gradle：[按属性选择产物](https://docs.gradle.org/current/userguide/variant_aware_resolution.html)
- Android：[AAR 结构](https://developer.android.com/studio/projects/android-library)、[16 KiB 内存页](https://developer.android.com/guide/practices/page-sizes)
- Cargo：[编译开关的合并](https://doc.rust-lang.org/cargo/reference/features.html#feature-unification)
