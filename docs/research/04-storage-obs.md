# 04 存储、可观测性、成本核算、缓存

> **与最终方案的关系。** 结论被采纳。改动三处：上游和密钥改用字符串 ID；请求 ID 由 `毫秒 << 20` 改为 `<< 10`，否则超出 JavaScript 安全整数；首版只存失败请求的正文，CDC 去重推迟。 各仓库的 commit 见 [README.md](README.md)。

调研日期 2026-12-27，只读源码，未构建或运行任何参考仓库。路径相对于 各仓库根目录。标注约定：「自报」是项目自己的数字，未复测；「推断」是由代码推出；「摘要」是只看了搜索摘要、未读原文。

## 0. 结论
| # | 结论 | 对 elainahub 的影响 |
|---|---|---|
| 1 | 膨胀来自正文，不来自元数据 | 正文单独一个库文件，可整体删除 |
| 2 | gproxy、llmio、axonhub 各自实现 CDC 分块去重 | 采用 CDC + zstd，不做整行压缩 |
| 3 | 主流写法是有界队列、非阻塞入队、批量事务、丢弃计数 | 同样做法，另加「丢明细不丢用量」 |
| 4 | VACUUM 和单连接长事务是停机主因 | 禁止自动 VACUUM，只做小批增量回收 |
| 5 | 没有单一可信价格源 | CI 每日合并两个源，运行时只读精简产物 |
| 6 | OTel GenAI 约定仍会改名 | 内部字段自定，导出层单独映射 |
| 7 | 语义缓存对编码 agent 风险大于收益 | 不做，把精力放在上游 prompt cache |

## 1. 各项目对比
### 1.1 数据库与驱动
| 项目 | 数据库 | 驱动 | 关键设置 | 证据 |
|---|---|---|---|---|
| cpamp | SQLite | modernc（纯 Go） | WAL，`synchronous=FULL`，WAL 上限 256 MiB | `cpamp/apps/manager-server/go.mod:9`，`cpamp/apps/manager-server/internal/repository/sqlite/migrate.go:628`，`cpamp/apps/manager-server/internal/repository/sqlite/wal_maintenance.go:23` |
| GoModel | SQLite / PG / Mongo | modernc | WAL，单连接，cache 8 MiB，mmap 0，`auto_vacuum=INCREMENTAL` | `GoModel/internal/storage/sqlite.go:38`，`GoModel/internal/storage/sqlite.go:115` |
| axonhub | SQLite / PG 等（ent） | modernc | WAL，busy_timeout | `axonhub/go.mod:85`，`axonhub/internal/server/db/ent.go:103` |
| bifrost | SQLite / PG / ClickHouse | mattn（CGO） | WAL，NORMAL，busy 60 s，另有增量回收 | `bifrost/framework/go.mod:24`，`bifrost/framework/logstore/sqlite.go:34` |
| llmio | SQLite | glebarez（纯 Go） | 回滚日志模式，非 WAL | `llmio/go.mod:9`，`llmio/pkg/sqlitex/sqlitex.go:6` |
| octopus | SQLite / MySQL / PG | glebarez | WAL，NORMAL，mmap 256 MiB | `octopus/internal/db/db.go:89`，`octopus/internal/db/db.go:95` |
| gproxy | SQLite / PG / MySQL / libSQL | SQLx 分支 + SeaORM | 单连接池，组提交 | `gproxy/Cargo.toml:250`，`gproxy/crates/gproxy-seaorm/src/group.rs:39` |
| gpt-load | SQLite / MySQL / PG | glebarez | WAL，启动时回读校验 pragma | `gpt-load/go.mod:9`，`gpt-load/internal/storage/sqlite.go:205` |
| ccLoad | SQLite / MySQL / PG | modernc | WAL 可配，autocheckpoint 500，读写连接分开 | `ccLoad/go.mod:30`，`ccLoad/internal/storage/factory.go:520`，`ccLoad/internal/storage/factory.go:394` |
| new-api | SQLite / MySQL / PG / ClickHouse | glebarez | WAL，busy 30 s，`_txlock=immediate` | `new-api/go.mod:22`，`new-api/common/database.go:69` |
| aisix | 无本地请求库，用量发往控制面 | 无 | 有界内存队列 | `aisix/crates/aisix-server/src/telemetry.rs:93` |
| olla | 源码搜索未发现数据库 | 无 | 原子计数 | olla/readme.md:59（自报） |
| smg | 会话存储：内存 / PG / Redis / Oracle | tokio-postgres 等 | 不是请求日志 | `smg/crates/data_connector/README.md:45` |

**DSN 陷阱。**new-api 的注释指出，纯 Go 驱动会静默忽略 `_busy_timeout=` 写法，必须写 `_pragma=busy_timeout(N)`（`new-api/common/database.go:54`）。应照 gpt-load 的做法，启动后回读 pragma，不一致就拒绝启动。
### 1.2 写入路径、队列满与崩溃恢复
| 项目 | 写入方式 | 队列满 | 崩溃与退出 |
|---|---|---|---|
| gpt-load | 队列 4096，批 500，1 s；日志、汇总、幂等 journal 同一事务（`gpt-load/internal/requestlog/service.go:22`） | 丢弃，按原因计数（`gpt-load/internal/requestlog/service.go:257`）；正文另有 64 MiB 预算（`gpt-load/internal/requestlog/request_body.go:33`） | 退出时排空；`request_id` 防重复汇总 |
| GoModel | 默认缓冲 1000，5 s | 丢弃，Prometheus 按原因计数（`GoModel/internal/usage/logger.go:123`） | 退出时排空；崩溃丢未刷部分（推断） |
| bifrost | 队列 10000，批上限 1000 条或 300 MiB，5 s 兜底（`bifrost/framework/logstore/config.go:81`） | 丢弃并计数；瞬时故障重试 3 次（`bifrost/plugins/logging/writer.go:35`） | 关闭时最多排空 30 s |
| ccLoad | 缓冲 1000，批 100，1 s，最多写 2 次（`ccLoad/internal/config/defaults.go:145`） | 非阻塞分支（`ccLoad/internal/app/log_service.go:235`） | 关闭通道后刷出 |
| gproxy | 每次交换一个写任务；用量直接等组提交 | 捕获用**无界** channel（`gproxy/crates/gproxy-core/src/store_observer.rs:86`），慢盘时内存无上限（推断） | 失败只记日志（`gproxy/crates/gproxy-core/src/store_observer.rs:148`） |
| llmio | 响应前同步写日志，锁冲突时重试 | 无队列 | 启动时把遗留 `running` 行标为 error（llmio/docs/db-busy-lock-fix.md 第 4.4 节） |
| new-api | `RecordConsumeLog` 直接落库（`new-api/model/log.go:395`） | 无队列；失败只记日志 | 未见恢复逻辑 |
| axonhub | 创建请求时分块写入（`axonhub/internal/server/biz/request.go:494`） | 未见队列（推断） | 未深入 |
| cpamp | 从 CLIProxyAPI 的用量队列拉取，默认每批 100（`cpamp/apps/manager-server/internal/config/config.go:231`） | 上游队列保留期内可补拉 | `event_hash` 唯一约束去重（`cpamp/apps/manager-server/internal/repository/sqlite/migrate.go:662`） |
| octopus | 只定时写汇总；请求明细仅在内存 | 完成记录保留 50 条（`octopus/internal/relay/state.go:64`） | 明细全丢，汇总丢一个周期 |
| aisix | 队列 16384，5 s，批次 ID 去重 | 丢弃并告警；注释记录 1024 时丢过 793 条（自报） | 重试窗口 30 min |

**组提交值得借鉴。**gproxy 不等待凑批：上一事务运行期间排队的任务一起提交，空闲时单请求只付一次事务（`gproxy/crates/gproxy-seaorm/src/group.rs:19`）。
### 1.3 表结构、汇总、保留、正文、脱敏
| 项目 | 请求表 | 汇总 | 保留 | 正文 |
|---|---|---|---|---|
| gpt-load | `request_logs` + 尝试表 + 正文表，互斥 token 列，nano-USD 整数（`gpt-load/internal/storage/models/request.go:4`） | 小时，永久保留 | 明细可配，journal 35 天（`gpt-load/internal/requestlog/retention.go:18`） | 单独表，上限 256 KiB，按 key 开启 |
| GoModel | `request_logs`（JSON data 列）+ 尝试表 + `usage`（`GoModel/internal/requestlog/store_sql.go:64`） | 无独立汇总表（未见） | 日志 30 天，用量 90 天（`GoModel/.env.template:678`，`GoModel/.env.template:769`） | 每个正文上限 1 MB |
| bifrost | 超宽单表，正文列内联（`bifrost/framework/logstore/tables.go:397`） | PG 物化视图 | 默认 365 天（`bifrost/framework/logstore/cleaner.go:17`） | 可转对象存储，表内留 2 KB 摘要 |
| llmio | `chat_logs` + `chat_ios` | 未见 | 可配 | CDC 块表 + 256 KiB 组压缩 |
| gproxy | 上下游记录、事件、`usage_records` 分表，互不外键（`gproxy/crates/gproxy-store/src/entity/usage/usage_record.rs:2`） | 未见 | 正文默认 7 天且 2 GiB（`gproxy/crates/gproxy-store/src/capture/retention.rs:15`） | FastCDC + zstd-3，头部按哈希去重 |
| axonhub | request + execution + usage_log | 未见 | 按资源类型分别设天数 | 32 KiB 以上分块，可外置文件或 S3 |
| ccLoad | `logs`（11 个索引）+ `debug_logs`（`ccLoad/internal/storage/schema/tables.go:225`） | 分钟桶列 | 日志 7 天，调试 2 分钟（`ccLoad/internal/config/defaults.go:85`） | 独立表 |
| cpamp | `usage_events` | 多张小时立方表 | 有归档流程 | 不存 |
| octopus | 无 | 总、日、小时、Key | 永久 | 仅内存 |
| new-api | `logs`，杂项放 `other` JSON | 数据导出表 | 未深入 | 未见 |

脱敏：gproxy 在入队前就替换密钥，压缩线程只看到已脱敏字节（`gproxy/crates/gproxy-core/src/store_observer.rs:194`）。aisix 按名单清理 URL 查询参数（`aisix/crates/aisix-obs/src/genai.rs:65`）。
### 1.4 CDC 去重的证据
编码 agent 每轮重发完整历史，第 N 轮正文几乎包含第 N-1 轮。llmio 在一份 12,483 行的生产库副本上的结果（自报，llmio/docs/db-compression-phase0.md）：

| 指标 | 值 |
|---|---|
| 原始请求正文 | 5.64 GiB，平均每行 474 KiB |
| 唯一内容，未压缩 | 192 MiB（30 倍） |
| 实际落库（256 KiB 组） | 60.9 MiB（94.9 倍） |
| 写入开销 | 1.18 ms/行 |
| 随机读 P95 | 22.6 ms（热缓存） |

| 实现 | 块大小 | 哈希 | 组织 | 许可证 |
|---|---|---|---|---|
| gproxy（`gproxy/crates/gproxy-store/src/capture/storage.rs:225`） | 2 / 8 / 32 KiB | 带租户密钥的 BLAKE3 | 每块一行 | **AGPL-3.0** |
| axonhub（`axonhub/internal/server/biz/request_body_chunks.go:39`） | 4 KiB 到 64 KiB | SHA-256 | 每块一行，消息边界感知 | Apache-2.0 |
| llmio | 平均约 4 KiB | SHA-256 截断 128 位 | 块合并成组再压缩 | MIT |

## 2. 成本与故障案例
| # | 问题 | 要点 |
|---|---|---|
| 1 | https://github.com/maximhq/bifrost/issues/9738 | `logs.db` 三个月 38.4 GB，保留删行后文件不缩。当前源码已加增量回收 |
| 2 | https://github.com/maximhq/bifrost/issues/4838 | 8.4 GB 库，筛选项接口 82 s |
| 3 | https://github.com/looplj/axonhub/issues/3141 | 90 GB 库自动 VACUUM，请求全部挂起，WAL 约 64 GB |
| 4 | https://github.com/looplj/axonhub/issues/2292 | 迁移重建表时报 `database or disk is full`，无法启动 |
| 5 | https://github.com/looplj/axonhub/issues/3145 | 约 500 个外置正文合计约 700 MiB |
| 6 | https://github.com/looplj/axonhub/issues/2567 | 空载内存峰值 200 MB |
| 7 | https://github.com/QuantumNous/new-api/issues/6805 | 并发结算触发 SQLITE_BUSY，继而事务嵌套错误 |
| 8 | https://github.com/QuantumNous/new-api/issues/4266 | 同类锁冲突最终让请求返回 403 |
| 9 | https://github.com/QuantumNous/new-api/issues/7657 | 正常重启未排空在途结算，账目缺口 |
| 10 | https://github.com/BerriAI/litellm/issues/37007 | 无分页的日志接口读 11 万行，4 GiB 容器 OOM |
| 11 | https://github.com/BerriAI/litellm/issues/44589 | 请求按容量清理，例子是 180 GB 降到 20 GB |
| 12 | https://github.com/router-for-me/CLIProxyAPI/issues/6993 | 关闭日志后仍落盘大于 1 MiB 的正文，约 17 GB/天 |
| 13 | https://github.com/router-for-me/CLIProxyAPI/issues/7946 | 大上下文流式下内存约 2.3 GB，被 OOM 杀死 |
| 14 | https://github.com/Wei-Shaw/sub2api/issues/6382 | WS 历史多次深拷贝且无上限，768 MiB 限额下 OOM |
| 15 | https://github.com/router-for-me/CLIProxyAPI/issues/9231 | 单个 192 MiB 请求把进程峰值推到 618 MiB |

**锁泄漏的机理。**回滚日志模式下 COMMIT 返回 BUSY 时事务仍然打开，Go 的 `database/sql` 会把该连接放回池中，之后整库锁死，只能重启（llmio/docs/db-busy-lock-fix.md 第三节，自报且有复现）。WAL、单写线程和 `BEGIN IMMEDIATE` 可以避开。

**增量回收的陷阱。**llmio 测得每次调用只放一页（`llmio/service/storage.go:47`）。bifrost 的注释给出原因：该语句每返回一行释放一页，必须把结果读完（`bifrost/framework/logstore/rdb.go:5980`）。两者是否为同一原因属推断。

**写放大（摘要）。**avibe PR #5636 称 16.6 GiB 库 10 小时内插入 0.41 GiB，物理写 24.38 GiB，约 60 倍。索引多、提交频繁是主要因素，因此本方案只建两个部分索引。

## 3. 价格与成本
### 3.1 数据源（2026-12-27 实测下载）
| 项 | LiteLLM | models.dev | OpenRouter | genai-prices |
|---|---|---|---|---|
| 许可证 | MIT（`enterprise/` 目录除外） | MIT | API，条款未核实 | MIT |
| 规模 | 7,919 条，6.79 MB | 330 家，10,871 个模型，7.52 MB，传输压缩后 620 KB | 496 个模型，约 1 MB | 34 家，1,285 个模型，精简版 244 KB |
| 更新 | 该文件最近 100 次提交跨约 9 天 | 仓库最近 100 次提交跨约 1.5 天 | 实时 | `data.json` 最近一次提交 2026-07-25 |
| 条件请求 | 未测 | ETag 有效，实测返回 304 | 未测 | 未测 |
| 缓存读 / 写 | 有 / 有 | 有 / 有 | 有 / 有 | 有 / 有 |
| 1h 写 | 361 条 | **无** | 42 条 | 未见 |
| 12h 写 | 76 条 | 无 | 未见 | 未见 |
| batch / flex / priority | 有 | 无 | 未见 | 未见 |
| 上下文分层 | 200k、272k 等专用键 | `tiers` 数组 | `overrides` | `tiers` 数组 |

在 Anthropic、OpenAI、Google 三家的 93 个同名模型上比较 LiteLLM 与 models.dev：输入价 88 个一致、5 个不同，输出价 87 / 6，缓存读 67 / 5，缓存写 37 / 0。所列差异都在 Gemini：

- `gemini-3.6-flash`：官方页写明 2026-12-31 前 $0.75，2027-01-01 起 $1.50（https://aistudio.google.com/docs/pricing）。LiteLLM 是现价，models.dev 已是未来价。
- `gemini-2.5-pro`：LiteLLM 和 genai-prices 为 1.25 / 10，models.dev 为 1.5 / 7.5。官方价未核实。

**选择：LiteLLM 为主，models.dev 校验并补充元数据。**主因是只有 LiteLLM 同时覆盖 1h、12h、batch 和分层。

反方意见：ccLoad、octopus、gpt-load 都以 models.dev 为源（`octopus/internal/price/price.go:18`，`ccLoad/internal/zaiauth/constants.go:34`），结构更规整，provider 身份也更清楚。如果只用 5m 缓存、不用 batch，models.dev 单源就够。
### 3.2 官方计费规则
| 厂商 | `input_tokens` 含缓存吗 | 写入倍率 | 读取倍率 |
|---|---|---|---|
| Anthropic | **不含**，总输入 = input + read + creation | 5m 1.25 倍，1h 2 倍 | 0.1 倍；Opus 5.5/5.6、Sonnet 5.5/5.6 为 0.05 倍；Fable、Mythos 5.1/5.2 为 0.025 倍 |
| OpenAI | **含**，普通输入 = input - cached - cache_write | GPT-5.6 起 30m 1.25 倍，12h 2.5 倍；更早模型不加价 | 多数 0.1 倍，部分 0.05 倍 |

来源：https://platform.claude.com/docs/en/build-with-claude/prompt-caching ，https://developers.openai.com/api/docs/guides/prompt-caching
### 3.3 反复出现的错误
| 错误 | 证据 |
|---|---|
| 两种 input 语义混用，出现重复计费或负成本 | https://github.com/BerriAI/litellm/issues/27745 （开启缓存后成本为负） |
| Anthropic 日志只记未命中部分，统计漏掉缓存 | https://github.com/QuantumNous/new-api/issues/7290 |
| 流式 `message_delta` 与 `message_start` 合并时，5m 与 1h 重复计 | https://github.com/QuantumNous/new-api/issues/7777 ，https://github.com/Wei-Shaw/sub2api/issues/6125 |
| 缓存写入完全未计费 | https://github.com/QuantumNous/new-api/issues/6353 |
| 长上下文分层没有作用到缓存读 | https://github.com/Wei-Shaw/sub2api/issues/2293 |
| 取消的流记为 0 token | https://github.com/maximhq/bifrost/issues/9219 |
| 写死 1h 倍率 | gpt-load 固定为 5m 价的 8/5（`gpt-load/internal/pricing/quote.go:13`）；对 Anthropic 正确，不能套到 OpenAI 12h |
| reasoning 在 output 之外再计一次 | gproxy 明确要求各计费量互斥（`gproxy/crates/gproxy-store/src/entity/pricing/metric.rs:4`） |

正确做法有两种：gpt-load、gproxy 先归一成互斥数量再乘价格；GoModel 保留原始字段，用每家映射表标注是否已含在基数里（`GoModel/internal/usage/cost.go:203`）。建议前者，归一逻辑只在协议适配层出现一次。

## 4. OpenTelemetry GenAI
- 约定已迁到独立仓库 `semantic-conventions-genai`，v0.1.0 发布于 2026-11-21，文档状态为 **Development**。
- v0.1.0 含破坏性变更，来源为该仓库 CHANGELOG：

| 旧名 | 新名 |
|---|---|
| `gen_ai.usage.cache_creation.input_tokens` | `gen_ai.usage.cache_write.input_tokens` |
| `gen_ai.client.token.usage` | `gen_ai.client.inference.operation.input_tokens` 与 `…output_tokens` |
| `gen_ai.client.operation.duration`（推理） | `gen_ai.client.inference.duration` |
| `gen_ai.client.operation.time_to_first_chunk` | `gen_ai.client.inference.time_to_first_chunk` |

- 其他常用属性：`gen_ai.operation.name`、`gen_ai.provider.name`、`gen_ai.request.model`、`gen_ai.response.model`、`gen_ai.usage.input_tokens`（指标定义写明含缓存）、`gen_ai.usage.output_tokens`（含 reasoning）、`gen_ai.usage.cache_read.input_tokens`、`error.type`。服务端指标：`gen_ai.server.time_to_first_token`、`gen_ai.server.time_per_output_token`。

| 项目 | 导出方式 | 依赖 |
|---|---|---|
| aisix | OTLP HTTP/JSON，手写编码，明确不带 gRPC（`aisix/crates/aisix-obs/src/otlp_http_sink.rs:44`） | 复用 reqwest |
| bifrost | 插件，gRPC 与 HTTP（`bifrost/plugins/otel/go.mod:11`） | OTel SDK |
| GoModel | trace 与 metric，gRPC 与 HTTP（`GoModel/go.mod:49`） | OTel SDK |
| axonhub | 仅 metric（`axonhub/go.mod:70`） | OTel SDK |
| smg | trace，tonic（`smg/model_gateway/Cargo.toml:143`） | tonic |

其余项目在搜索范围内没有发现 `gen_ai.*`。aisix 仍按 v1.41.1 的旧名输出。SDK 的二进制体积和内存代价没有测量。

**建议：**默认不编入或默认关闭，照 aisix 的方式做 HTTP/JSON。属性名集中在一张映射表，注明约定版本。单用户看内置面板就够，OTLP 只服务已有后端的人。

## 5. 精确缓存与语义缓存
| 实现 | 匹配方式 | 依赖 |
|---|---|---|
| bifrost | 先哈希后向量；**带工具的请求只做精确匹配**（`bifrost/docs/features/semantic-caching.mdx:57`） | 向量库必需，语义模式另需 embedding |
| GoModel | 除最后一条用户消息外全部精确匹配（`GoModel/internal/responsecache/semantic.go:293`），默认阈值 0.92 | qdrant、pgvector、pinecone、weaviate |

| 错误命中证据 | 数字 | 性质 |
|---|---|---|
| https://github.com/maximhq/bifrost/issues/7501 | 默认阈值 0.8，66% 的近似问题答错 | issue 标题，自报 |
| https://github.com/maximhq/bifrost/issues/9734 | 只差 schema、top_k 等参数时返回错误缓存 | issue |
| MeanCache（arXiv 2403.02694） | 700 个新问题中 GPTCache 误答 233 个 | 摘要 |
| InstCache（arXiv 2411.13820） | GPTCache 约 30% 命中不匹配，提高阈值无改善 | 摘要 |

判断：编码 agent 每轮正文都不同，答案取决于工具结果和文件状态，错误命中会直接改坏代码。bifrost 文档也说明，语义未命中要额外付一次 embedding，通常几十到几百毫秒。

**上游 prompt cache 的收益更大。**公开的 Claude Code 缓存读占比约 84% 到 92%（摘要，多为网关厂商数据）。按 Opus 5.6 价格（输入 4、读 0.2、写 5 美元/百万）计算，假设 90% 读、8% 写、2% 未命中：0.9×0.2 + 0.08×5 + 0.02×4 = 0.66 美元，比全价 4 美元低 83.5%。占比是假设，不是实测。

| 手段 | 理由 |
|---|---|
| 默认逐字节透传正文，不重排 JSON | 命中要求前缀完全一致 |
| 会话粘住同一账号 | 换账号通常丢缓存（推断） |
| 故障切换前考虑缓存损失 | 切换后要重付写入价 |
| 不自动改写 `cache_control` | 断点最多 4 个，回看最多 20 个位置 |
| 面板显示「缓存断裂」事件 | 命中骤降多由工具定义或系统提示变化引起 |

精确缓存也默认不做。唯一合理场景是 `/models` 和 `count_tokens` 之类的幂等调用，用小型内存表即可。

## 6. 单用户需要的指标
| 指标 | 定义 | 注意 |
|---|---|---|
| TTFT | 收到请求到首个内容 token | 首个 SSE 事件常不是内容，两者分开；重试时间计入 |
| tokens/s | output_tokens ÷ 首末 token 间隔 | 不用总耗时做分母；太短的输出不计 |
| 缓存命中率 | read ÷ (uncached + read + write) | 按 token 加权，不按请求 |
| 成本 | 已定价总额，并列显示未定价请求数 | 未知价格存 NULL，不存 0 |
| 网关附加延迟 | 发往上游前的本地耗时 | 自查低延迟目标 |
| 丢弃数 | 正文、明细分别计数 | 非零要在面板可见 |

错误分类参考 gpt-load 的约束枚举（`gpt-load/internal/storage/models/request.go:92`），建议取值：`rate_limit`、`quota_exhausted`、`auth`、`model_unavailable`、`bad_request`、`context_too_long`、`upstream_5xx`、`network`、`timeout_ttft`、`timeout_idle`、`stream_broken`、`client_cancel`、`convert`、`internal`。

## 7. 推荐方案
### 7.1 文件划分
| 文件 | 内容 | `synchronous` | 丢失后果 |
|---|---|---|---|
| `core.db` | 配置、凭据、OAuth token | FULL | 刷新令牌轮换后若丢失，账号可能掉线（推断） |
| `telemetry.db` | 明细、汇总、价格版本 | NORMAL | 断电丢最近几次提交 |
| `bodies.db` | 正文块 | NORMAL | 可直接删除，不影响运行 |
### 7.2 DDL：telemetry.db
```sql
CREATE TABLE price_version (
  id INTEGER PRIMARY KEY, provider TEXT NOT NULL, model TEXT NOT NULL, effective_from_ms INTEGER NOT NULL,
  source TEXT NOT NULL,            -- litellm | models.dev | override
  rates TEXT NOT NULL CHECK (json_valid(rates)), -- pico-USD/token, tiers, modes
  UNIQUE (provider, model, effective_from_ms, source));
CREATE TABLE request (
  id INTEGER PRIMARY KEY,          -- (unix_ms << 20) | seq
  duration_ms INTEGER NOT NULL, ttft_ms INTEGER, gen_ms INTEGER, -- NULL: no token seen; gen = first to last token
  client TEXT NOT NULL, session TEXT, protocol_in TEXT NOT NULL, protocol_out TEXT,
  model_req TEXT NOT NULL, model_up TEXT, model_served TEXT, -- asked, sent, named by the response
  provider TEXT, account_id INTEGER, stream INTEGER NOT NULL CHECK (stream IN (0,1)), effort TEXT,
  status INTEGER NOT NULL,         -- HTTP status sent to the client
  outcome TEXT NOT NULL CHECK (outcome IN ('ok','error','canceled','incomplete')),
  err_class TEXT, err_msg TEXT,    -- redacted, at most 512 bytes
  attempts INTEGER NOT NULL DEFAULT 1,
  in_uncached INTEGER NOT NULL DEFAULT 0 CHECK (in_uncached >= 0),
  in_cache_read INTEGER NOT NULL DEFAULT 0 CHECK (in_cache_read >= 0),
  in_cache_write INTEGER NOT NULL DEFAULT 0 CHECK (in_cache_write >= 0),
  cache_write_ttl TEXT CHECK (cache_write_ttl IS NULL OR json_valid(cache_write_ttl)), -- [[ttl_s,tokens]]
  out_tokens INTEGER NOT NULL DEFAULT 0 CHECK (out_tokens >= 0),
  out_reasoning INTEGER NOT NULL DEFAULT 0, -- subset of out_tokens
  usage_state TEXT NOT NULL CHECK (usage_state IN ('complete','partial','missing','na')),
  cost_nano INTEGER,               -- NULL: unpriced, never 0
  price_id INTEGER REFERENCES price_version(id), extra TEXT CHECK (extra IS NULL OR json_valid(extra)));
CREATE INDEX request_err ON request (err_class, id) WHERE outcome <> 'ok';
CREATE INDEX request_session ON request (session, id) WHERE session IS NOT NULL;
CREATE TABLE attempt (
  request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  provider TEXT NOT NULL, account_id INTEGER, model_up TEXT NOT NULL, status INTEGER, err_class TEXT,
  duration_ms INTEGER NOT NULL, upstream_request_id TEXT, PRIMARY KEY (request_id, seq)) WITHOUT ROWID;
CREATE TABLE usage_hourly (        -- hour = unix_ms / 3600000; account_id 0: none
  hour INTEGER NOT NULL, provider TEXT NOT NULL, account_id INTEGER NOT NULL, model TEXT NOT NULL, client TEXT NOT NULL,
  n INTEGER NOT NULL, n_err INTEGER NOT NULL, n_unpriced INTEGER NOT NULL,
  n_no_detail INTEGER NOT NULL,    -- detail row dropped, usage kept
  in_uncached INTEGER NOT NULL, in_cache_read INTEGER NOT NULL, in_cache_write INTEGER NOT NULL,
  out_tokens INTEGER NOT NULL, out_reasoning INTEGER NOT NULL, cost_nano INTEGER NOT NULL,
  ttft_sum_ms INTEGER NOT NULL, ttft_n INTEGER NOT NULL, gen_sum_ms INTEGER NOT NULL, gen_tokens INTEGER NOT NULL,
  PRIMARY KEY (hour, provider, account_id, model, client)) WITHOUT ROWID;
```
### 7.3 DDL：bodies.db
```sql
CREATE TABLE chunk (
  id INTEGER PRIMARY KEY, hash BLOB NOT NULL UNIQUE CHECK (length(hash) = 16),
  last_day INTEGER NOT NULL,       -- newest day of any body that uses it
  raw_len INTEGER NOT NULL, codec INTEGER NOT NULL, data BLOB NOT NULL); -- codec 0 raw, 1 zstd
CREATE INDEX chunk_gc ON chunk (last_day);
CREATE TABLE body (                -- no FK: request lives in another file
  request_id INTEGER NOT NULL, kind INTEGER NOT NULL, -- 0 client req, 1 upstream req, 2 response
  day INTEGER NOT NULL, state INTEGER NOT NULL,       -- 0 full, 1 truncated, 2 dropped
  raw_len INTEGER NOT NULL, manifest BLOB,            -- varint chunk ids, in order
  PRIMARY KEY (request_id, kind)) WITHOUT ROWID;
CREATE INDEX body_day ON body (day);
```

块回收不用引用计数：某块被当天正文再次使用时，把 `last_day` 更新到当天，每块每天最多写一次。清理时按同一截止日删除 `body` 和 `chunk`。

**已验证（SQLite 3.55.0，内存库，合成数据）：**
- 两份 DDL 均可执行；10 万行合成明细平均 269 字节/请求，含两个索引。每天 1,000 次请求约 98 MB/年。
- 最近列表、按会话、按错误类型查询和按时间删除均走主键或索引（最近列表是主键倒序扫描，遇 LIMIT 即停）。
- 块回收模拟 60 天，每天清理后剩余块与所需块完全一致。

**未验证：**真实磁盘上的写放大和提交延迟，以及自己语料上的去重率。
### 7.4 Pragma
```sql
PRAGMA auto_vacuum = INCREMENTAL;   -- 必须在建表前
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;        -- core.db 用 FULL
PRAGMA busy_timeout = 5000;
PRAGMA foreign_keys = ON;
PRAGMA cache_size = -4096;          -- 4 MiB
PRAGMA mmap_size = 0;               -- 不让映射计入 RSS
PRAGMA temp_store = MEMORY;
PRAGMA journal_size_limit = 16777216;
PRAGMA wal_autocheckpoint = 1000;
```

启动时逐项回读，不符就报错退出。驱动：Rust 用 rusqlite（bundled）放在专用线程；Go 用 modernc，避免 CGO 交叉编译。
### 7.5 写入流程
1. 请求结束时生成一条记录，非阻塞放入有界队列（4096 条）。请求路径不碰数据库。
2. 正文先脱敏，再进入单独队列，按字节限额 32 MiB。
3. 写线程取走已排队的全部记录，最多 256 条；空闲时最多等 1 s。一个 `BEGIN IMMEDIATE` 事务写入明细、尝试和汇总增量。
4. 正文在后台做 CDC、哈希、zstd，再写 `bodies.db`。响应只存拼好的最终结果，不存 SSE 分片。
5. 压力处理按顺序降级：先丢正文（`state=2`），再丢明细。丢明细时把用量并入内存汇总表并累加 `n_no_detail`，成本总额不丢。
6. 写失败：退避重试 3 次，仍失败则保留内存汇总、增加错误计数并在面板显示。不允许静默忽略。
7. 正常退出最多排空 5 s。崩溃最多丢约 1 s 已完成记录和在途请求。断电时 WAL + NORMAL 还可能丢上次检查点后的提交，但库保持一致。

核心路径：入队 O(1)；提交一批 n 条为 O(n log N)；分块对正文长度 L 为 O(L) 时间，内存受字节限额约束。
### 7.6 保留与回收
| 数据 | 默认 |
|---|---|
| 请求明细、尝试 | 90 天 |
| 小时汇总 | 永久 |
| 正文 | 7 天且不超过 1 GiB，先到为准 |
| 失败请求正文 | 建议默认只留失败请求；全量由用户打开 |

- 每小时小批删除，每批最多 500 行，批间让出写线程。
- 随后做 `incremental_vacuum`，每批目标不超过 50 ms，并把结果行读完。
- 完整 VACUUM 只提供手动命令，先检查磁盘空间。
### 7.7 价格流程
1. GitHub Actions 每日拉取两源，只保留用户关心的厂商，统一成整数 pico-USD/token。
2. 校验规则：两源差异超过 1%、单日涨跌超过 50%、缓存读价高于输入价时，标为冲突，不自动发布该条。
3. 人工覆盖文件优先级最高，支持 `effective_from`，用来处理 Gemini 这类定日调价。
4. 产出精简 `prices.json`。二进制内嵌一份，运行时每日用 ETag 更新，失败沿用旧版。
5. 计价时把结果四舍五入到 nano-USD 并记下 `price_id`。改价后只重算明细仍在的请求，不改历史汇总，除非用户明确要求。
6. 订阅账号同样显示等价 API 成本，但标为「估算」。
### 7.8 各主要选择的反方意见
| 选择 | 反对理由 | 回应 |
|---|---|---|
| SQLite | 单写者，大库分析慢 | 单用户写入量低，长期查询走汇总。需要分析时可导出 Parquet |
| 三个文件 | 跨文件不能共用事务和外键 | 正文本就可丢；请求 ID 是唯一关联 |
| CDC 去重 | 比 zstd 整行复杂；一块损坏影响多条正文 | 三个项目独立采用，收益在一个数量级以上。首版可先只存失败请求的 zstd 正文，确认需要再上 CDC |
| `synchronous=NORMAL` | 断电丢数据，cpamp 选了 FULL | cpamp 从队列拉取、以账目为主；本库可丢数秒，凭据库仍用 FULL |
| 队列满丢明细 | 事后无法排查该请求 | 用量仍保留，丢弃数可见。阻塞请求违背低延迟目标 |
| 整数 ID 含时间 | 时钟回拨会冲突 | 生成器取 max(当前, 上次)，单调递增 |
| LiteLLM 为主 | 社区维护，键名随意，文件大 | 只在 CI 解析，并与第二源比对 |
| 不做语义缓存 | 放弃重复问答的节省 | 主要负载是编码 agent；以后可作为独立模块加入 |
| OTLP 默认关闭 | 接入现有监控多一步 | 约定仍在改名，默认开启只会增加维护 |

## 8. 未核实
- 各项目自报数字未复测，OTel SDK 体积和内存未测量。
- 标为「摘要」的论文、博客和 PR 未读原文。
- OpenRouter 数据的使用条款未核实。
- gemini-2.5-pro 官方现价未查到。
- new-api、axonhub 的写入是否在部分路径异步执行，未逐条追踪。
- claude-code-hub、9router 等不在本任务名单内，未查。
