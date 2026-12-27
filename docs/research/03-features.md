# 03 功能盘点与控制面体验（个人用户视角）

> **与最终方案的关系。** 结论大部分被采纳。改动两处：配置格式用 TOML，不用 YAML，因为 TOML 有能保留注释的编辑库。Codex 供应商 ID 固定为 `elainahub` 并不能保住旧会话，默认接法改为保留内置 `openai` 供应商。 各仓库的 commit 见 [README.md](README.md)。


> 调研日期 2026-12-27。只读研究，没有构建或运行任何参考仓库。源码路径都相对 各仓库根目录。
> 标记：**●** 源码或路由可证；**○** 只见于 README 或文档（自述）；**–** 用 rg 未找到（不等于一定没有）；**?** 未核实。
> 「推断」和「建议」是我的判断，不是事实。

## 0. 结论先行

1. **功能不缺，缺的是取舍。** 13 个项目合起来几乎覆盖所有想得到的功能。痛点集中在协议保真、故障转移和额度可见性，不在功能数量（第 3 节）。
2. **场景路由不必再猜。** Claude Code 在 `CLAUDE_CODE_GATEWAY_HINT_HEADERS=1`（v2.1.273+）时会发送 `x-claude-code-request-class: main|subagent|workflow|compaction|auxiliary`。13 个仓库里，只有 9router 用它做路由，而且只给 compaction 换模型（`9router/src/sse/handlers/chat.js:39-47`）；CPA 只负责转发或补默认值。全类别路由是 elainahub 最便宜的差异化点。
3. **`/v1/models` 要一个地址返回三种形状**：Anthropic、OpenAI（附 OpenRouter 扩展字段）、Codex catalog。CPA 和 sub2api 都按请求特征分流，客户端因此能自动发现模型。
4. **配置用「文件为真，数据库只存运行数据」**。GoModel 的分层加只读标记，配上 ccx 的原子写、备份和热重载，是最好的组合。
5. **UI 选 Svelte 5 静态产物，由 Actions 构建后 embed。** GoModel 的整个控制台压缩包只有 0.6 MB，而且它已经规定控制台只在 CI 里构建。
6. **请求重放是空白。** 没有找到任何项目提供真正的一键重放，sub2api 做过又删了。
7. **先不做**：多租户计费、支付、签到、几百家供应商目录、指纹伪装、必须依赖 Postgres 或 Redis。

## 1. 功能矩阵

缩写：CCR = claude-code-router v3，ccs = cc-switch，oct = octopus，9r = 9router，cch = claude-code-hub，meta = metapi，gpl = gpt-load，GoM = GoModel，CPA = CLIProxyAPI，s2a = sub2api，napi = new-api。cpamp 是 CPA 的面板，数据面能力等同 CPA，标为「经 CPA」。

### 1.1 入站协议与端点

| 端点 | CCR | ccs | oct | 9r | ccx | cch | meta | cpamp | gpl | GoM | CPA | s2a | napi |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `/v1/messages` | ● | ● | ● | ● | ● | ● | ● | 经 CPA | ● | ● | ● | ● | ● |
| `count_tokens` | ● | – | – | ● | ● | ● | ● | 经 CPA | ● | ● | ● | ● | – 已注释 |
| `/v1/chat/completions` | ○ | ● | ● | ● | ● | ● | ● | 经 CPA | ● | ● | ● | ● | ● |
| `/v1/responses` | ○ | ● | ● | ● | ● | ● | ● | 经 CPA | ● | ● | ● | ● | ● |
| `/responses/compact` | ? | ● | – | ● | ● | ● | ● | 经 CPA | ● | ● | ● | ● | ● |
| Responses WebSocket | ? | ● | – | – | ● | ○ 有模块 | ● | 经 CPA | ● | ? | ● | ● | ● |
| `/alpha/search`（Codex） | ? | ● | – | ? | ? | ? | ? | 经 CPA | ● | ? | ● | ● | ● |
| Gemini `v1beta` | ○ | ● | – | ● | ● | ● | ● | 经 CPA | ● | ● | ● | ● | ● |
| embeddings | ? | – | – | ● | ● | ● | ● | 经 CPA | ● | ● | – | ● | ● |
| images | ? | ● | – | ● | ● | ● | ● | 经 CPA | ● | ● | ● | ● | ● |
| audio | ? | – | – | ● | – | ● | – | 经 CPA | ● | ● | ● | ● | ● |
| rerank | ? | – | – | – | – | ? | ● | – | ● | – | – | ? | ● |
| realtime | ? | – | – | – | – | ? | – | 经 CPA | ● | ● | ● | ● | ● |

证据：
- CCR `claude-code-router/packages/core/src/gateway/http/request-handler.ts:266`（count_tokens），其余协议来自 README。
- ccs `cc-switch/src-tauri/src/proxy/server.rs:326-450`。`/v1/responses` 的 GET 就是 WebSocket 握手。
- oct `octopus/internal/server/handlers/relay.go:16-24`，`model.go:52`。
- 9r `9router/src/app/api/v1/` 目录下的路由文件。
- ccx `ccx/backend-go/main.go:826-850`。
- cch `claude-code-hub/src/app/v1/_lib/proxy/{remote-compaction,endpoint-family-catalog}.ts`（count_tokens 在 `:95`，embeddings 在 `:286`），WebSocket 模块在 `_lib/responses-ws/`。
- meta `metapi/src/server/routes/proxy/`。
- gpl `gpt-load/internal/execution/bifrost/executor.go:1058-1142`，`gateway/handler.go:491`。
- GoM `GoModel/internal/server/http.go:558-652`。
- CPA `CLIProxyAPI/internal/api/server_routes.go:72-158`。
- s2a `sub2api/backend/internal/server/routes/gateway.go:215-537`。
- napi `new-api/router/relay-router.go:78-151`，count_tokens 注释掉的位置在 `:95-96`。

### 1.2 路由、账号与成本

| 能力 | CCR | ccs | oct | 9r | ccx | cch | meta | cpamp | gpl | GoM | CPA | s2a | napi |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 模型别名或映射 | ● | ● | ● | ● | ● | ● | ● | ● | ● | ● 最佳 | ● | ● | ● |
| 场景路由 | ● 规则 | – | – | ● compaction、能力分层 | ○ 上下文过滤 | – | – | – | ? | ○ | – | – | – |
| 模型组 / fallback 链 | ● | ● | ● 最佳 | ● combo | ● | ● | ● | ○ | ● | ● | ● | ● | ● |
| 密钥池或账号池 | ● | ● | ● | ● | ● | ● | ● | ● | ● 最佳 | ● | ● | ● | ● |
| 上游额度窗口 | – | ● | – | ? | – | – | ● | ● | ● | – | ● | ● | – |
| 成本统计 | ● | ● | ● | ● | ○ | ● | ● | ● | ● | ● | – 队列外送 | ● | ● |
| 价格自动同步 | ● | ? | ● | ● | ○ | ● 云端表 | ? | ● | ● | ? | – | ● | ● |
| 健康检查或熔断 | ● | ● | ● 冷却 | ● | ● | ● | ● | ○ | ● | ● | ● | ● | ● |
| 每渠道代理 | ? | ○ | ? | ● 代理池 | ? | ? | ? | ? | ? | ? | ? | ? | ○ |

关键证据：
- 价格源：`octopus/internal/price/price.go:18`；`claude-code-router/packages/core/src/models/pricing-service.ts:5,47,48`（LiteLLM、models.dev、OpenRouter）；`9router/open-sse/providers/catalogOverride.js:1`；`sub2api/backend/internal/config/config.go:2524`；`new-api/controller/ratio_sync.go:41-43`。
- 额度头解析：`cpamp/apps/manager-server/internal/usage/{response_headers,claude_quota_headers}.go`；`gpt-load/internal/subscription/providers/{codex,claude}/observation.go`；`CLIProxyAPI/sdk/cliproxy/auth/quota_signals.go`；`metapi/src/server/services/oauth/quota.ts`；`cc-switch/src-tauri/src/proxy/codex_quota_protection.rs`。
- 表中「模型别名、模型组、密钥池」各格来自各仓库 README 与数据模型的通读，没有逐格附行号，按 ○ 的可信度看待。

### 1.3 控制面与外围

| 能力 | CCR | ccs | oct | 9r | ccx | cch | meta | cpamp | gpl | GoM | CPA | s2a | napi |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 请求日志含正文 | ● | ○ | ● | ● | ? | ● | ● debug | ● 按 id | ● | ● | ● 按 id | ● | – 见 #924 |
| 请求重放 | – | – | – | – | – | – | – | – | – | – | – | – 已删除 | – |
| Playground | – | ○ 模型测试 | – | ● 翻译页 | – | – | ● | – | – | ● | – | – | ● |
| 客户端配置导出 | ● profile | ● 最佳 | – | ● | ● 桌面版 | ○ 说明页 | ? | ? | ● 片段 | ○ 文档 | – | ● 弹窗 | – |
| 配置导入导出 | ? | ● SQL | ● JSON | ● | ○ 文件 | ● | ● | ○ | ? | ● YAML | ● YAML | ○ | – 见 #1492 |
| 云备份或同步 | – | ● WebDAV+S3 | – | ○ | – | – | ● WebDAV | – | – | – | ○ git/S3/PG | – | – |
| 通知 | ● bot | – | – 见 #440 | – | – | ● webhook | ● 五种 | – | ? | – | – | ● 邮件 | ● |
| PWA 或移动端 | – | – | ● | ● | ? | ? | ○ | ○ | ? | ? | – | ● manifest | ? |
| 桌面应用 | ● Electron | ● Tauri | – | ○ 托盘 | ● Wails | – | ○ | ? | – | – | – | – | ○ |
| 插件 | ● | ● | – | – | – | – | – | ● 商店 | – | ● | ● 商店 | – | – |
| MCP | ● | ● 管理 | – | ? | – | – | – | – | ? | ● 网关 | – | – | – |
| Prompt / skill 管理 | – | ● 最佳 | – | ○ | – | – | – | – | – | – | – | – | – |
| 界面语言数 | ? | 5 | 3 | ≥4 | 3 | 5 | ? | 4 | 3 | 2 | 随面板 | ≥2 | ≥5 |

关键证据：
- 客户端配置：`9router/src/app/api/cli-tools/*-settings`；`sub2api/frontend/src/components/keys/UseKeyModal.vue`；`gpt-load/web/src/frontends/modern/features/home/gateway-config.ts`；`claude-code-hub/src/app/[locale]/usage-doc/page.tsx`。
- 同步：`cc-switch/src-tauri/src/commands/{webdav_sync.rs:71-106,s3_sync.rs}`，加密在 `services/sync_crypto.rs`；metapi `settings.backup-webdav.test.ts`。
- 重放已删除：`sub2api/backend/migrations/136_remove_ops_retry_replay.sql:5`（`DROP TABLE ops_retry_attempts`）。
- PWA：`octopus/web/public/{manifest.json,sw.js}`，`9router/public/sw.js`，`sub2api/frontend/public/manifest.webmanifest`，`ccLoad/web/manifest.json`。
- 界面语言数按各仓库 locale 文件计数。

### 1.4 清单外的网关

GitHub 数据来自 `gh api`，2026-12-27。功能均为自述。

| 项目 | star / 语言 / 许可 | 最值得看的一点 | 提醒 |
|---|---|---|---|
| yetone/magpie | 52623 / Go / MIT | 把所有套餐放进一个池，任何 agent 都能用；只改客户端配置里需要改的那个键；卸载时还原所有客户端；可选的密钥脱敏 | 目标最接近 elainahub，**建议单独精读源码** |
| lidge-jun/opencodex | 19223 / TS / MIT | 一个「Route」页放所有客户端开关；`ocx claude` 一条命令启动 | 依赖 Bun 运行时 |
| ThinkWatch-Lite | 915 / TS / MIT | 先预览再改配置，自动备份，随时还原；Codex 用远程原生 catalog；交叉比对上游有没有偷换模型 | 桌面应用 |
| yinxulai/osw | 201 / TS / 其他 | 默认透传；已开始输出的流绝不拼接第二个渠道；改写规则可当场用样例验证 | 默认开启匿名遥测 |
| hugalafutro/model-hotel | 58 / Go / MIT | 同名模型自动形成 failover 组；额度耗尽跳过，重置后自动回归 | 不存正文 |
| lich0821/ccNexus | 955 / Go / MIT | WebDAV 多设备同步 | 最后推送 2026-10-30 |
| kittors/CliRelay | 1086 / Go / MIT | CPA 的重度分支，监控页有 P50–P99 和首 token | 需要 Postgres 和 Redis，多租户 |
| weave-os/router | 6534 / Go / Apache-2.0 | 每个客户端都有 `on` / `off` / `--uninstall` | 需要 Postgres，主推托管版 |
| OmniRoute | 96795 / TS / MIT | 远程 CLI 上下文，token 分读、写、管理三级 | 自述 541 家供应商、754 条命令、129 个 MCP 工具，是功能膨胀的反例；发布分支「not green」见 #24269 |
| Agent2API | 4167 / Rust / AGPL-3.0 | 写配置前先预览；`/m` 移动 PWA；Wasm 插件 | AGPL |
| claude-tap | 3399 / Python / MIT | 相邻请求的结构化 diff；自包含 HTML 导出；请求头脱敏 | 只是调试代理 |
| meridian | 2242 / TS / MIT | 额度 UI | 基于 Claude Agent SDK 桥接 |
| tingly-box | 394 / Go / MPL-2.0 | Profile 和一键配置客户端 | 约 54 MB |
| mnfst/llm-gateway | 7727 / TS / MIT | 按请求头或标签分层路由，带限额和通知 | 有托管收费版 |
| NadirClaw | 666 / Python / PolyForm NC | 本地分类器判定难度，自述约 10 ms | 非商业许可，不能抄代码 |
| HiRoute | 539 / Rust / Apache-2.0 | 只在新用户消息或 compaction 边界换模型，保护缓存 | 最后推送 2026-11-28 |
| Portkey gateway | 13571 / TS / MIT | 单一 JSON 描述 fallback、重试、权重 | #1926 有人问是否还在维护 |
| OpenRouter（托管） | 闭源 | `models` 数组 fallback；`provider{order,only,ignore,require_parameters}`；Presets | 只借鉴 API 形状 |

OpenRouter 证据：[model-fallbacks](https://openrouter.ai/docs/guides/routing/model-fallbacks.md)、[provider-selection](https://openrouter.ai/docs/guides/routing/provider-selection.md)、[presets](https://openrouter.ai/docs/guides/features/presets.md)。

## 2. 每个项目：最好的一到三点，和一个要避开的坑

| 项目 | 做得最好 | 要避开 |
|---|---|---|
| claude-code-router v3 | ① 声明式规则：条件、模型前缀、脚本，首个命中生效，每条规则有自己的 fallback（`packages/core/src/contracts/app.ts` 约 683-771 行）。② `<CCR-SUBAGENT-MODEL>` 标签给子代理选模型（`gateway/claude-code-router-plugin.ts:768`）。③ 把 Codex 的 `apply_patch` 桥接给非 GPT 模型（`gateway/internal/shared.ts:300`） | 从网关长成 Electron 平台，安装包 107-123 MB；迁到 SQLite 后出现「已保存却显示首次引导」（#2030）；测试覆盖真实 `~/.claude/settings.json`（#2058） |
| cc-switch | ① 约 20 个客户端的配置写入。② WebDAV / S3 加密同步加周期备份（`database/backup.rs:581`）。③ `ccswitch://v1/import` 深链已成生态入口（`deeplink/parser.rs:11-14`） | 直接改写客户端文件：Codex provider id 一变，历史会话就分裂（#1709，13 赞） |
| octopus | ① 个人规模最清晰的数据模型：Channel → Key × Model → Grant → Group（`internal/model/group.go:13-111`，`channel.go:29-105`）。② 每个成员单独设首事件超时、重试和冷却。③ 实时概览走 SSE，可中止进行中的请求（`handlers/log.go:21-41`） | 统计先放内存，`kill -9` 会丢（`README.md:302`）；默认账号 admin/admin（`README.md:99-100`） |
| 9router | ① 预读 2xx 流，发现空回复就换下一个（`open-sse/services/combo.js:11-31`）。② combo 能力分层加会话粘性 | 默认密码 `123456`（`src/app/api/auth/login/route.js:58`）；MITM；网关里塞进 Next 16 和 Monaco |
| ccx | ① 配置文件为真：热重载、原子写、最多 10 份备份、备份失败就拒绝保存（`config/config_loader.go:20,645,689-731`）。② 用 `X-Claude-Code-Agent-Id` 区分子代理（`utils/headers.go:112`）。③ 协议能力测试 | 六种协议各有一套渠道 CRUD（`main.go:633-813`）；状态散在多个文件，要分别备份 |
| claude-code-hub | ① 流式闸门，先判帧再放行（`proxy/stream-gate/`）。② 错误规则可在界面编辑。③ 决策链可见 | 必须 Postgres + Redis；内存溢出（#1529、#1530） |
| metapi | ① 能解释「为什么选这条路由」，还能模拟流量（`services/tokenRouter.ts:1307,1878-1947`）。② 五种通知渠道。③ WebDAV 备份 | 围绕中转站的签到和余额，不适合个人自有密钥 |
| cpamp | ① 从响应头还原额度窗口。② 签名自更新，60 秒试运行失败即回滚（自述）。③ 无后端的单文件精简面板 | 1.x → v2 数据卷不能直接挂载；面板单文件 8.1 MB |
| gpt-load | ① 单凭据级冷却、手动停用和权重。② 端点覆盖最全。③ 首页直接生成客户端片段 | 2.0 打不开 1.x 数据；二进制 126.6 MB；`encryption.key` 丢了就没救，也不能轮换 |
| GoModel | ① **virtual model**：别名、负载均衡、策略、访问控制是同一个实体（`internal/virtualmodels/types.go:39-62`）。② 配置分层，文件声明的对象在 UI 只读，可用 CLI 导出（`docs/guides/exporting-config.mdx`）。③ 最轻的控制台，且只在 CI 构建（`docs/adr/0010`） | 导出有缺口：受管密钥、workflow、价格覆盖都不导出；优先级层数多，容易弄混 |
| CLIProxyAPI | ① 协议细节最全：WS、compact、alpha/search、realtime。② `/v1/models` 按客户端换形状（`server_routes.go:675-715`）。③ auth 文件热加载加内容哈希（`watcher/events.go:224-437`） | 用量要靠外部进程落盘（推断）；管理 API v0 将在 2027-01-01 移除（cpamp README） |
| sub2api | ① 额度窗口和重置时间。② Codex catalog 分流（`routes/gateway.go:80-90`）。③ 「使用此密钥」弹窗按客户端给片段 | 定位是多人拼车：支付、订阅、分组，个人用不到 |
| new-api | ① 上游价格同步。② 端点广。③ Playground | count_tokens 被注释掉；AGPL-3.0 且附加署名条款；前端 61 个依赖 |

许可提醒：octopus、new-api、Agent2API 是 AGPL-3.0，**只借鉴设计，不复制代码**，除非 elainahub 也采用 AGPL。sub2api 是 LGPL-3.0。CCR、cc-switch、9router、ccx、cch、metapi、gpt-load、GoModel、CPA、magpie 是 MIT。

## 3. 用户真正要什么
数据来自 GitHub issue，按 👍 排序，2026-12-27 抓取。格式：👍 / 总反应（只有一个数字时是 👍）。

### 3.1 归并后的主题（按出现范围排序）

| 主题 | 代表 issue | 对 elainahub 的含义 |
|---|---|---|
| **1. 协议保真（compact、WS、thinking、工具）** | codex #26234 展平 MCP namespace 工具 49；codex #31870「Responses-Lite」头失败 42；s2a #3970 compaction v2 被降级 14；CCR #652 reasoning 参数 14；CCR #1378 thinking + tools 400 11；axonhub #976 Responses WS 7 | 同协议必须字节级透传；转换单独成模块，并有录制样本 |
| **2. 卡死、超时、首 token 慢** | CPA #3530 Codex 卡住 37/48（150 评论）；s2a #2738 24（143 评论）；s2a #4258 TTFT 13；oct #213 3 | 首事件超时、空闲超时、总超时分开设；日志必须有 TTFT |
| **3. 多账号与额度可见** | litellm #23777 45；s2a #3248 额度重置 25；CPA #1015 有额度仍 429 17；ccs #1105 15；axonhub #1911 3 | 从响应头读窗口和重置时间；到点自动恢复 |
| **4. 失败后换谁** | CPA #1222 auth_unavailable 16；9r #1299 空的 200 12；oct #245 429 换 key 3；oct #210 客户端取消不算失败 1；gpl #75 空回复重试 3 | 错误分类要成为一等模块；取消不计入熔断 |
| **5. 更多客户端与自定义供应商** | codex #10867 58；codex #29156 43；litellm #39503 opencode session 头 53；ccs #2959 46；ccs #638 24；CPA #1165 Cursor 工具调用 12 | 客户端适配做成一组独立的小模块 |
| **6. 渠道限速与代理** | napi #1730 渠道 RPM/并发 17；gpl #194 多代理 6；axonhub #746 6；napi #111 6 | 每渠道 RPM、并发、代理是 P1 |
| **7. 界面基本功** | litellm #10177 暗色 75/90；litellm #28772 中文 55；ccs #7932 恢复旧 UI 12；napi #924 个人模式记录 prompt 16 | 暗色、中文、正文日志从第一天就有 |
| **8. 无头使用** | ccs #2334 webui 与 cli 15（open） | 服务端加 Web UI，不做桌面优先 |
| **9. 数据生命周期** | napi #1492 导入导出 7；GoM #1847 VACUUM；cpamp #622/#650 日志归档和瘦身；cch #1529/#1530 OOM | 保留期和自动瘦身是默认项 |
| **10. 供应链** | litellm #24512 恶意 PyPI 包 798/1118；#24518 137/167 | 依赖要少；锁版本；Actions 出 attestation |

最强的单条信号不是功能，而是**供应链安全**（798 👍）。这支持「单个静态二进制、少依赖、CI 构建加证明」。

### 3.2 偏差说明
- 赞数和项目 star 强相关。octopus、gpt-load、metapi 等的个位数赞不能和 litellm 直接比，所以上表按主题归并，不按绝对值排名。
- CCR #245（kimi-k2，25/45）等「支持某模型」的请求很多，但靠「任意 OpenAI 或 Anthropic 兼容上游」就能满足，不需要供应商目录。

## 4. 配置：文件、数据库、还是两者

| 项目 | 真相来源 | 热更新 | 实际出过的问题 |
|---|---|---|---|
| ccx | `config.json` + `.env`；SQLite 只存指标 | fsnotify，忽略自己写入 | 按下标改渠道会改错，只好补 UID 和 `409 CHANNEL_IDENTITY_CONFLICT`（`docs/specs/management-and-clients.md`）；还有 thinking 缓存、会话状态等文件要单独备份 |
| CLIProxyAPI | `config.yaml` + `auths/*.json`；可换 PG、git、对象存储 | debounce + 哈希 | 文件里没有用量历史 |
| GoModel | 默认值 → YAML → `.env` → 环境变量；UI 新建的进 DB | 部分 | 优先级难懂；导出有缺口；一次默认值变更（`fallback` → `allowlist`）影响老配置 |
| CCR v3 | JSON 迁到 `config.sqlite` | 有 | #2030、#2058；用户不能再直接编辑文件 |
| cc-switch | SQLite，再写到各客户端文件 | 有 | #1709 会话分裂；#11039 启动慢 |
| octopus | 极小 `config.json` 加 DB，JSON 导出 | 经 UI | 统计可能丢 |
| 9router | SQLite | 经 UI | 部分日志不跟随 `DATA_DIR`（其 CLAUDE.md） |
| gpt-load / new-api / sub2api / cch / metapi | DB | 经 UI | 换大版本要迁移；密钥与 DB 必须成对备份；无法用 git 管理 |

**规律**
- 纯 DB：UI 好做，但不能 diff、不能 git、升级要迁移。
- 纯文件：可读可 git，但并发写、按下标寻址和密钥明文会出事。
- 两者混合：最怕「同一个对象能在两处改」。GoModel 用「文件声明的对象在 UI 里只读」解决，这一条必须抄。

**建议（elainahub）**
1. `config.yaml` 是唯一真相。UI 通过同一个 `ConfigStore` 接口写回它，不另存一份。
2. 每个对象都有稳定的 `id`。API 只按 `id` 寻址，写入带 `revision`，冲突返回 409。
3. 写入步骤：校验 → 备份 → 写临时文件 → fsync → 原子 rename → 原子替换内存快照。备份失败就拒绝保存。
4. 密钥写成引用：`${env:X}` 或 `${secret:id}`。`secrets` 单独一个文件，导出默认不带。
5. 环境变量覆盖的字段在 UI 标「由环境变量锁定」，只读。
6. SQLite 只存可丢数据：请求日志、用量汇总、额度快照。删掉它网关仍能启动。
7. 写回 YAML 会丢注释。要么用保留注释的节点级编辑，要么明说「UI 保存会重排文件」。**这一点要在计划里定下来。**

## 5. 客户端兼容清单

### 5.1 必须的端点和要点

| 客户端 | 端点 | 鉴权 | 关键怪癖 |
|---|---|---|---|
| **Claude Code** | `POST /v1/messages?beta=true`；`/v1/messages/count_tokens`（可选，缺了就按字符估算）；`GET /v1/models?limit=1000`（可选） | `Authorization: Bearer`、`x-api-key`，或两者同时 | 只在 `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1` 时拉模型，3 秒超时，重定向算失败，id 必须含 `claude` 或 `anthropic` |
| **Codex CLI** | `POST {base}/responses`，以 `response.completed` 结束；`/responses/compact`；可选 WS；`/alpha/search`；`GET /models?client_version=x.y.z` | `env_key` → Bearer | `wire_api` 只剩 `responses`；普通 `/v1/models` 形状不对，会报 `missing field "models"`（GoModel 文档称无害） |
| **Gemini CLI** | `/v1beta/models/{m}:generateContent`、`:streamGenerateContent` | `x-goog-api-key` | `GOOGLE_GEMINI_BASE_URL`；OAuth 走 `CODE_ASSIST_ENDPOINT` |
| **Cursor** | `/v1/chat/completions`，最好有 `/v1/models` | Bearer | 请求从 Cursor 后端发出，**必须公网 HTTPS，localhost 不行**；`claude-` 和 `gemini-` 开头的名字绕过覆盖；不含 Tab 补全 |
| **OpenCode** | Chat、Responses 或 Messages，由 `package` 决定 | `env` / `headers` | `discovery.format` 支持 `openai`、`openrouter`、`litellm`；`openrouter` 形状能带上下文、模态和价格 |
| **Cline** | `/v1/chat/completions` | Bearer | 上下文、最大输出、价格要手填；请求头细节未核实 |

来源：
- Claude Code：[llm-gateway-protocol](https://code.claude.com/docs/en/llm-gateway-protocol.md)、[llm-gateway-connect](https://code.claude.com/docs/en/llm-gateway-connect.md)
- Codex：[gateway-compatibility](https://learn.chatgpt.com/docs/enterprise/gateway-compatibility.md)、[roll-out-a-gateway](https://learn.chatgpt.com/docs/enterprise/roll-out-a-gateway.md)
- Gemini CLI：[configuration.md](https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/reference/configuration.md)；`x-goog-api-key` 来自 ccx 和 llmio 文档
- Cursor：`GoModel/docs/guides/cursor.mdx:18,67,144,204`、[api-keys](https://cursor.com/help/models-and-usage/api-keys.md)
- OpenCode：[providers](https://opencode.ai/docs/providers.md)
- Cline：[openai-compatible](https://docs.cline.bot/provider-config/openai-compatible)

### 5.2 Claude Code：不做就会坏的事
1. `anthropic-beta`、`anthropic-version` 原样转发。请求头和正文字段按开放列表处理，不认识也要放行。
2. 把 `anthropic-ratelimit-unified-*`、`retry-after`、`x-should-retry` 传回客户端。`retry-after` 超过 60 秒，客户端就停止重试。
3. 错误正文原样返回。
4. SSE 不缓冲，保留 `ping`，以 `message_delta` 和 `message_stop` 收尾。
5. `system` 数组、`cache_control`、thinking 块、工具调用 id 都不能改。
6. 只有在需要重排 `system` 时，才提示用户设 `CLAUDE_CODE_ATTRIBUTION_HEADER=0`。
7. 会话粘性用 `x-claude-code-session-id`，子代理用 `x-claude-code-agent-id` 和 `x-claude-code-parent-agent-id`。CPA（`sdk/cliproxy/session/info.go:211,418-436`）、GoModel（`internal/session/session.go:50`）、ccx（`utils/headers.go:112`）已在用。
8. 场景路由用 `x-claude-code-request-class`。没有这个头时，退回 agent-id 判断，再退回用户规则。

### 5.3 Codex：模型目录要点
- 用 API key 的自定义供应商**不会**自动去默认路径发现模型。必须显式设 `model_providers.<id>.model_catalog_url`，且不接受重定向。
- 本地 `model_catalog_json` 优先，会挡住远程目录。生成配置时要提醒用户删掉它。
- 目录字段随 Codex 版本变化。官方要求按 `client_version` 返回对应结构。最小条目见官方文档 `models.json` 示例。
- 别名：复制原模型条目，改 `slug` 和 `display_name`，没有迁移目标时把 `upgrade` 设为 `null`。
- `capabilities.remote_compaction` 只有 `unsupported` 或 `v2`。上游不支持就明确声明，不要悄悄降级（s2a #3970）。
- `openai`、`ollama`、`lmstudio`、`amazon-bedrock`、`amazon-bedrock-runtime`、`gcp` 是保留 id。elainahub 固定用 `elainahub`，永不改名，以免重演 ccs #1709 的会话分裂。
- 冲突：GoModel 文档说 Codex 忽略 `OPENAI_BASE_URL`，ccx 文档说要用它。未验证，生成片段只写 `config.toml`。

### 5.4 `/v1/models` 分流规则（建议）

| 判断顺序 | 条件 | 返回 |
|---|---|---|
| 1 | 有 `client_version`，或 `format=codex` | Codex `{"models":[...]}` |
| 2 | 有 `anthropic-version`，或 UA 以 `claude-cli` 开头 | Anthropic `data[]`，含 `display_name`、`has_more`、`first_id` |
| 3 | 其他 | OpenAI `data[]`，附 OpenRouter 的 `context_length`、`pricing`、`architecture` |

前两条来自 `CLIProxyAPI/internal/api/server_routes.go:675-715` 和 `sub2api/.../gateway.go:86`。第三条的扩展字段是我的建议，为 OpenCode 的 `openrouter` 发现格式服务。
注意：Claude Code 只认含 `claude` 或 `anthropic` 的 id，所以非 Claude 模型要给它一个别名，例如 `claude-via-<model>`。

## 6. 管理界面技术栈与体积
GitHub Release 资产大小由 `gh api` 读取。「二进制」包含后端，不能当作 UI 体积。

| 项目 | 栈 | 依赖数 | 可测体积 |
|---|---|---|---|
| **GoModel** | Svelte 5 + chart.js + Vite 8 | 3 + 8 dev | **控制台压缩包 0.6 MB**；linux amd64 发布包约 19.6 MB |
| CPA 官方面板 | 单文件 HTML | ? | 3.9 MB（未压缩） |
| cpamp | React 19 + ECharts，单文件 | ? | 8.1 MB（未压缩） |
| ccLoad | 原生 HTML/JS/CSS，无构建 | 0 | 源文件 5.7 MB；二进制 61.9 MB |
| octopus | React 19 + Recharts + motion | ? | 整包 zip 21.4 MB |
| llmio | React 19 + Radix | ? | 整包 13.9 MB |
| ccx | Vue 3 + Vuetify 4 | ? | 二进制 32.4 MB |
| sub2api | Vue 3 + chart.js | ? | 39.6 MB |
| gpt-load | Vue 3.5 + Tailwind 4，两套前端 | 7 | 二进制 126.6 MB |
| new-api | React 19 + Rsbuild + VChart | 61 | ? |
| claude-code-hub | Next 16 + antd | 81 | 需要 Node 运行时 |
| 9router | Next 16 + Monaco | ? | 需要 Node 运行时 |
| metapi | React 19 + Vite + VChart | ? | ? |
| cc-switch | Tauri + React 18 | ? | msi 22 MB |
| CCR | Electron + React 18 | ? | 107-123 MB |
| olla | 无 UI | 0 | 6.3 MB |

**最轻的是 GoModel 的 Svelte 5**，在能测到的项目里。口径并不统一：0.6 MB 是压缩后，3.9 和 8.1 MB 是未压缩单文件，方向可信，倍数不可信。

构建方式也直接可抄：控制台由不带密钥的 Actions job 构建，产物传给其他 job，不提交进仓库（`GoModel/docs/adr/0010-dashboard-built-in-ci.md`）。`go:embed` 是主流做法，见 `octopus/static/static.go:8`、`GoModel/internal/admin/dashboard/dashboard.go:32`、`sub2api/backend/internal/web/embed_on.go:29`。

**UI 建议**
- 五页就够：概览、上游（渠道和密钥）、模型（virtual model）、请求、客户端接入。设置收进抽屉。
- 图表只留三种：花费、TTFT、额度窗口。可用 uPlot 或手写 SVG 代替 chart.js（建议，未测体积）。
- UI 只通过公开的管理 API 工作，能被整个删掉而不影响网关。

## 7. 给 elainahub 的优先级清单

### P0：没有它就不能日常使用

| # | 功能 | 原因 | 借鉴 |
|---|---|---|---|
| 1 | Messages、Responses、Chat 三种入站；同协议原样透传 | 主题 1 是最普遍的抱怨；透传最快也最不易坏 | OSW 的「默认透传」；CPA 的端点细节 |
| 2 | `count_tokens`、`/responses/compact`、三形状 `/v1/models` | 缺了客户端就降级或报错 | CPA、sub2api |
| 3 | virtual model：别名、组、策略、推理强度合成一个实体 | 少一层概念，个人用户只学一样东西 | GoModel ADR 0008；octopus 的每成员超时 |
| 4 | 密钥池：429 换 key、按 `retry-after` 冷却、到点恢复 | 主题 3 和 4 | gpt-load、octopus |
| 5 | 独立的错误分类模块；客户端取消不算失败；首字节发出后不换渠道 | 防止误熔断和拼接回答 | oct #210；OSW |
| 6 | 首事件、空闲、总时长三种超时 | 主题 2 | octopus |
| 7 | 场景路由：官方 request-class → agent-id → 用户条件规则 | 准确，几乎零成本 | Claude Code 官方头；CCR 规则格式 |
| 8 | 请求日志：路由轨迹、每次尝试、TTFT、token、缓存、花费；正文可选，限大小，默认保留 7 天 | 主题 7 和 9；调试必需 | metapi 的解释；octopus 的实时流 |
| 9 | 价格同步 models.dev，构建时内置快照，支持本地覆盖 | 不用手填价格，离线可用 | octopus、cpamp |
| 10 | 文件为真的配置：原子写、备份、热重载、锁定标记、密钥引用 | 第 4 节 | ccx + GoModel |
| 11 | 客户端接入页：Claude Code、Codex、OpenCode 片段，复制即用 | 个人用户的第一个门槛 | sub2api UseKeyModal、gpt-load |
| 12 | Svelte 控制台：暗色、中英文、手机可用 | 主题 7 | GoModel |
| 13 | 首次启动生成随机管理密钥，默认只听 `127.0.0.1` | 默认口令是明显的坏例子 | 反例：octopus、9router |

### P1：第一版稳定后

| # | 功能 | 原因 | 借鉴 |
|---|---|---|---|
| 14 | 额度窗口面板，只从响应头读取，不额外轮询 | 主题 3；零额外请求 | cpamp、gpt-load |
| 15 | Codex catalog 端点和 `model_catalog_url` | 选择器直接显示别名 | sub2api、ThinkWatch-Lite |
| 16 | Responses WebSocket | 需求明确，但 SSE 可先顶上 | CPA、ccx、cc-switch |
| 17 | Gemini 入站；embeddings 和 images 透传 | CPA #1084、#2940 各 11 赞 | GoModel |
| 18 | **请求重放和 diff**：选日志，换模型重发，对比结果 | 没有竞品，直接用已有日志 | claude-tap 的 diff |
| 19 | 空的 200 检测，可按 virtual model 开关 | 9r #1299；预读会增加首字延迟，默认关 | 9router |
| 20 | 本机助手 CLI：`elainahub connect <client>`，先 diff，再备份，可还原 | 服务端可能在远程，不能替用户改本地文件 | ThinkWatch-Lite、magpie、weave `on/off` |
| 21 | `ccswitch://` 导出链接 | 借 cc-switch 的约 20 个客户端，自己不维护 | cc-switch deeplink |
| 22 | Webhook 通知，只发三类：额度将尽、全组失败、密钥失效 | 一个通用 webhook 覆盖多数渠道 | metapi、cch |
| 23 | 加密备份到 WebDAV 或 S3，只备配置和密钥 | 多设备靠它就够 | cc-switch |
| 24 | 每渠道代理、RPM、并发上限 | 主题 6 | new-api #1730 |
| 25 | 简单 Playground，与重放共用一个组件 | 边际成本低 | GoModel |

### P2：接口先留好，有人用再做

| 功能 | 原因 | 借鉴 |
|---|---|---|
| 脚本或 Wasm 规则 | 声明式规则先覆盖大多数；脚本增加延迟和攻击面 | CCR worker、Agent2API |
| MCP 网关 | 是独立产品，应做成可单独关掉的模块 | GoModel |
| rerank、audio、realtime | 个人编码场景用得少；先用通用 `/p/:provider/*` 透传 | GoModel 透传路由 |
| 自动难度路由（分类器） | 会打破提示词缓存，收益数字都是自述 | HiRoute 的缓存边界规则 |
| 出站密钥脱敏 | 有价值，但改正文就不能透传；必须是可选中间件 | magpie、ThinkWatch-Lite |
| PWA | manifest 加 service worker，成本低但不急 | octopus |
| 签名自更新 | 容器用户不需要 | cpamp |

### 刻意不做

| 不做 | 原因 |
|---|---|
| 用户体系、充值、支付、兑换码、排行榜、签到 | 单用户项目，这些是多租户网关复杂度的主要来源 |
| 必须依赖 Postgres 或 Redis | 违背最低资源目标，SQLite 足够 |
| 指纹伪装、MITM、协议伪造客户端 | 账号与条款风险高，且要永远追着上游改（CPA #9257、#3530） |
| 几百家供应商目录 | OmniRoute 的反例；几种协议类型加自定义 base URL 即可 |
| Electron 或 Tauri 桌面版 | 107 MB 级体积；用户在要 webui 和 cli（ccs #2334） |
| 管理 skill、prompt、MCP 配置 | cc-switch 已做得最好，用深链接上 |
| 每种协议一套渠道 CRUD | ccx 的反例；渠道只有一种，协议是它的属性 |
| 服务器直接改写客户端配置 | 远程部署时做不到，本机时风险大（CCR #2058）；交给助手 CLI |
| 默认密码 | octopus 和 9router 的反例 |
| 未公告的遥测 | OSW 默认开启，不要学 |

## 8. 没能核实的部分

- 矩阵里的 `?` 和 `–`。`–` 只表示关键字搜索没命中。
- 1.2 节「别名、模型组、密钥池」各格没有逐格行号。
- 1.4 节全部来自 README。magpie 与目标最接近，但没有读源码。
- 所有自述数字（NadirClaw 10 ms、OmniRoute 541 家、cpamp 60 秒回滚等）没有实测。
- 没有用真实客户端对任何网关做过连通测试。第 5 节来自官方文档和源码。
- Cline 的请求头和工具细节；Codex 是否读取 `OPENAI_BASE_URL`；Codex #57529（`gateway_oauth` 供应商不拉取 `model_catalog_url`）是否已修复。
- UI 体积口径不一致，见第 6 节。
