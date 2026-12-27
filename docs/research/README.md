# 调研总结：借鉴了什么，避开了什么

本文汇总 2026-12-27 的两轮调研。它回答三个问题：看了哪些项目，每个好点子用在哪里，哪些做法我们不学。详细证据在十份分报告里。

| 报告 | 内容 |
|---|---|
| [01-protocol.md](01-protocol.md) | 四种协议的转换、流式状态机、可复用的库、15 类常见缺陷 |
| [02-routing.md](02-routing.md) | 路由、冷却、故障转移、会话粘性，含伪代码 |
| [03-features.md](03-features.md) | 功能矩阵、用户真实诉求、客户端兼容、界面体积 |
| [04-storage-obs.md](04-storage-obs.md) | 数据库、日志、价格、缓存 |
| [05-extensibility.md](05-extensibility.md) | 插件机制、模块边界、MCP、上下文压缩 |
| [06-perf-sec-ci.md](06-perf-sec-ci.md) | 性能数据、安全事件、合规、许可证、CI |
| [07-codex-proxy-pansy.md](07-codex-proxy-pansy.md) | Codex Proxy RS、它的插件和 pansy 的机制 |
| [08-degradation.md](08-degradation.md) | 降智的已知事实、检测信号、缓解办法和不能做的事 |
| [09-axonhub-latency.md](09-axonhub-latency.md) | axonhub 变慢的根因、转换质量对比、功能抽取表 |
| [10-build-and-write-path.md](10-build-and-write-path.md) | 构建配置对比、日志写入基准、头的存储 |

方法：用 GitHub 搜索筛出 258 个仓库，查了约 55 个网关的元数据，浅克隆 26 个并阅读源码。第二轮又读了 17 个。没有构建或运行其中任何一个，所以它们的性能数字都是自报或第三方数据。分报告里的 `仓库/路径:行号` 对应下表的 commit。

## 1. 精读的 26 个项目

按 star 排序。许可证是 GitHub 识别的结果，axonhub 有例外，见第 5 节。

| 项目 | star | 语言 | 许可证 | 我们从它这里得到 |
|---|---|---|---|---|
| [farion1231/cc-switch](https://github.com/farion1231/cc-switch/tree/6738a51ed00cf52aeae624c042a33f571826e2ee) | 164,313 | Rust | MIT | 改客户端配置的教训。它的写配置功能不采用，网关不碰客户端文件 |
| [headroomlabs-ai/headroom](https://github.com/headroomlabs-ai/headroom/tree/3249bb0de80f23eec91e6c68a50ac537c7b05844) | 82,644 | Python | Apache-2.0 | 上下文压缩的利弊证据 |
| [router-for-me/CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI/tree/41c5a700726273757b3b754fea054f6ebc31e68d) | 61,363 | Go | MIT | 协议细节、`/v1/models` 按客户端换形状、可选的外部上游 |
| [QuantumNous/new-api](https://github.com/QuantumNous/new-api/tree/47c24526664ac48bb851670f39020f603bc1064b) | 54,264 | Go | AGPL-3.0 | 只看思路：渠道与价格同步 |
| [yetone/magpie](https://github.com/yetone/magpie/tree/2cd4f5c330c40ec4e31f9fae2fd7243bd47a0ac7) | 52,629 | Go | MIT | “所有套餐一个池”的体验。它改客户端配置的做法不采用 |
| [Wei-Shaw/sub2api](https://github.com/Wei-Shaw/sub2api/tree/97961b43669befc1e4f8eb8771405adcc60d889c) | 48,202 | Go | LGPL-3.0 | 只看思路：额度窗口、Codex 目录分流 |
| [musistudio/claude-code-router](https://github.com/musistudio/claude-code-router/tree/6b6ca0cbc47398fb95d55cf01cc5734d45da1130) | 38,720 | TypeScript | MIT | 声明式规则、子代理选模型 |
| [decolua/9router](https://github.com/decolua/9router/tree/e6214d74f5830fb8f2301cdf449d471031f0e154) | 33,710 | JavaScript | MIT | 空响应预读 |
| [maximhq/bifrost](https://github.com/maximhq/bifrost/tree/d53e3f8fb720b9b76f874bcc62a0af2173301482) | 10,694 | Go | Apache-2.0 | 失败分类枚举；插件流水线的教训 |
| [tbphp/gpt-load](https://github.com/tbphp/gpt-load/tree/d10066049c55db8bf4648ac39dac28ca4f0d2a9e) | 7,276 | Go | MIT | 健康判断与调度的分层，冷却和绑定默认值 |
| [agentgateway/agentgateway](https://github.com/agentgateway/agentgateway/tree/86fef7a4034564027111ff532c3616bde0888550) | 7,074 | Rust | Apache-2.0 | 直通解析、测试夹具、旁挂 MCP |
| [looplj/axonhub](https://github.com/looplj/axonhub/tree/19146b488d5bc4a442a20e36437450c1a511bd99) | 5,573 | Go | Apache-2.0 | 大库 VACUUM 与流缓冲的教训 |
| [cpamp-hq/cpamp](https://github.com/cpamp-hq/cpamp/tree/0b7a8c15a198f840da35a5f7fcde92069b270585) | 4,173 | Go | MIT | 从响应头还原额度窗口 |
| [BenedictKing/ccx](https://github.com/BenedictKing/ccx/tree/8a53a09f23ac2bc19e714ec7a3c347dc785c962c) | 3,979 | Go | MIT | 文件为准的配置：原子写、备份、热重载 |
| [NVIDIA-NeMo/Switchyard](https://github.com/NVIDIA-NeMo/Switchyard/tree/718e0ef1efcce6eeec84948c45bd72705d3bf3a0) | 3,937 | Rust | Apache-2.0 | 备选转换库、无损往返测试方法 |
| [ding113/claude-code-hub](https://github.com/ding113/claude-code-hub/tree/9c7e4ea8cdd9bafa10e7cfafc60e94c48016d9e4) | 3,394 | TypeScript | MIT | 流式闸门、决策链展示 |
| [cita-777/metapi](https://github.com/cita-777/metapi/tree/672577f81095e44364b10a56912ecf02f363d763) | 3,350 | TypeScript | MIT | 路由解释接口 |
| [bestruirui/octopus](https://github.com/bestruirui/octopus/tree/5dc0cf4e2a3971f2b30d91932ba9826954412a30) | 2,763 | TypeScript | AGPL-3.0 | 只看思路：个人规模的数据模型 |
| [respanai/respan-gateway](https://github.com/respanai/respan-gateway/tree/1bfda572988ff062ee9ffe11ce168514a0b6d48f) | 1,628 | Rust | Apache-2.0 | 首选转换库、小 crate 划分 |
| [ENTERPILOT/GoModel](https://github.com/ENTERPILOT/GoModel/tree/51e11f61467fef933a47bf82334d39f0db1697ae) | 1,500 | Go | MIT | virtual model、最轻控制台、分配上限测试、真实录制样本 |
| [smg-project/smg](https://github.com/smg-project/smg/tree/0802d3c4dd3407a02ed00904404ba5a4f3ce5c9d) | 793 | Rust | Apache-2.0 | 请求体单次扫描、按官方文档整理的协议用例 |
| [caidaoli/ccLoad](https://github.com/caidaoli/ccLoad/tree/86c91c586a019be2e9c5486e4844c08ce328b5f3) | 452 | Go | MIT | 5 小时与 7 天窗口识别、错误分类 |
| [thushan/olla](https://github.com/thushan/olla/tree/d1935161ab266985777d53b67452ec9538e3c972) | 363 | Go | Apache-2.0 | 关闭自动解压、Host 与端点设计 |
| [LeenHawk/gproxy](https://github.com/LeenHawk/gproxy/tree/fcd921616a10528d06a2571f1ec84ed8ee3fa746) | 331 | Rust | AGPL-3.0 | 只看思路：计费量互斥 |
| [atopos31/llmio](https://github.com/atopos31/llmio/tree/516fa32c8f4155cb1302f03650f40154c9d22865) | 327 | Go | MIT | 最小实现参照 |
| [api7/aisix](https://github.com/api7/aisix/tree/b2a819c6de0397f732b21733a197ca19da1e701b) | 256 | Rust | Apache-2.0 | 同协议直通、JSON 拼接 |

另外查过但没有精读的有：LiteLLM、Portkey、OmniRoute、Plano、higress、Helicone、one-api、one-hub、claude-relay-service、RouteLLM、opencodex、ThinkWatch-Lite、model-hotel 等。tensorzero 已归档。

### 1.1 第二轮核实增加的 17 个项目

| 项目 | 许可证 | 看它的原因和结论 |
|---|---|---|
| [zyycn/codex-proxy-rs](https://github.com/zyycn/codex-proxy-rs/tree/f292d403b49d8739a429bc8ee1ca1f1d588b889e) | Apache-2.0 | 专门服务 Codex 的 Rust 网关。取依赖检查、队列字节上限、复用连接时清旧头 |
| [zyycn/codex-proxy-plugins](https://github.com/zyycn/codex-proxy-plugins/tree/b02d267a19fd39bd004f408a685c4db51b555c99) | Apache-2.0 | 它的官方插件集。取“插件拿不到的字段会逼插件进热路径”这条教训 |
| [Victor-Tau/cpr-jzjc](https://github.com/Victor-Tau/cpr-jzjc/tree/546e761cd95634f45738ecbde7007e637a4cce2b) | MIT | 降智检测插件。看它关注哪些响应头，不取它的判定阈值 |
| [lilos/cpr-jzjc](https://github.com/lilos/cpr-jzjc/tree/a78ead75a34a06cd3320e8ac89d8936fc9fce467) | MIT | 上一项的分支，用于对照 |
| [pansy-ai/pansy](https://github.com/pansy-ai/pansy/tree/2c32011859d269d193d3d02636bf33f5b47eb4be) | MIT | magpie 的 Rust 重写。取签名厂商标记和自定义工具转换 |
| [Ikaleio/lm-detector](https://github.com/Ikaleio/lm-detector/tree/8256f190c9cccb72e16ad0d2827e057644f657df) | MIT | 数字指纹识别模型。没有并入，理由见 docs/plans/66 |
| [HoneyMeta/ccfingerprint](https://github.com/HoneyMeta/ccfingerprint/tree/12c8a64d16a749f0b5b24dce70beccc4ca5c7cca) | MIT | 自有基线的长期对比。以后再做 |
| [dzshzx/codexcomp](https://github.com/dzshzx/codexcomp/tree/928722409a3b9ffed792b3e4cb7c2e235c1da2cb) | MIT | 推理长度异常的统计方法。不取折叠续写 |
| [neteroster/CodexCont](https://github.com/neteroster/CodexCont/tree/4f3439aabd111b9542e283364ebb18b7bd1f1f3d) | MIT | 折叠续写。不做 |
| [uf-hy/cpa-plugin-codexcomp](https://github.com/uf-hy/cpa-plugin-codexcomp/tree/0de0a365b19c78f81e3436d60fbe9f405c51fa8c) | MIT | 折叠续写。不做 |
| [nonononull/codex-retry-gateway](https://github.com/nonononull/codex-retry-gateway/tree/ef7fc5a0f9da125b91431cd99bcf6fd9387a53b2) | 未找到 | 命中即重试。不做；多处读取模型名的思路只按行为重写 |
| [Liu-Bot24/chatgpt-route-inspector](https://github.com/Liu-Bot24/chatgpt-route-inspector/tree/e674207f35838d564b8c6a7742f5c3367cbbc643) | 未找到 | 排除后台任务的思路，只按行为重写 |
| [haowang02/codex-candy-eval](https://github.com/haowang02/codex-candy-eval/tree/55905f38b5e20ef73eae6796f4eda7857fe26dbc) | 未找到 | 固定考题。题目和答案已公开，不用 |
| [gylive/ccodex-sleep-state](https://github.com/gylive/ccodex-sleep-state/tree/dab37ce36c48818f81ec15fc152a6c7058991ace) | GPL-3.0 | 采集并注入 turn-state。不做 |
| [ChinaGuCheng/GPT-downgrade-notes](https://github.com/ChinaGuCheng/GPT-downgrade-notes/tree/051f98d7737a7d097629fc932f89ee6d22f18a8c) | MIT | 降智现象笔记。其中规避检测的建议不做 |
| [longbridge/nsh](https://github.com/longbridge/nsh/tree/e89cf5ff3eede5eb614814305775af6fe3307ca0) | Apache-2.0 | NSH 界面框架。取冷代码按体积优化、记录体积变化、只由 main 保存缓存 |
| [huacnlee/cargo](https://github.com/huacnlee/cargo/tree/50f80389b0479e134d39be6d42eb1a939731124b) | MIT 或 Apache-2.0 | NSH 使用的 Cargo 分支。解决多工作区占盘，托管 runner 用不上，不采用 |

“未找到”表示仓库文件列表里没有许可证，只能借想法，不能复制代码。

## 2. 借鉴清单（第一轮）

**每个功能的最终来源和所属模块以 [features.md](../features.md) 为准。** 下表是第一轮调研的记录，保留它是为了能查到当时的理由。

“方式”一列里，**依赖**是直接引用已发布的库，**移植**是带版权声明改写代码，**思路**是只学设计、自己实现。

| 好点子 | 来源 | 用在哪里 | 方式 |
|---|---|---|---|
| 四协议转换 | respan-gateway | `elaina-translate` | 依赖 |
| 同协议只换 `model`，其余字节不动 | aisix、agentgateway、GoModel | `elaina-wire` | 思路 |
| 判定与选择是纯领域包，不碰 HTTP | gpt-load v2 | `elaina-route` | 思路 |
| 判定结果是一个值：范围、是否重试、冷却到何时、规则编号 | gpt-load | 错误判定表 | 思路 |
| 识别 5 小时与 7 天额度窗口 | ccLoad、cpamp | R20 规则、额度面板 | 移植候选 |
| 先扣住前导事件，首个内容出来再提交 | gpt-load、claude-code-hub | 提交点 | 思路 |
| 别名、分组、故障转移合成一个实体 | GoModel 的 virtual model | “模型” | 思路 |
| 按官方请求头区分主会话和子代理 | ccx、Claude Code 官方文档 | 场景路由 | 思路 |
| 配置文件为准，原子写，备份失败就拒绝保存 | ccx | `elaina-config` | 思路 |
| `/v1/models` 按客户端返回不同形状 | CLIProxyAPI、sub2api | `elaina-server` | 思路 |
| 解释“为什么选这条路由” | metapi | 请求详情。`/explain` 放第二版 | 思路 |
| 首页给出可复制的客户端示例 | gpt-load、sub2api | 接入页，只显示不写入 | 思路 |
| 轻量控制台，只在 CI 构建 | GoModel | `ui/` | 思路 |
| 分配次数超限就让 PR 失败 | GoModel | PR 门禁 | 思路 |
| 真实上游录制样本 | GoModel `tests/contract/testdata`（MIT） | 一致性测试 | 移植 |
| 503 个请求样本、516 个响应样本 | agentgateway（Apache-2.0） | 一致性测试，只取输入 | 移植 |
| 计费量互斥，再乘价格 | gpt-load、gproxy | `Usage` 类型 | 思路 |
| 流式读取时关闭自动解压 | olla | `elaina-upstream` | 思路 |
| 小 crate 分层，编译器管边界 | respan-gateway | 整个工作区 | 思路 |

## 3. 不学的做法

| 做法 | 出处 | 后果 |
|---|---|---|
| 单个文件承载核心逻辑 | bifrost `core/bifrost.go` 12,783 行，CLIProxyAPI 冷却文件 6,528 行 | 无法单独维护 |
| 默认口令 | octopus `admin/admin`，9router `123456` | 暴露即失守 |
| 启动或定时自动 VACUUM | axonhub #3141 | 90 GB 库挂起全部请求 |
| 用量只在内存里累计 | octopus README 自述 | 强杀进程就丢 |
| 随机生成 thinking 签名 | axonhub | 上游拒绝，会话损坏 |
| 把每个 429 都当成额度用尽 | CLIProxyAPI #1015 里，上游返回 429 时额度接口仍显示有余量 | 可用的密钥被长时间停用 |
| 绑定的上游失败后不再重试别的 | new-api #4541，CLIProxyAPI #8943 | 一家故障，会话中断 |
| 请求体无上限堆积 | CLIProxyAPI #7946，agentgateway #3184 | 内存耗尽 |
| 未知价格记为 0 | 多个项目 | 成本看起来正确，其实漏算 |
| 每种协议各有一套渠道管理 | ccx | 同一个功能写六遍 |
| 从网关长成桌面平台 | claude-code-router v3，安装包 107 到 123 MB | 偏离用途 |
| 不说明后果就改客户端配置 | cc-switch #1709 换掉 Codex 的内置供应商，claude-code-router #2058 的测试覆盖了真实设置 | 旧会话从列表里消失，用户设置丢失 |

## 4. 用户最在意什么

来自各仓库 issue 的反应数，只代表愿意提 issue 的人。

1. **供应链安全。** LiteLLM 投毒事件的 issue 有 798 个赞，是所有主题里最强的信号。
2. **协议保真。** 工具调用、thinking、压缩接口、流的结束事件。
3. **卡死和首 token 慢。** 需要分开的超时和看得见的首 token 时间。
4. **额度可见。** 什么时候恢复，为什么有额度还报 429。
5. **失败后换谁。** 取消不能算上游失败，空响应要能识别。

这五条加上你提出的降智检测和往返头，决定了首版的重点：少依赖、字节直通、分开的超时、从响应头读额度、可解释的故障转移。

## 5. 许可证

本项目计划用 Apache-2.0。

| 许可证 | 项目 | 我们能做什么 |
|---|---|---|
| MIT | pansy、cpr-jzjc、lm-detector、ccfingerprint、codexcomp、CodexCont、CLIProxyAPI、GoModel、gpt-load、ccLoad、magpie、claude-code-router、cc-switch、9router、ccx、claude-code-hub、metapi、cpamp、llmio | 可引用、可移植，保留版权声明 |
| Apache-2.0 | openai/codex、codex-proxy-rs、nsh、agentgateway、bifrost、aisix、olla、Switchyard、smg、headroom、axonhub 根目录 | 同上，另保留 NOTICE 并注明修改 |
| MIT 或 Apache-2.0 | respan-gateway | 作为依赖使用 |
| LGPL-3.0 | sub2api、`axonhub/llm` | 只看思路 |
| AGPL-3.0 | new-api、octopus、gproxy、Agent2API | 只看思路，不复制，也不逐行改写 |
| GPL-3.0 | ccodex-sleep-state | 不使用 |
| 无许可证 | codex-retry-gateway、chatgpt-route-inspector、codex-candy-eval | 只看思路 |

执行方式：移植的文件在文件头写来源仓库和 commit，根目录放 `THIRD_PARTY_NOTICES.md`，CI 用许可证白名单拦截新依赖。

## 6. 后续加入新项目的办法

你之后提到的项目按同一流程处理，不会打乱现有结构：

1. 查许可证、活跃度、二进制大小。
2. 找出它独有的一到三个长处，写明源码位置。
3. 在 `features/` 下建一个模块，写清单文件，注明来源仓库、提交和许可证。[features.md](../features.md) 由清单生成。
4. 八个钩子和其他零件都放不下时，才讨论改核心或用外部程序。
5. 需要改动已定的决策时，在 [PLAN.md](../../PLAN.md) 的决定表里改，并写明原因。
