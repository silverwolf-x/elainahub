# 11 协议转换（translate）

## 用户看到什么
只有 Chat 接口的便宜渠道，也能给 Claude Code 和 Codex 用。渠道有原生接口时永远走原生，一个字节不改。日志标明「经转换」和丢了哪些字段。

## 别人怎么做，弱在哪
| | respan（计划选的） | pansy `proto/` | Switchyard | axonhub `llm/` |
|---|---|---|---|---|
| 许可证 | MIT/Apache | MIT | Apache-2.0 | LGPL，只借想法 |
| 我们要多带的 crate | **+52**（其中 7 个 ICU 数据库） | 0，拷源码 | 未算 | |
| 历史推理给 Chat 上游 | 静默丢弃，`openai/request.rs:312-316` | 有，`chat.rs:317-319` | 有 | 有 |
| Codex 自定义工具 | 丢弃，`responses/request/settings.rs:131-134` | 有，`responses.rs:78-101、582-606` | 只在同协议 | 有 |
| 跨厂商签名 | 会混用，`responses/request/write.rs:268` | 打标记，`proto/mod.rs:134-201` | 前缀封装 | 伪造签名 |
| `cache_control` | 有 | **没有** | 有 | 有 |
| 并行工具交错 | 有处理 | 没有核实 | 有 | 有 |
| 规模 | 15,586 行，不含测试 | 4,755 行，含测试和 Gemini | | |

基线是 76 个 crate，加 respan 变成 128 个。+52 由脚本按 crates.io 索引算出，近似值。

## 选择（改计划）
以 pansy 的 `ir.rs`、`proto/*.rs` 为底移植进 `plugins/translate/`，补它缺的三样。计划写明「转换库补不上自定义工具和签名就换库」，respan 恰好缺这两样，补丁要在它的中间表示外面再包一层，而 pansy 已经有。用户后来又要求依赖尽量少。

| 项 | 下界 | respan 加补丁 | 移植 |
|---|---|---|---|
| 请求 | O(B)，解析一次、写一次 | 解析、转换、补丁再各走一遍 | O(B)，一棵 `Value` 树 |
| 每事件 | 一次解析一次写 | 同左加补丁 | 同左 |
| 新增 crate | 0 | 52 | 0 |
| exe 增量 | | 未测 | 未测 |
| 自己维护的行数（估） | | 补丁 900 | 3,300 |
| 协议更新 | | 上游跟进 | **自己跟进** |

最后一行是真实代价：多维护约 2,400 行，换来少 52 个依赖和不必跟上游的缺陷较劲。接口是卡 01 的 `convert`，以后想换回 respan 只换这一个插件目录。

## 覆盖
Messages、Responses、Chat 两两互转，三者都能转给 Gemini 上游。Gemini 客户端也能用另外三种接口的渠道（优先 Responses，其次 Messages、Chat）。转换后的流一律是 SSE：不带 `alt=sse` 的 `streamGenerateContent` 期望 JSON 数组，这种还不支持。`count_tokens`、`compact` 不转换，没有同协议候选时返回 404 或明确报错。

## 发给登录后端的正文
基准：openai/codex main（2026-12-28 查）`codex-rs/codex-api/src/common.rs` 的 `ResponsesApiRequest`、`codex-rs/core/src/client.rs` 的 `build_responses_request`；AxonHub `llm/transformer/openai/{codex,responses}`、`anthropic/claudecode`（只看行为，LGPL 不抄；只作对照，它多出来的行为要等单独调研后再定）。“补”指客户端没给才补。

| 字段 | 官方 Codex | AxonHub | 我们转出来的 |
|---|---|---|---|
| instructions | 基础指令作为 input 里的一条消息 | system 拼成 instructions | system 拼成 instructions，没有就不写 |
| input | message、function_call、function_call_output、reasoning | 同 | 同；对话中间的 system 记作 user；客户端发来一句话的字符串，包成一条 user 消息 |
| tools | function，strict 默认 false | 同 | function，strict 照客户端 |
| tool_choice | auto | 照客户端 | 照客户端，补 auto |
| parallel_tool_calls | 按模型 | 固定 true | 照客户端，补 true |
| reasoning | effort 默认随模型，summary 默认 auto | summary 补 auto | effort 照客户端，summary 为 auto |
| include | reasoning.encrypted_content | 补 | 补；密文下一轮经签名带回 |
| store / stream | false / true | 强制 | 强制 |
| service_tier | 配置了才发 | 照客户端 | Chat、Responses 照客户端；Messages、Gemini 丢 |
| prompt_cache_key | 会话编号 | 没有就由会话编号加对话锚点生成，头里没有会话时生成 UUID | 客户端的 prompt_cache_key（Chat、Messages 的短 user 也会进来），否则请求头的会话编号（至多 64 字节），都没有不写 |
| text | verbosity、format | json_object 时保证 input 里有 json | 照客户端 |
| client_metadata 和身份头 | 发 | 伪造 | 不造 |

Claude 登录账号（正文没有另外复写）：`max_tokens` 必写；`anthropic-version` 和 `anthropic-beta: oauth-2025-04-20` 由网关加；`cache_control` 照客户端、至多 4 个，网关从不自己加。AxonHub 另外会在没有断点时补顶层 `ephemeral`、开着推理且强制工具时关推理（我们只对非 adaptive 的旧款关），这两条没做；它还加 Claude Code 的系统提示词、user_id、工具名前缀和计费指纹，我们不加。**没对 Claude 官方后端实测**；上游拒绝时原话返回给客户端。

## 硬性要求（计划 12 节，全部保留）
- 每个推理增量立即输出，不等签名。
- 并行工具不交错，后来的块排队。
- 上游中断输出错误事件，不补假结束。
- 缺 `max_tokens` 时按模型目录填，没有目录填 32,000。
- 不换算 temperature。`n > 1` 返回 400。
- 30 秒没有输出而上游还活着：核心补保活，Messages 用 `event: ping`，其余用注释行。Codex 接不接受注释行没有核实。

移植时另修三处：pansy 的 `Decoder` 每行分配一次并从头移动缓冲，换成核心 `tap.rs` 已分好的事件；`Event` 的字符串改为借用；请求里的图片大块数据不复制两次。

## 失败路径
遇到只有原厂能执行的内置工具（网页搜索等）：默认去掉它继续，工具名记进丢失报告。Codex 默认带 `web_search`，一律拒绝的话只有 Chat 的渠道给不了它用。设置里可改成拒绝：该候选转不了，记 R14，换下一个；没有别的候选时返回 400 并写明工具名。正文不是合法 JSON：400，不惩罚上游。上游回了不认识的事件：跳过并计数。单个事件超过 16 MiB：按上游错误处理。插件 panic：提交前换原生候选，提交后发错误事件。

## 文件
`plugins/translate/src/{lib,ir,messages,responses,chat,gemini}.rs`；`THIRD_PARTY_NOTICES.md` 记 pansy 提交 2c32011。

## 验收
- 18 类一致性用例（计划 PR 13）全过，合成一个表驱动的常驻测试。
- 收到推理增量到写出 ≤ 50 ms，mock 逐个发。每事件 ≤ 50 µs。
- 1 MiB 请求转换 ≤ 20 ms。
- 去掉本插件后同协议直通不变，跨协议返回明确错误。

## 待你定
移植（推荐，自己跟进协议变化）还是 respan（+52 个 crate，仍需约 900 行补丁）。
