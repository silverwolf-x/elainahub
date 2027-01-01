# elainahub 总体规划

elainahub 是一个自己用的 AI 网关。它开一个端口，Claude Code、Codex、Gemini CLI 和其他工具接上就能用你所有的模型来源。一家不可用时自动换下一家。每次请求花了多少、为什么换、来回带了哪些头、服务器有没有偷换模型，都能看到。

**现在的状态：第一版已经做完。** 实现细节见 [docs/architecture.md](docs/architecture.md)。

| 文档 | 看什么 |
|---|---|
| 本文 | 决定、默认值、范围 |
| [docs/features.md](docs/features.md) | 每个功能的来源、位置和状态 |
| [docs/architecture.md](docs/architecture.md) | 模块、钩子、路由规则、渠道与账号、降智、存储、安全 |
| [docs/ci.md](docs/ci.md) | 构建和发布 |
| [docs/research/README.md](docs/research/README.md) | 调研与证据 |

## 框架图

```mermaid
flowchart LR
    c["Claude Code、Codex、其他客户端"] --> server["server：入口、鉴权"]
    server --> forward["forward：转发"]
    forward --> routing["routing：选账号、失败判定、粘性"]
    routing --> accounts["accounts：账号、冷却、登录"]
    forward <--> plugins["plugins：钩子"]
    forward --> up["上游渠道"]
    forward -. 入队 .-> store["store：写线程"]
    store --> db[("telemetry.db")]
    admin["admin：网页和托盘面板"] --> db
    admin --> config[("config.toml、secrets.dat")]
```

请求流程见架构文档第 9 节，依赖方向见 5.2，降智结构见 14.2。

## 1. 做成之后是什么样

1. 下载安装包或便携版，打开网页，添加渠道。
2. 把客户端的 Base URL 改成网关地址，填网关发的 API 密钥。网关不碰客户端的配置文件。
3. 账号额度用尽时自动切换到下一个，额度恢复后换回。
4. 请求页能看到每次尝试、网关自身耗时、四个方向的头，以及上游回报的模型是否一致。
5. 插件页可以启用和禁用每个插件。

## 2. 功能和它们的来源

不拿任何项目当底座，逐个拆出好功能自己实现。完整清单（来源行号、许可证、代价、位置、状态）见 [docs/features.md](docs/features.md)，只在那里维护。

## 3. 核实过的几件事

| 说法 | 核实结果 | 我们怎么做 |
|---|---|---|
| axonhub 的协议转换不错 | 覆盖面广，但会伪造思考签名；转换代码是 LGPL-3.0 | 学行为，在 `plugins/translate` 独立实现 |
| axonhub 网关耗时很长 | 部分请求属实，主因是攒住推理等签名，其次是数据库争用 | 见架构文档 15.1 |
| 有专门对付 Codex 降智的网关 | Codex Proxy RS 本身不检测，检测在第三方插件里 | 只取机制 |
| NSH 的编译很好 | NSH 是 Rust 界面框架，不是编译器 | 只用来写界面 |
| 防降智用最好的公开方案 | 最可靠的是比较请求模型和回报模型 | `model-check`、`codex-guard`、`model-fingerprint` |

## 4. 关键决定

| 决定 | 选择 | 理由 |
|---|---|---|
| 是否自研 | 自研小核心，协议转换也自己写 | 没有现成项目同时满足直通、按额度冷却、可插拔和低占用 |
| 语言 | Rust | 占用低 |
| 架构 | 小核心加固定钩子，每个功能一个 crate | 能单独去掉 |
| 插拔方式 | 运行时开关、编译进主程序、外部 DLL | 同一份源码 |
| 渠道 | 预设是数据文件 | 加厂商只加一个文件 |
| 同协议 | 字节直通 | 快，不破坏签名和缓存 |
| 存储 | SQLite，一个写线程 | 不需要外部服务 |
| 配置 | 单个 `config.toml` | 可手改，界面保存不丢注释 |
| 客户端配置 | 不写 | 只做网关 |
| 构建 | 全部在 GitHub Actions | 测的就是发布的 |

## 5. 默认选择

默认值以 `crates/base/src/config/mod.rs` 和 `crates/base/src/types.rs` 为准。

| 事项 | 默认 |
|---|---|
| 许可证 | MITNC-1.1（源码可见，见 [LICENSE](LICENSE)） |
| 监听地址 | `127.0.0.1:8417`，客户端必须带密钥 |
| 负载均衡策略 | 轮询 |
| 会话粘性 | 开，60 分钟 |
| 额度阈值 `quota_percent` | 95 |
| 空回复故障转移 `retry_empty` | 关 |
| 联网搜索故障转移 `retry_search` | 开 |
| 一个请求最多尝试 `max_tries` | 0，试完可用候选 |
| 首字超时、流中断超时 | 600 秒、180 秒 |
| 单渠道最大重试次数 `max_same_channel_retries` | 2 次 |
| 重试延迟 `retry_delay_ms` | 1000 毫秒 |
| 故障恢复等待 `recovery_timeout` | 300 秒 |
| 独立搜索单渠道、总时限 `search_timeout`、`search_total_timeout` | 60 秒、120 秒 |
| 往返头 | 记录，保留 14 天；不认识的头存原值 |
| 存储 | 明细 90 天，结论 365 天，上限 512 MB |
| 更新 | 正式版通道，自动检查 |
| 失败请求正文 | 保留 7 天（`bodies`） |
| 降智 | `model-check` 只提示；`codex-guard` 默认开，复测并优先用其他账号 |
| 订阅账号 | 支持 Codex、Claude 登录，风险见架构文档第 21 节 |

## 6. 范围

**已做**：Chat、Responses、Messages、Gemini 之间互转；六个页面，中英文；Windows 安装包和便携版，含托盘和托盘面板；费用统计；账号导入和多账号负载均衡。

**没做**：选路预告、加密备份、正文去重、Linux 和 macOS 版本、容器镜像。

**不做**：多用户、充值和按用户计费、语义缓存、指纹伪装。理由见架构文档第 23 节。

## 7. 实现状态

第一版已经做完。每个功能的做法和验收见 [docs/plans/](docs/plans/)，还没做的见 [docs/plans/91-backend-backlog.md](docs/plans/91-backend-backlog.md)。调研见 [docs/research/README.md](docs/research/README.md)。
