# elainahub 总体规划

elainahub 是一个自己用的 AI 网关。它开一个端口，Claude Code、Codex、Gemini CLI 和其他工具接上就能用你所有的模型来源。一家不可用时自动换下一家。每次请求花了多少、为什么换、来回带了哪些头、服务器有没有偷换模型，都能看到。

**现在的状态：只有规划，没有代码。** 等你说“执行”再开始。

| 文档 | 看什么 |
|---|---|
| 本文 | 决定、功能与来源、施工顺序、关口、风险 |
| [docs/features.md](docs/features.md) | 每个功能的机制、来源行号、许可证、代价、开关 |
| [docs/architecture.md](docs/architecture.md) | 模块、钩子、路由规则、渠道与账号、降智、存储、安全 |
| [docs/ci.md](docs/ci.md) | 构建、测试、发布全部在 GitHub Actions 的做法 |
| [docs/research/README.md](docs/research/README.md) | 43 个仓库的调研与证据 |

我把“性能最低”理解为**资源占用和额外开销最低**。

## 框架图

绿色是核心。紫色是可插拔的功能，每个小块都能单独关掉、改掉或去掉。实线是请求，虚线是旁路。

```mermaid
flowchart TB
    subgraph clients["任何客户端，接一个端口"]
        direction LR
        cc["Claude Code"]
        cx["Codex"]
        gm["Gemini CLI"]
        ot["OpenCode、Cline、SDK"]
    end

    subgraph hub["elainahub：单个程序，端口 8417"]
        server["server<br/>入口、鉴权"]
        fagent["agent-*<br/>认出客户端、会话、类别"]
        relay["relay<br/>转发循环，八个钩子点"]
        subgraph hot["请求路径上的功能"]
            direction LR
            fsel["选路<br/>场景、粘性、额度、空回复"]
            ftrans["协议转换<br/>respan、签名、推理回传、<br/>自定义工具、缓存断点"]
            fobs["降智事实<br/>往返头、模型、turn-state"]
        end
        subgraph pure["纯逻辑"]
            direction LR
            route["route<br/>选谁、换谁、冷却"]
            wire["wire<br/>原样转发、读用量"]
        end
        upstream["upstream<br/>连接、代理、注入密钥"]
        fcred["cred-*<br/>登录直通"]
        store["store<br/>唯一的写库线程"]
        subgraph back["后台功能，不在请求路径上"]
            direction LR
            fdet["降智检测<br/>模型不一致等"]
            fcost["花费、正文"]
        end
        admin["admin 和 ui"]
        config["config<br/>配置快照、密钥"]
    end

    chan[/"channels/<br/>渠道预设，纯数据"/]
    db[("telemetry.db")]
    toml[("config.toml<br/>secrets.enc")]
    ext["外部检测程序<br/>任何语言"]

    subgraph ups["模型来源"]
        direction LR
        off["官方 API"]
        compat["兼容 API"]
        local["本地模型"]
        cpa["CLIProxyAPI 等<br/>当作普通上游"]
    end

    cc & cx & gm & ot --> server
    server --> fagent --> relay
    relay --> fsel --> route
    relay --> wire
    relay --> ftrans
    relay --> fobs
    relay --> upstream --> off & compat & local & cpa
    fcred --> upstream
    relay -. "入队，不等待" .-> store
    fobs -.-> store
    store --> db
    db -.-> fdet & fcost
    db -.-> admin
    admin <-. "读事实，写结论" .-> ext
    admin --> config --> toml
    chan --> config
    config -. "快照" .-> route & upstream & relay

    classDef core fill:#dcfce7,stroke:#16a34a,color:#14532d
    classDef feat fill:#f3e8ff,stroke:#9333ea,color:#581c87
    classDef data fill:#fef3c7,stroke:#d97706,color:#78350f
    classDef opt fill:#f3f4f6,stroke:#6b7280,color:#374151,stroke-dasharray:4 3
    class server,relay,route,wire,upstream,store,admin,config core
    class fagent,fsel,ftrans,fobs,fcred,fdet,fcost feat
    class db,toml,chan data
    class cpa,ext opt
```

请求流程图在 [架构文档](docs/architecture.md) 第 9 节，依赖图在 5.2，降智的数据流图在 14.2。

## 1. 做成之后是什么样

1. 下载一个文件或启动一个容器，打开浏览器，填入密钥。
2. 把客户端的地址改成网关的地址，填上网关发的密钥。网关不碰客户端的配置文件。
3. 主力上游额度用尽时，对话不中断，自动换到下一家。额度恢复后自动换回。
4. 请求页能看到每次尝试、网关自己花了多少微秒、来回四个方向的头，以及服务器报告的模型是否和请求的一致。
5. 功能页列出全部模块。不喜欢哪个就关掉，想改哪个就只改它的目录。

## 2. 功能和它们的来源

我们不拿任何项目当底座。好功能逐个拆出来，做成自己的模块。链接指向固定提交的具体行。机制、许可证处理方式和代价见 [docs/features.md](docs/features.md)。

### 可插拔的功能

| 组 | 模块 | 做什么 | 好在哪里 | 融合自 | 版本 |
|---|---|---|---|---|---|
| 客户端模式 | `agent-claude-code` | 认出 Claude Code：会话、请求类别、模型列表形状 | 会话先看官方请求头，没有才从正文的 `metadata.user_id` 取，不要求用户配置 | [Claude Code 官方文档](https://code.claude.com/docs/en/llm-gateway-protocol.md)、[axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/middleware/trace.go#L185-L213)、[CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/api/server_routes.go#L675-L715) | 一 |
|  | `agent-codex` | 认出 Codex：任务类型、模型目录、结束事件 | Codex 的模型目录和别家形状不同，发错就看不到模型 | [codex](https://github.com/openai/codex/blob/0b24cbb599bfce78ebcde2736dac3182bdb2e810/codex-rs/core/src/responses_metadata.rs#L187-L194)、[sub2api](https://github.com/Wei-Shaw/sub2api/blob/97961b43669befc1e4f8eb8771405adcc60d889c/backend/internal/handler/openai_codex_models_handler.go#L18-L130) | 一 |
| 凭据 | `cred-client-login` | 用客户端自带的登录访问官方 | 凭据只经过内存，只发给官方主机，合规边界最清楚 | [OpenAI 官方文档](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway#sign-in-with-chatgpt-through-a-gateway) | 一 |
| 协议转换 | `translate-respan` | 四种协议互转 | 纯库、无 IO、许可证宽松，是现成最大的轮子 | [respan-gateway](https://github.com/respanai/respan-gateway/blob/1bfda572988ff062ee9ffe11ce168514a0b6d48f/crates/formats/conversation-http/src/lib.rs#L19-L27) | 一 |
|  | `ft-signature` | 给推理签名打上厂商标记，连同原文一起封装 | 签名只有原厂认。记住来源，换模型时才知道该丢哪个 | [pansy](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/mod.rs#L134-L201)、[Switchyard](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/codecs/responses/mod.rs#L85-L103) | 一 |
|  | `ft-reasoning-carry` | 把历史推理带回给需要它的厂商 | DeepSeek、Kimi 的工具轮次缺了推理就报错 | [pansy](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/chat.rs#L317-L319)、[CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/translator/openai/claude/openai_claude_request.go#L213-L226) | 一 |
|  | `ft-custom-tools` | Codex 自定义工具与普通函数互转 | 不转的话 `apply_patch` 会消失，Codex 就改不了文件 | [pansy](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/responses.rs#L78-L101) | 一 |
|  | `ft-cache-marks` | 缓存断点超过 4 个时裁剪 | 超出会被上游拒绝。先裁剪就不会报错 | [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/runtime/executor/claude_executor_cloaking.go#L5450-L5530)、[axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/llm/transformer/anthropic/ensure_cache_control.go#L225-L231) | 一 |
|  | `ft-loss-report` | 记录转换时丢了哪些字段 | 有损转换不可怕，丢了不知道才可怕。首版只比对请求侧 | [Switchyard](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/util.rs#L55-L68) | 一 |
| 选路 | `ft-affinity` | 同一会话回到同一上游 | 提示词缓存只在同一处命中。只影响首选，不影响重试 | [gpt-load](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/gateway/affinity.go#L19-L91)、[axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/biz/request.go#L2130-L2153) | 一 |
|  | `ft-scene` | 标题、摘要这类小请求走便宜模型 | 按官方请求头分类，不猜 | [Claude Code 官方文档](https://code.claude.com/docs/en/llm-gateway-protocol.md) | 一 |
|  | `ft-quota-window` | 显示 5 小时和 7 天额度，快用完时少选它 | 从每次响应头里还原，不额外发请求。“快用完时少选”是我们自己加的，只在同层还有别家时生效 | [cpamp](https://github.com/cpamp-hq/cpamp/blob/0b7a8c15a198f840da35a5f7fcde92069b270585/apps/manager-server/internal/usage/claude_quota_headers.go#L194-L211)、[ccLoad](https://github.com/caidaoli/ccLoad/blob/86c91c586a019be2e9c5486e4844c08ce328b5f3/internal/util/classifier.go#L778-L810) | 一 |
|  | `ft-empty-guard` | 成功但没内容时换一家 | 空回复不算提交，所以还能换一家，客户端无感 | [axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/llm/pipeline/empty_response.go#L29-L75)、[9router](https://github.com/decolua/9router/blob/e6214d74f5830fb8f2301cdf449d471031f0e154/open-sse/services/emptyFailover.js#L152-L197) | 一 |
|  | `ft-limits` | 每个上游的并发和每分钟上限 | 不等上游报 429 就先排开 | [axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/orchestrator/channel_limiter.go#L69) | 二 |
|  | `ft-key-budget` | 每把客户端密钥的次数和金额上限 | 来源每次查库求和，我们改用内存计数 | [axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/biz/quota.go#L87-L116) | 二 |
| 降智 | `ft-facts` | 记录每次尝试的模型、推理强度等事实 | 响应头、流内的头、正文三处都读，改一处藏不住 | [codex](https://github.com/openai/codex/blob/0b24cbb599bfce78ebcde2736dac3182bdb2e810/codex-rs/codex-api/src/sse/responses.rs#L207-L226)、[codex-retry-gateway](https://github.com/nonononull/codex-retry-gateway/blob/ef7fc5a0f9da125b91431cd99bcf6fd9387a53b2/gateway.mjs#L445-L474) | 一 |
|  | `ft-headers` | 记录往返四个方向的头 | 稳定部分只存一次，四个方向只多 863 字节 | [GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/entry_capture.go#L54-L72)、[axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/orchestrator/request_execution.go#L66-L86) | 一 |
|  | `ft-model-check` | 发现服务器换了模型 | 官方客户端用的就是这个办法，不花额外请求 | [codex](https://github.com/openai/codex/blob/0b24cbb599bfce78ebcde2736dac3182bdb2e810/codex-rs/core/src/session/mod.rs#L5619-L5657)、[chatgpt-route-inspector](https://github.com/Liu-Bot24/chatgpt-route-inspector/blob/e674207f35838d564b8c6a7742f5c3367cbbc643/src/core/assessment.ts#L24-L28) | 一 |
|  | `ft-turnstate` | 换密钥时清掉上一家的会话状态 | 这个值属于签发它的账号，带错会串号 | [codex](https://github.com/openai/codex/blob/0b24cbb599bfce78ebcde2736dac3182bdb2e810/codex-rs/core/src/client.rs#L926-L930) | 一 |
|  | `ft-lattice` | 统计推理长度异常的占比 | 一个整数取模就够，不看正文。只对 gpt-5.5 有证据 | [codexcomp](https://github.com/dzshzx/codexcomp/blob/928722409a3b9ffed792b3e4cb7c2e235c1da2cb/codexcomp/fold.py#L56-L65) | 二 |
|  | `ft-fingerprint` | 导入指纹检测报告 | 靠模型选数的习惯认模型，不信它自报的名字 | [lm-detector](https://github.com/Ikaleio/lm-detector/blob/8256f190c9cccb72e16ad0d2827e057644f657df/sdk/rust/src/lib.rs#L164-L182) | 二 |
|  | `ft-anchor` | 和自己过去的表现对比 | 不依赖别人的榜单，还能算出最小可检出的降幅 | [ccfingerprint](https://github.com/HoneyMeta/ccfingerprint/blob/12c8a64d16a749f0b5b24dce70beccc4ca5c7cca/src/baseline.js#L113-L204) | 二 |
| 记账 | `ft-cost` | 算出每个请求花多少钱 | 先把用量归成互斥的几类再乘价格，不会重复算 | [gpt-load](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/pricing/quote.go#L66-L143)、[GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/usage/cost.go#L177-L235) | 一 |
|  | `ft-bodies` | 保存失败请求的正文，方便排查 | 只存提交前就失败的，做法来自 CLIProxyAPI。按内容分块去重来自 axonhub，放第二版 | [axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/biz/request_body_chunks.go#L70-L117)、[CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/api/middleware/request_logging.go#L68-L74) | 一 |

### 核心里借鉴的机制

| 机制 | 融合自 | 融进 |
|---|---|---|
| 一个字段的字节替换 | [aisix](https://github.com/api7/aisix/blob/b2a819c6de0397f732b21733a197ca19da1e701b/crates/aisix-proxy/src/model_echo.rs#L81-L124)、[GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/server/messages_native.go#L205) | `elaina-wire` |
| 关闭自动解压 | [olla](https://github.com/thushan/olla/blob/d1935161ab266985777d53b67452ec9538e3c972/internal/adapter/proxy/olla/service.go#L174-L205) | `elaina-upstream` |
| 判定结果是一个值 | [gpt-load](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/health/decision.go#L70-L80) | `elaina-route` |
| 失败分类枚举 | [bifrost](https://github.com/maximhq/bifrost/blob/d53e3f8fb720b9b76f874bcc62a0af2173301482/core/schemas/failureclass.go#L20-L55) | `elaina-contract` |
| 从错误正文读恢复时间 | [pansy](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/upstream.rs#L246-L325) | `elaina-wire` |
| 提交点 | [claude-code-hub](https://github.com/ding113/claude-code-hub/blob/9c7e4ea8cdd9bafa10e7cfafc60e94c48016d9e4/src/app/v1/_lib/proxy/stream-gate/stream-content-gate.ts)、[gpt-load](https://github.com/tbphp/gpt-load/blob/d10066049c55db8bf4648ac39dac28ca4f0d2a9e/internal/gateway/encrypted_recovery.go#L48) | `elaina-relay` |
| 别名、分组、转移链合成一个概念 | [GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/virtualmodels/types.go#L53) | `elaina-route` |
| 记下选择的原因 | [metapi](https://github.com/cita-777/metapi/blob/672577f81095e44364b10a56912ecf02f363d763/src/server/services/tokenRouter.ts#L2093) | `elaina-route` |
| 网址里的模型名和密钥 | [agentgateway](https://github.com/agentgateway/agentgateway/blob/86fef7a4034564027111ff532c3616bde0888550/crates/llm/src/types/detect.rs#L171-L201)、[CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/access/config_access/provider.go#L65-L84) | `elaina-server` |
| 结束事件后短等用量 | [axonhub](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/internal/server/orchestrator/stream_lifecycle.go#L16-L37) | `elaina-relay` |
| 要求上游不压缩 | [aisix](https://github.com/api7/aisix/blob/b2a819c6de0397f732b21733a197ca19da1e701b/crates/aisix-proxy/src/passthrough_route.rs#L1008-L1018) | `elaina-upstream` |
| 配置原子写，备份失败就不保存 | [ccx](https://github.com/BenedictKing/ccx/blob/8a53a09f23ac2bc19e714ec7a3c347dc785c962c/backend-go/internal/config/config_loader.go#L641-L665) | `elaina-config` |
| 厂商怪癖用数据写 | [pansy](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-core/src/quirks.toml) | `channels/` |
| 有界队列，满了只丢记录 | [aisix](https://github.com/api7/aisix/blob/b2a819c6de0397f732b21733a197ca19da1e701b/crates/aisix-obs/src/log_writer.rs#L56-L110)、[GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/logger.go#L60-L88) | `elaina-store` |
| 字节预算，失败记录留额度 | [codex-proxy-rs](https://github.com/zyycn/codex-proxy-rs/blob/f292d403b49d8739a429bc8ee1ca1f1d588b889e/backend/crates/gateway-store/src/postgres/execution_buffer.rs#L21-L100) | `elaina-store` |
| 失败批逐条重试 | [GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/store_sql.go#L339-L370) | `elaina-store` |
| 头名宽匹配脱敏 | [GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/requestlog/header_redaction.go#L1-L60) | `elaina-contract` |
| 中断也有记录 | [aisix](https://github.com/api7/aisix/blob/b2a819c6de0397f732b21733a197ca19da1e701b/crates/aisix-proxy/src/lib.rs#L1113-L1160) | `elaina-relay` |
| 钩子出错只停那个功能 | [respan-gateway](https://github.com/respanai/respan-gateway/blob/1bfda572988ff062ee9ffe11ce168514a0b6d48f/crates/core/src/lifecycle.rs#L90-L94) | `elaina-relay` |
| 依赖方向双向检查 | [codex-proxy-rs](https://github.com/zyycn/codex-proxy-rs/blob/f292d403b49d8739a429bc8ee1ca1f1d588b889e/backend/apps/gateway/tests/architecture.rs#L566-L661) | `xtask` |
| 热路径分配次数设上限 | [GoModel](https://github.com/ENTERPILOT/GoModel/blob/51e11f61467fef933a47bf82334d39f0db1697ae/internal/streaming/sse_line_endings_test.go#L180-L186) | `tools/bench` |
| 冷代码按体积优化，记录体积变化 | [nsh](https://github.com/longbridge/nsh/blob/e89cf5ff3eede5eb614814305775af6fe3307ca0/Cargo.toml#L750) | 根 Cargo.toml、CI |
| 兼容表由测试生成 | [pansy](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/tests/compat.rs) | `xtask` |

## 3. 你问的几件事，核实结果

| 你的说法 | 核实结果 | 我们怎么做 |
|---|---|---|
| axonhub 的协议转换不错，一直有人维护 | 维护属实。只算协议转换目录 `llm/`，90 天有 165 次提交、51 位作者，其中 114 次是修复。覆盖面广，但会伪造思考签名，下一轮推理被丢掉。它的转换代码是 LGPL-3.0 | 学它的行为和踩过的坑，独立实现。主体用 respan，缺口用五个小模块补 |
| axonhub 网关耗时很长 | 部分请求属实。主因是转换层攒住推理等签名，有人报告首个推理内容从 1 秒变成 46 秒。其次是数据库争用。换算协议本身只要毫秒 | 十二条对应规则，每条都有验证办法。见架构文档 15.1 |
| 有个专门对付 Codex 降智的网关 | 是 Codex Proxy RS。网关本身不检测降智，检测在它的第三方插件里。它依赖 PostgreSQL 和 Redis，发送前约有 9 到 10 次访问 | 取它的三个机制，不取它的架构 |
| NSH 的编译很好 | NSH 是 Rust 界面框架，不是编译器。它的亮点是给桌面应用打包，网关用不上 | 只取三个做法：冷代码按体积优化、记录体积变化、缓存只由主分支保存 |
| 防降智要用最好的公开方案 | 最可靠的是“比较请求的模型和服务器报告的模型”，官方客户端也这么做。续写、重试、注入都没有可靠收益 | 首版做模型比对，记录全部事实。你以后的检测方法随时插进来 |

## 4. 关键决定

| 决定 | 选择 | 主要理由 | 反对意见 |
|---|---|---|---|
| 是否自研 | 自研小核心，转换用现成库 | 没有现成项目同时满足直通、额度感知、可插拔和低占用 | 直接用 CLIProxyAPI 今天就能跑。作为退路保留 |
| 语言 | Rust | 第三方测试中 Rust 网关空闲 7 到 36 MiB，Go 最好的约 48 MiB。编译器强制模块边界 | 编译慢。调研报告 06 推荐 Go |
| 架构 | 小核心，加八个固定钩子，每个功能一个 crate | 每个功能能单独拔掉。核心不随功能变大 | crate 数量多，约 33 个 |
| 插拔方式 | 运行时开关、编译时裁剪、外部程序三种 | 开关立即生效，裁剪没有残留，外部程序不用懂 Rust | 改 Rust 模块后要等 Actions 重新出包 |
| 渠道 | 数据文件，不写代码 | 加一家厂商只加一个文件 | 特别古怪的厂商仍要写模块 |
| 协议转换 | respan 的转换库，锁定 0.3.0，放在一个可换的模块里 | 覆盖四协议，许可证宽松 | 只有三个月历史，已知三个缺口，都由我们的模块补 |
| 同协议 | 字节直通，只换 `model` | 最快，也不破坏签名和缓存 | 无 |
| 存储 | SQLite，一个写线程，请求路径不碰数据库 | 不需要外部服务 | 不支持多实例，个人用不到 |
| 配置 | 单个 `config.toml` 为准 | 可手改、可用 git 管理，界面保存不丢注释 | 大量编辑时不如数据库方便 |
| 纯网关 | 不写客户端配置，只给可复制的示例 | 你明确要求 | 首次接入要自己粘贴一次 |
| 构建 | 一套发布参数，全部在 Actions | 测的就是发布的 | 迭代要等 runner |

## 5. 默认选择

说“执行”就表示按这些默认值做。想改哪条，直接告诉我。

| 事项 | 默认 | 换一个会怎样 |
|---|---|---|
| 仓库是否公开 | **公开** | 私有时 Actions 每月约 2,000 分钟免费，用完收费，也不能生成来源证明 |
| 许可证 | Apache-2.0 | MIT 也行，少了专利条款 |
| 监听地址 | 只有本机能连 | 改成 `0.0.0.0` 后局域网可用。每个客户端都要有自己的密钥 |
| 往返头 | 记录，保留 14 天，密钥只记长度 | 关掉 `ft-headers` 就不记 |
| 不认识的响应头 | 记原值 | 改成只记长度更保守，但以后的检测可能缺材料 |
| 降智检测 | 只提示，不自动换号 | 自动换号要等误报率有数据 |
| Claude Code 和 Codex 自带登录 | 支持，只转发给各自官方，不保存 | 不可扩大到其他客户端，条款禁止 |
| 第三方订阅代理 | 不内置。可以当普通上游接入 | 封号风险由你承担 |
| 上游断线且结果未知 | 自动重放一次 | 关掉更省钱，但会话更容易中断 |
| 请求正文 | 只存提交前就失败的，7 天 | 全量记录便于排查，但会存下代码和隐私 |

## 6. 范围

**第一版**：核心，加上第 2 节标“一”的 19 个模块。四种协议都能直通，Messages、Responses、Chat 之间可以互转并可转到 Gemini。六个页面，中英文，深浅色。Linux、macOS、Windows 二进制和容器镜像。

**第二版**：标“二”的模块，Gemini 客户端用其他协议的上游，Codex WebSocket，选路预告，请求重放与对比，通知，加密备份，正文去重。多数不用改核心。三个例外已经知道：`ft-limits` 要有释放点，`ft-key-budget` 要在请求结束时拿到金额，Codex WebSocket 要扩展上游端口。

**不做**：多用户、计费、语义缓存、指纹伪装、账号池、桌面程序。理由见架构文档第 23 节。

## 7. 施工顺序

```mermaid
flowchart LR
    p01["01 CI 引导"] --> p02["02 mock 与压测"] --> p03["03 可行性试验"] --> g1{{"关口 G1"}} --> p04["04 契约、钩子、协议基础"]
    p04 --> p05["05 路由"] & p06["06 配置、渠道、密钥"] & p07["07 上游"] & p08["08 写库引擎、日志"] & p13["13 转换模块组"]
    p05 & p06 & p07 & p08 --> p09["09 直通网关"] --> g2{{"关口 G2"}}
    g2 --> p10["10 往返头、事实"] & p16["16 记账模块组"]
    p10 --> p11["11 管理 API"] --> p12["12 降智检测"]
    p10 & p13 --> p14["14 agent 模块组"]
    p11 & p14 --> p15["15 选路模块组"]
    p11 & p12 & p15 & p16 --> p17["17 界面<br/>等你看过再合入"] --> p18["18 加固"] --> p19["19 发布 v0.1"]

    classDef gate fill:#fee2e2,stroke:#dc2626,color:#7f1d1d
    classDef review fill:#fef3c7,stroke:#d97706,color:#78350f
    classDef feat fill:#f3e8ff,stroke:#9333ea,color:#581c87
    class g1,g2 gate
    class p17 review
    class p10,p12,p13,p14,p15,p16 feat
```

- 紫色是功能组。**组里每个模块单独一个 PR**，只改自己的目录，加上装配点的一行注册。
- **可以并行：** 05、06、07、08、13 互不相干。10 和 16 也是。
- 04 一次建好所有空 crate、依赖关系和装配点占位。之后并行的 PR 不再争抢根目录的 `Cargo.toml`。`Cargo.lock` 的冲突由机器人重新生成。

### 测试原则

测试只留在“坏了没人发现，而且代价大”的地方：

| 保留的测试 | 所在 PR |
|---|---|
| 真实二进制加 mock 上游的端到端流程 | 09，之后扩充 |
| 表驱动的协议一致性，18 类已知缺陷 | 13 |
| 路由状态机，表驱动加随机不变量 | 05 |
| 用量归一化与花费计算 | 08、16 |
| 配置和密钥的崩溃安全写入 | 06 |
| 密钥不落盘 | 10 |

不测私有函数、装配代码和文案。每个功能模块至多一条端到端用例，没有代价大的失败方式就不写。

### PR 01：CI 引导

依赖：无。文件：根 `Cargo.toml`、`apps/elainahub`（只打印版本号）、`rust-toolchain.toml`、`.gitignore`、`.github/workflows/{bot,ci}.yml`、`.github/dependabot.yml`、`LICENSE`、`README.md`。规划文档已在本地仓库里。

唯一改动：建立公开仓库，推送现有的本地历史。首批提交直接推到 main，因为手动触发只认默认分支上的工作流。之后一律走 PR。

- [ ] 推送之前，确认历史里没有 `tmp/`、密钥和本机路径。
- [ ] 仓库设置里打开“允许 Actions 创建 PR”。
- [ ] 可见结果：Actions 页面能手动触发 `bot`。
- [ ] 实地验证：开测试分支触发机器人，它提交 `Cargo.lock`，`ci.yml` 随后启动并通过。这个分支就是第一个 PR。
- [ ] 实地验证：SSH 推送工作流文件没有被拒绝。
- [ ] 实地验证：打开分支保护后，由机器人触发的检查能满足必需检查。不能的话，改为由维护者推一次空提交来触发，并写进 `docs/ci.md`。
- [ ] 性能：不适用。

### PR 02：mock 上游与压测工具

依赖：01。文件：`tools/mock-upstream`、`tools/bench`、`xtask`、`.github/workflows/{ci,perf,security}.yml`、`deny.toml`。

唯一改动：先有尺子，再有产品。

- [ ] mock 能按脚本回放：正常流、限流、过载、半途断流、只有前导、超慢首字、空响应。
- [ ] 可见结果：合入后手动触发 `perf.yml`，它输出直连底噪报告。
- [ ] 验证：同一提交连跑两次，p50 相差不超过 10%。
- [ ] 性能：直连 p99 底噪超过 0.5 ms 时，报告标为无效。先解决噪声，再往下走。

### PR 03：可行性试验（关口 G1）

依赖：02。产出：`docs/benchmarks/g1.md`。试验代码留在分支上，不合入。

唯一改动：用最小的 Rust 骨架检验核心假设。骨架包含监听、鉴权、一个上游、SSE 直通、八个钩子和零件的最小版本、SQLite 写线程、转换库。

- [ ] 测出架构文档第 22 节的全部指标。系统分配器和 mimalloc、fat LTO 和 thin LTO 各一组。
- [ ] 钩子的代价：零个功能、19 个空功能、19 个全部关闭，三组对比。用进程内微基准测每请求纳秒数和分配次数。端到端延迟只报告。
- [ ] HTTP 库能不能区分“复用连接断开”和“新连接断开”。R11 和 R16 靠它区分。不能就自己给连接打标记。
- [ ] 上游对 SSE 是否真的会压缩，发 `Accept-Encoding: identity` 后是否停止。
- [ ] 转换库能单独编译，记录依赖数、体积和编译时间。TLS 库能在 musl 上构建。
- [ ] 转换库的“解码、逐事件、编码”中间能插入我们的 `convert` 钩子。证明方式是 `apply_patch` 往返一次，流式和非流式各一。
- [ ] 没有签名的推理（DeepSeek、Kimi）能在块结束时封装，下一轮由客户端带回。
- [ ] 用 8 个一致性用例试跑转换：签名回传、跨厂商签名、历史推理回传、自定义工具往返、并行工具、用量、截断流、`cache_control`。
- [ ] 在 Actions 里用假密钥运行真实的 `claude` 和 `codex`，接 mock 完成一轮带工具调用的对话。
- [ ] Claude Code 接受带 `elaina:` 前缀的签名，下一轮原样带回。
- [ ] mock 在输出中途停 330 秒，期间每 30 秒只发保活。两个客户端都不断线，也不报解析错误。
- [ ] 判定 G1，见第 8 节。

### PR 04：契约、钩子与协议基础

依赖：03 通过。文件：`crates/elaina-contract`、`crates/elaina-wire`、其余 crate 和 `features/*` 的空壳、根 `Cargo.toml`、`apps/elainahub`、`xtask`、`ci.yml`、`tests/fixtures`。

唯一改动：定下共享类型、端口、八个钩子、`Parts`、`Table` 和清单格式。实现 SSE 分帧、顶层扫描、`model` 拼接、用量提取、错误归一化、头的脱敏。

- [ ] 除 `model` 以外，输出字节与输入完全一致。任意位置切分输入，分帧结果相同。
- [ ] HTTP 503 与流内过载事件得到同一个错误类别。
- [ ] `xtask arch` 双向检查生效。分别加一条违规依赖、删一条已声明的依赖，都会失败。
- [ ] `xtask features` 生成 `docs/features.md`。两个功能声明写同一字段时失败。来源是 LGPL 却写“移植”时失败。
- [ ] 去掉全部功能能编译。
- [ ] 编译期保证：钩子的上下文里没有凭据，`SentHeaders` 只有 `Redactor` 能打开。
- [ ] 性能：1 MiB 请求体扫描并拼接，额外分配不超过 4 KiB。

### PR 05：路由

依赖：04。文件：`crates/elaina-route`。

唯一改动：选择、冷却、判定表、故障转移状态机、选择原因。纯逻辑，时间由参数传入。它只认识“首选和回避”，不认识粘性或额度。

- [ ] 判定表每一行至少一个用例，并证明每一行都走得到。
- [ ] 随机不变量：不越过明确冷却；同一轮不重复；至多 4 次；首选不影响重试；提交后不再转移；回避只在同层还有别家时生效，且优先于首选。至少 4,000 组配置、16 万次请求。
- [ ] 换了新密钥后，旧冷却不再生效。登录直通时，A 账号的冷却不影响 B 账号。
- [ ] 只有一个上游时，复用连接断开会在同一候选上重放一次。
- [ ] 性能：10 个上游、每个 5 个密钥时，每次 `step` 不超过 5 µs 且零堆分配。

### PR 06：配置、渠道与密钥

依赖：04。文件：`crates/elaina-config`、`channels/`、`config.example.toml`。

唯一改动：读写 TOML、校验、热重载、密钥加密、渠道预设、模型目录 `assets/models.json`，以及首次启动时生成管理密钥。

- [ ] 经接口修改一个字段后，注释和其余内容逐字节不变。
- [ ] 写入过程中强杀进程，重启后得到旧版或新版，没有半个文件。
- [ ] 两处同时修改，后写者收到版本冲突。错误的配置不替换正在使用的快照。
- [ ] 新增一家渠道只加一个文件，不改代码。
- [ ] 含有未编译功能的配置能启动，只告警。
- [ ] 性能：100 个上游的配置加载不超过 20 ms。

### PR 07：上游

依赖：04。文件：`crates/elaina-upstream`。

唯一改动：连接池、代理、拨号检查、注入 API 密钥，并交回实际发出的头，类型是不透明的 `SentHeaders`。

- [ ] 重定向到其他主机时，密钥不会被带过去。
- [ ] 代理不通时报错，抓包确认没有直连。
- [ ] 上游收到的 `Accept-Encoding` 是 `identity`。
- [ ] 元数据地址被拒绝；私网地址需显式允许；fake-ip 网段可用。

### PR 08：写库引擎与日志

依赖：04。文件：`crates/elaina-store`、`crates/elaina-telemetry`。

唯一改动：队列、写线程、成批提交、降级、建表版本，加上四张基础表、查询和给功能用的 `StoreHandle`。

- [ ] 写线程停住 10 秒，入队仍立即返回，降级次数可读。
- [ ] 写入中强杀进程，已提交的数据完整。磁盘写满时请求照常成功。
- [ ] 一批里有一条坏记录，其余照写，坏的那条有错误日志。
- [ ] 性能：入队不超过 10 µs。写线程每秒至少 5,000 个请求。基础日志不超过 450 字节/请求。

### PR 09：直通网关（关口 G2）

依赖：05、06、07、08。文件：`crates/elaina-relay`、`crates/elaina-server`、`apps/elainahub`、`tests/e2e`、`Dockerfile`。

唯一改动：第一次端到端可用。四种协议直通，内置通用 agent 模式，结束事件后短等用量。

- [ ] 可见结果：Actions 产出可下载的二进制。CI 里真实的 `claude` 能通过它完成一轮对话。
- [ ] e2e：限流后换上游、提交前断流后换上游、提交后断流得到原生错误事件、客户端取消不惩罚上游。
- [ ] e2e：提交前上游沉默时，客户端收不到任何字节，换家后正常；全部失败时返回真实状态码。
- [ ] e2e：架构文档 15.1 里属于直通和写库的每一行，各验证一次。
- [ ] 用一个只存在于测试里的功能触发钩子 panic。请求照常完成，该功能被停用，日志里有记录。
- [ ] e2e：网关密钥依次放在 `Authorization`、`x-api-key`、`x-goog-api-key`、`x-elaina-key` 和 `?key=`，mock 上游一次都看不到。
- [ ] 恶意 Host、`Origin: null`、重复的 `model` 键都被拒绝。容器按示例命令启动后能连上。
- [ ] 性能：架构文档第 22 节的指标达标，“全部功能打开”那一行除外，它在 PR 18 判定。

### PR 10：往返头与事实

依赖：G2。模块：`ft-headers`、`ft-facts`、`ft-turnstate`。

- [ ] 一次请求能查到四个方向的头。换过上游的请求，每次尝试各有一份。
- [ ] 把已知密钥放进每一个请求头和响应头各发一次，包括 `user-agent` 和 `record` 里指定的头，然后在整个数据目录里搜索，一次都找不到。
- [ ] 流内的头按同一套规则处理，流内给出的 turn-state 也能被隔离。
- [ ] 上游错误正文里回显了密钥时，`err_msg` 里没有它。
- [ ] 换密钥后，发出的请求里没有上一把密钥的 `x-codex-turn-state`。
- [ ] 性能：头、事实全开不超过 1,600 字节/请求。同一客户端发 1,000 次，模板数不增长。

### PR 11：管理 API

依赖：10。文件：`crates/elaina-admin`、`apps/elainahub`、`docs/admin-api.md`。

- [ ] 推理密钥调用管理接口返回 403。检测密钥调用其他任何接口返回 403。
- [ ] 已保存的密钥无法读回。新建客户端密钥时，完整值只出现在那一次响应里。
- [ ] 同源页面能保存配置。跨源页面和 `Origin: null` 被拒绝。
- [ ] `/features` 能看到启用状态、出错次数和来源。关掉 `ft-headers`，下一个请求就不再记录头。
- [ ] 请求详情里有选择原因和跳过了谁。去掉一个功能后，它的字段消失，接口不报错。
- [ ] `elainahub admin reset-key` 和 `elainahub feature purge` 可用。
- [ ] 性能：10 万条日志时，最近 50 条查询不超过 20 ms。

### PR 12：降智检测

依赖：11。模块：`ft-model-check`，加上 `/facts` 和 `/findings` 接口。

- [ ] 用录制样本验证六种情况：一致、头不一致、正文不一致、Claude 流中途回退、标题请求用小模型、完全没有报告。最后一种得到“数据不足”。
- [ ] 升级检测器版本后，旧事实被重新检查，结论不重复。重启后累计状态接着算。
- [ ] 检测密钥能读事实、附带头、写结论。没有样本的结论也能写入。
- [ ] 附一个 30 行以内的 Python 示例：读事实、写结论。它就是你以后写检测方法的起点。
- [ ] 关掉它，转发和日志不变。

### PR 13：转换模块组

依赖：04。模块：`translate-respan`、`ft-signature`、`ft-reasoning-carry`、`ft-custom-tools`、`ft-cache-marks`、`ft-loss-report`。

- [ ] 18 类一致性测试全部通过：[01-protocol.md](docs/research/01-protocol.md) 第 4 节的 15 类，加上历史推理回传、自定义工具往返、跨厂商签名。
- [ ] 收到推理增量后 50 ms 内有输出。
- [ ] 每个补丁模块单独去掉，只有它负责的用例失败。
- [ ] 公开签名里没有第三方类型。
- [ ] 性能：每个流式事件转换不超过 50 µs。

### PR 14：agent 模块组

依赖：G2、10、13。模块：`agent-claude-code`、`agent-codex`、`cred-client-login`。另改 `crates/elaina-relay` 和 `apps/elainahub`：转换路径、`convert` 的调用、转换流的保活、向官方取模型列表。

- [ ] 在 Actions 里运行真实的 `claude` 和 `codex`，经直通和经转换各完成一轮带工具调用的对话。Codex 经转换后仍能用 `apply_patch` 改文件。
- [ ] 模型列表在 100 ms 内返回，且不重定向。
- [ ] 转换流在上游只发 ping 时，客户端每 30 秒收到一次保活。非流式响应里没有保活。
- [ ] 登录直通时，Codex 能看到官方模型和网关别名合并后的列表。
- [ ] 先直通 A 家，换到 B 家的同协议地址，再换回 A 家，确认 B 家的签名原样发给了 A 家。真实厂商会不会拒绝，留到 v0.1 之后用真实密钥确认。
- [ ] 登录直通：用**假凭据**核对去向。凭据只到官方主机，转移到别家前已清除，日志里没有。上游返回 401 时原样返回，且该上游没有被停用。

### PR 15：选路模块组

依赖：11、14。模块：`ft-affinity`、`ft-scene`、`ft-quota-window`、`ft-empty-guard`。

- [ ] 同一会话连续 20 次请求落在同一上游。该上游失败时照常换家。
- [ ] 五种请求类别分别进入对应模型。
- [ ] 额度窗口显示的数值与响应头一致。只有一把密钥时，额度快用完也照常使用。
- [ ] 打开 `ft-empty-guard` 后，流式空回复会换下一家。全部为空时，客户端收到最后一次空回复，不是错误。
- [ ] `count_tokens` 被限流后，同一模型的对话请求不受影响。

### PR 16：记账模块组

依赖：G2。模块：`ft-cost`、`ft-bodies`，加上每周更新价格的工作流。

- [ ] 四种用量口径各有一个真实样本，花费与手工计算一致。
- [ ] 价格异常变动不会自动写入，会列在 PR 说明里。任一来源不可用时任务失败并可见。
- [ ] 队列满、明细被丢时，小时花费仍然增加。
- [ ] 失败正文里回显了密钥时，解压 `bodies.db` 的内容后搜索不到它。
- [ ] 性能：内嵌价格压缩后不超过 300 KB。

### PR 17：界面（需要你看过）

依赖：11、12、15、16。文件：`ui/`、`crates/elaina-admin`（内嵌静态文件）、`bot.yml`、`ci.yml`。

- [ ] 从零开始，不看文档，能完成加上游、建模型、接入 Claude Code。
- [ ] 功能页能开关每个模块，并点进来源仓库。没编译进来的模块不显示对应面板。
- [ ] 每页附深色、浅色、手机宽度的截图，由 Actions 生成。
- [ ] 去掉 `ui` 特性后仍能编译，e2e 全过。
- [ ] 性能：压缩后不超过 150 KB。空闲内存增加不超过 1 MiB。
- [ ] **等你确认后再合入。**

### PR 18：加固

依赖：全部。文件：跨模块的小修，`docs/security.md`。

- [ ] 架构文档第 20 节的每一行都有一次实际攻击尝试和结果。
- [ ] 架构文档 15.1 的每一行都有一次实测。
- [ ] 连续运行 5 小时压测，内存没有持续增长。
- [ ] 独立审查代理从安全和正确性两个角度各审一遍。
- [ ] 性能：全部功能打开，重跑全部指标，仍低于不合格线。“全部功能打开”那一行在这里判定。

### PR 19：发布 v0.1

依赖：18。文件：`.github/workflows/release.yml`、`docs/getting-started.md`。

- [ ] 所有产物都能启动并通过健康检查，来源证明可以验证。
- [ ] 按入门文档在干净机器上走一遍。

## 8. 关口

**G1：PR 03 之后。** 通过之前不写任何功能模块。

| 情况 | 动作 |
|---|---|
| 全部达标 | 继续 PR 04 |
| 内存、延迟或体积超过不合格线 | 优化一轮后复测 |
| 复测仍不达标 | 停止自研，给你数据，改走组合方案 |
| 19 个空功能打开后，每请求多花 100 µs 以上，或直通分块出现分配 | 合并钩子点，或把功能移到后台 |
| mimalloc 让空闲内存超过 25 MiB | 改回系统分配器，前提是延迟仍达标 |
| 转换库里插不进 `convert` 钩子 | 把它的源码收进 `translate-respan` 目录修改，许可证允许 |
| “自定义工具往返”或“签名回传”补不上 | 换 Switchyard，转到 Gemini 的能力推迟。这两项是必过项 |
| 其余 6 个转换用例里有 3 个以上补不上 | 同上 |
| 其余 6 个里只有 1 到 2 个补不上 | 继续，写进已知缺口，请求里出现时在日志标出 |
| CI 热缓存超过 10 分钟 | 先拆分编译和缓存，解决后再继续 |
| 连续 3 次因底噪过大而无效 | 改用成对差值的置信区间上界判定，并在报告里写明 |
| `claude` 或 `codex` 不能用假密钥在 CI 里跑 | 改用录制的真实请求回放，真实客户端验收移到 v0.1 之后由你完成 |
| 某个客户端不接受保活 | 对它关闭保活，由客户端自己的 300 秒超时处理 |

**G2：PR 09 之后。** 直通网关指标达标，且 CI 里真实的 Claude Code（或 G1 选定的替代验收）跑通，才继续做功能模块。不达标时优化一轮，仍不达标就停下，把数据交给你。

## 9. 风险

| 风险 | 可能性 | 应对 |
|---|---|---|
| 转换库停更或大改 | 高 | 锁版本；只在一个目录里；许可证允许收进仓库；多数请求走直通，不经过它 |
| 客户端协议频繁变化 | 高 | 直通不解析未知字段；差异收在 `agent-*` 模块；真实客户端进 CI |
| 只靠远程编译，迭代慢 | 高 | `cargo check` 最先反馈；模块小，能并行编译；检测方法可以用脚本写 |
| 模块太多，互相影响 | 中 | 禁止互相依赖；CI 检查字段冲突；夜间逐个去掉编译 |
| 降智检测漏报或误报 | 高 | 只提示；一致写“未见证据”；显示覆盖率 |
| 头里有没认出来的秘密 | 中 | 名字宽匹配；值里含已知密钥就不存；请求头默认不存陌生值。藏在陌生响应头里、网关从没见过的秘密挡不住 |
| 性能目标在公用 runner 上测不准 | 中 | 成对测量，噪声过大就标无效 |
| 重放导致重复计费 | 低 | 只一次、可关闭、日志标出 |

## 10. 还没有证明的事

- 所有 Rust 接口都是草案，没有编译过。钩子的实际开销没有测过。
- 性能目标来自第三方数据的推断，要等 G1 实测。写库速度是用 Node 测的，不是 Rust。
- 同协议换厂商再换回时，签名会不会被拒。这是推断，等 v0.1 之后用真实密钥确认。
- 转换库没有单独试用过。三个缺口来自读代码，要在 G1 里复现。
- Claude Code 是否接受带前缀的签名，Codex 是否接受注释行保活。
- 登录直通能否用于 ChatGPT 个人套餐。官方文档在企业版目录下，要等 v0.1 之后由你用真实登录确认。
- 现在被降级的账号，响应里报告的是哪个模型。找到的抓包来自 9 月。这决定首个检测器今天能抓到多少。
- 提示词缓存按密钥还是按组织隔离。这决定同一组织多密钥时粘性有多重要。

已经验证过的：路由选择逻辑原型（16 万次模拟请求，0 次违规，不含后来新增的六条规则）；新的数据库结构（4 万个请求，外键和级联删除正确，四个方向的头每请求 863 字节）；上面每条来源链接的文件和行号都在对应提交里存在。

## 11. 收到“执行”之后

1. 建公开仓库，推送现在的本地历史，再做 PR 01。
2. 按第 7 节推进，每个 PR 自行验证和合入。唯一例外是 PR 17，等你看过界面。
3. 到 G1 和 G2 时向你报告实测数字。达标就继续，不达标按第 8 节处理。
4. 需要真实密钥的验收放在 v0.1 之后，由你在自己的机器上填写密钥。密钥不进仓库，也不进 Actions。

提交遵守约定式提交，只在有阶段性成果时提交。你后面提到的新项目，按 [调研总结](docs/research/README.md) 第 6 节的流程并入。
