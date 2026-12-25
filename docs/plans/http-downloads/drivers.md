# HTTP 下载：各个后端的规定

本页规定每种后端怎样接入。总体安排见 [HTTP 下载和更多后端](../http-downloads.md)。

## 所有后端都要做到

- 能创建、查询、停止、列出任务，并且只写 Ito 指定的位置。
- 创建的答复丢失后能查到结果。查不到就停下来等，不再创建第二次。
- 分别报告“已接受”“已生效”“已停止写入”。
- 只声明测试过的能力。不能确认某一段内容是否正确时，不能声明支持边下边播。
- 每项能力都有成功和失败的测试样本。

增加后端通常只改适配器和装配。只有新增业务含义时，才改规则层和接口。

## 怎样选后端

先排除能力不够的，再按用户指定、来源偏好、当前负载和固定的编号顺序选。用户指定的用不了，就说明原因，不换别的。已经开始的任务固定在原来的后端。

| 要做的事 | 需要的能力 | 首选 |
|---|---|---|
| 下载 HTTP(S) 文件 | 限定输出位置、能识别和查询任务 | 内置 aria2 |
| 磁力链接，先选文件再下载 | 取得清单前不下载内容 | libtorrent |
| 边下边播 | 核对后按分片读取 | libtorrent |
| 长期做种 | 全部核对、控制上传、累计统计 | libtorrent |
| 管理已有服务 | 确认身份、有明确的操作权限 | 用户指定的服务 |

## 内置 aria2

- 使用 `libaria2`，版本固定。每个进程只有一个会话，由专用线程依次调用。
- 设置 `keepRunning=true`，并关闭它对系统信号的处理。它的事件循环一次可能等待约一秒，所以“已接受”和“已生效”的延迟要分开测量。
- 任务编号（GID）只当作线索，不能单独用来认领任务。一个任务可能派生出多个，都要记录。
- 传输完成和分享结束是两件事。
- 库接口没有命令行的 `pause-metadata` 保证，所以不用它处理“先选文件的磁力链接”。
- 需要多个会话或更强的隔离时，再放到单独的进程里。

## 续传的条件

以下都满足，才在原来的文件后面继续写：

- 确认是同一个资源，内容编码没有变。
- 有强校验标识（强 ETag），并且没有变化。
- 服务器返回 `206`，`Content-Range` 与请求的位置完全一致。

返回 `200`、标识变了或范围不对时，把旧的片段隔离，从头开始写新的临时文件。

## 连接已有的 aria2

- 只有用户明确添加的才连接，不猜测端口。
- 先核对身份，默认只读，再逐项授权。
- 远程的路径不当作本机路径使用。
- 连不上时显示离线，不在本机重新下载。

## Gopeed

- 随应用提供一个独立的 Go 辅助程序，通过私有管道通信。这个通信协议要由 Ito 实现，上游没有。
- 连接时核对协议版本、构建编号和本次启动的随机值。消息有长度上限和截止时间。
- 先解析得到有期限的预览，再用它创建任务。取消、过期或改选时释放预览。
- 第一版只支持任务管理、选择文件和查看上传，不支持边下边播。

## 上游资料

- aria2：[库的会话与事件循环](https://aria2.github.io/manual/en/html/libaria2.html)、[命令行与 RPC](https://aria2.github.io/manual/en/html/aria2c.html)
- Gopeed：[解析](https://gopeed.com/api-reference/tasks/resolve)、[创建](https://gopeed.com/api-reference/tasks/create-task)、[下载包](https://pkg.go.dev/github.com/GopeedLab/gopeed/pkg/download)
- HTTP：[If-Range](https://www.rfc-editor.org/rfc/rfc9110.html#section-13.1.5)、[范围请求](https://www.rfc-editor.org/rfc/rfc9110.html#section-14)
- OWASP：[防止访问内网地址](https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html)
