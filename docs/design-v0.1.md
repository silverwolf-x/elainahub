# elainahub v0.1 实现契约

**本文只记录 v0.1 已经写成的样子，不是依据。** 依据是 [PLAN.md](../PLAN.md)、[architecture.md](architecture.md) 和 [features.md](features.md)。两者不一致的地方都是 v0.1 的欠账，要按计划补回，只有用户后来明确提出的要求可以改计划。

## 1. 取舍

| 事项 | v0.1 的做法 | 理由 |
|---|---|---|
| 工程形状 | 一个 crate，按文件分模块 | 编译最快，边界靠模块可见性 |
| 平台 | Windows x64 | 目标就是 Setup 和便携版 |
| 存储 | 自有的追加写二进制日志，按天分文件 | 每条 O(1) 写入，没有索引和页开销，过期只删文件。不用 SQLite |
| 配置 | `config.json`，密钥用 DPAPI 加密 | 复用 serde_json，不加依赖 |
| 上游连接 | HTTP/1.1 连接池加 rustls | 没有队头阻塞，不引入 h2 |
| 界面 | WebView2 窗口装一个内嵌 HTML 文件 | 系统自带，不打包浏览器，不用前端框架 |
| 协议转换 | 不做，只做同协议直通 | 渠道的可用协议由自动发现得出 |

直接依赖只允许：tokio、hyper、hyper-util、http-body-util、hyper-rustls、rustls(ring)、bytes、serde、serde_json、memchr、windows、webview2-com。

**版本一律不锁。** Actions 只写大版本标签（例如 `actions/checkout@v7`），runner 用 `windows-latest`，Rust 用 `stable`。`Cargo.toml` 只写大版本（0.x 的库写到次版本），`Cargo.lock` 不提交，构建时取最新的兼容版本，不加 `--locked`。

## 2. 文件与所有者

| 文件 | 职责 |
|---|---|
| `src/main.rs` | 入口、参数、单实例、数据目录、启动网关线程、进窗口消息循环 |
| `src/shell.rs` | Win32 窗口、WebView2、托盘、关闭行为 |
| `src/config.rs` | 配置类型、读写（临时文件加改名）、DPAPI、快照与路由表 |
| `src/server.rs` | 监听、鉴权、分派到 proxy、admin、静态页 |
| `src/proxy.rs` | 转发循环、故障转移、流式旁路 |
| `src/upload.rs` | 请求体边收边发、换渠道重放、替换模型名、提前回响应时读完剩余部分 |
| `src/scan.rs` | 请求体顶层 `model` 增量定位、响应用量提取。不做 IO |
| `src/discover.rs` | 自动发现端点、模型、余额、隐藏提示词 |
| `src/health.rs` | 冷却、最近结果、额度。纯内存 |
| `src/admin.rs` | 管理 API |
| `src/store.rs` | 日志写线程、段文件编解码、统计 |
| `src/ui.html` | 界面，单文件，无外部资源 |
| `tests/flow.rs` | 端到端测试。全仓库测试不超过 4 个 |
| `examples/bench.rs` | 直连与经网关的延迟对比 |

库入口 `src/lib.rs` 导出除 shell、main 以外的模块。

## 3. 共享类型（`src/types.rs`，已写好，改动要先说明）

见源码。

## 4. 请求路径

```text
收请求 -> 鉴权 -> 由路径得协议 -> 边收请求体边找 model（找到即停，每个字节只看一次）
 -> 查路由表 HashMap<(协议, 模型), [候选]> O(1) -> 跳过冷却中的
 -> 替换模型名那几个字节（只在上游模型名不同时）-> 开始发送，请求体的其余部分边收边发
 -> 可重试的失败：记冷却，换下一个候选
 -> 2xx 或不可重试：头和正文分块原样转给客户端
 -> 流结束或客户端断开（Drop）：组装 Record，送入有界队列，满了丢弃并计数
```

- 路径到协议：`/v1/chat/completions` 是 Chat，`/v1/responses` 及其子路径是 Responses，`/v1/messages` 及其子路径是 Messages，`/v1beta/models/{模型}:{动作}` 是 Gemini。不带 `/v1` 的前三种也接受。`GET /v1/models` 由网关回答，形状同时满足 OpenAI 和 Anthropic。
- 网关密钥接受 `Authorization: Bearer`、`x-api-key`、`x-goog-api-key`、`?key=`。转发前全部删掉，按协议注入上游密钥：Messages 发 `x-api-key` 和 `Authorization`，Gemini 发 `x-goog-api-key`，其余发 `Authorization`。
- 删除逐跳头、`host`、`content-length`、`accept-encoding`。请求上游时要求 `identity`。
- 可重试：连接失败、401、402、403、408、429、5xx、404。最后一个候选的错误原样返回。400、413、422 不重试。
- 冷却：429 读 `retry-after`，没有就 30 秒。401、402、403 冷却 10 分钟。5xx 和连接失败按 5、15、60 秒递增，成功清零。全部在冷却时，仍尝试最早恢复的那一个。404 不冷却。
- 用量旁路：只保留响应正文的前 4 KiB 和后 16 KiB。结束时在里面找未转义的 `"usage":`、`"usageMetadata":`、`"model":`。不逐块解析 JSON。Messages 流的输入用量在开头，输出用量在结尾，要合并。
- 模型比对：去掉最后一个 `:` 或 `/` 之前的前缀再比较。响应模型以请求模型为前缀加日期后缀时算一致。不一致只标记，不干预。
- 计时：`gw_us` 是网关自己花的时间，包括找 model、选渠道和收到上游响应头到交给客户端，不含等客户端发请求体和等上游的时间。`ttft_ms` 和 `duration_ms` 从收到请求头开始算。
- 两端都设 `TCP_NODELAY`。连接池空闲 300 秒。启动和配置变更后，对启用的渠道预热一条连接。

## 5. 自动发现端点

输入地址和密钥，不要求用户选协议。

1. **归一化地址。** 去掉尾部斜杠和已知后缀（`/chat/completions`、`/responses`、`/messages`、`/models`、`/v1`、`/v1beta`）。没写协议时补 `https://`。
2. **找模型列表。** 依次试 `{base}/v1/models` 和 `{base}/models`，取第一个返回模型列表的。后者成功说明版本号已经在地址里，OpenAI 类端点的前缀就不加 `/v1`。
3. **免费探测。** 并发向四个端点 POST 空对象 `{}`。Messages 除 `{base}/v1/messages` 外再试 `{base}/anthropic/v1/messages`。
4. **判定。**

| 响应 | 结论 |
|---|---|
| 400、422，JSON 错误里提到缺少 `model`、`messages`、`input`、`contents`、`max_tokens` | 可用 |
| 404、405、501，或返回 HTML | 不可用 |
| 401 | 密钥无效，整个发现报错 |
| 其他（400 但没提字段、403、429、5xx、超时） | 存疑，进第 5 步 |

5. **真实确认。** 对存疑的端点发一次最小生成请求。2xx 算可用，4xx 算不可用并记下原因，其余算未知。
6. **隐藏提示词。** 对第一个可用端点发一次内容为 `hi` 的请求。输入用量（含缓存）超过 100 就记下 `hidden_tokens`，界面提示“上游注入了约 N token”。这一步同时得到首次延迟和响应模型。
7. **余额。** 依次试 `{base}/user/balance`（DeepSeek）和 `{base}/v1/usage`（sub2api）。失败不算错误，显示 N/A。额度百分比另从响应头被动读取：`anthropic-ratelimit-unified-5h-utilization`、`-7d-`、`x-codex-primary-used-percent`、`x-codex-secondary-used-percent`。

实测依据：某 sub2api 站点对前三种 `{}` 返回 400 `model is required`，对 Gemini 返回 400 `API key group platform is not gemini`，对不存在的路径返回 404。发送 "say hi" 计了 8976 个输入 token。

复杂度：探测请求数是常数，全部并发，耗时约为两次往返加一次生成。

## 6. 存储格式

文件 `log/YYYYMMDD.elog`（UTC），每个文件自带字典，互不依赖。

- 文件头：`ELOG` 加版本字节 1。
- 帧：varint 长度、负载、负载的 CRC-32 低 16 位。
- 负载首字节是类型。0 是字典项（字符串，编号按出现顺序递增）。1 是请求记录。
- 请求记录全部用 varint。时间存与上一条的毫秒差，可为负，用 zigzag。渠道、模型、错误码、头名、稳定的头值存字典编号。易变的头值（`date`、`cf-ray`、`nel`、`report-to`、`set-cookie`、名字含 `request-id` 或 `trace` 的，以及长度超过 64 的值）不进字典。`date`、`nel`、`report-to`、`set-cookie` 不存值。
- 写线程攒批：队列空闲或满 64 KiB 就写一次，最迟 1 秒。不逐条 fsync。
- 打开当天文件时顺序重放，重建字典和统计。遇到坏尾巴就截断到最后一个完好帧，并把截掉的字节数报给界面，不静默。
- 保留 30 天，启动和跨天时删旧文件。
- 写失败要计数并在界面显示，不影响转发。
- 目标：带头部时平均每条不超过 200 字节，不带头部不超过 40 字节。

## 7. 管理 API

前缀 `/api`，JSON。令牌每次启动随机生成，放在请求头 `x-elaina-admin`。页面从 `/#t=令牌` 取。`Host` 必须是 `127.0.0.1`、`localhost` 或 `[::1]`。带 `Origin` 时必须与 Host 同源。静态页 `GET /` 不含任何机密，不用令牌。

| 方法与路径 | 请求 | 响应 |
|---|---|---|
| GET `/api/state` | | `{version, listen, client_key, close_to_tray, uptime_s, dropped, write_errors, truncated_bytes, disk_bytes, channels:[ChannelView], stats:Stats}` |
| GET `/api/requests?limit=100&before=ID` | | `{items:[RequestView]}`，新的在前，内存里保留最近 1000 条 |
| POST `/api/discover` | `{base_url, key}` 或 `{id}`（重新发现，用已存的密钥） | `Discovery` |
| POST `/api/channels` | `{name, base_url, key, discovery}` | `{id}` |
| PATCH `/api/channels/{id}` | `{name?, enabled?, key?, models?, aliases?, discovery?, position?}` | `{}` |
| DELETE `/api/channels/{id}` | | `{}` |
| POST `/api/channels/{id}/reset` | | `{}`，清除冷却 |
| PATCH `/api/settings` | `{close_to_tray?, client_key?: "regenerate", listen?}` | `{restart_required}` |

错误统一为 `{error: "中文说明"}` 加 4xx 或 5xx。渠道顺序就是优先级。

ChannelView、RequestView、Stats、Discovery 的字段以 `src/types.rs` 的 serde 定义为准。密钥只返回末 4 位。

## 8. 窗口

- 双击图标：启动网关并打开窗口。已在运行时，把已有窗口带到前台。
- 点关闭：默认退出程序。设置里可改成“关闭后留在托盘”，此时销毁 WebView 以释放内存，网关继续运行。
- 托盘：左键打开窗口，右键菜单有“打开”和“退出”。
- 退出时先停止接收新连接，写完日志再结束。
- `--headless` 不开窗口，在标准输出打印地址和令牌。`--data 目录` 指定数据目录。
- 程序旁边有 `portable.txt` 时数据放在 `.\data`，否则放在 `%LOCALAPPDATA%\elainahub`。
- 默认监听 `127.0.0.1:8417`。端口被占用时弹出明确的错误，不静默换端口。
