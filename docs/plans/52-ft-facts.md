# 52 ft-facts：每次尝试的事实

**形态**（卡 01、02）：内置插件，`record`。请求扫描、事件口、解析（`Parsed`）在核心，因为多个插件共用；本插件只管写表。

## 用户看到什么
请求详情里每次尝试一栏：客户端要的、实际发出的、响应头报告的、正文首个和末个报告的模型；强度与档位（发出/报告）；推理 token；首事件与总时长；结束原因；回退；安全缓冲；指纹串。缺的显示「未报告」。

## 别人怎么做，弱在哪
- codex `codex-rs/codex-api/src/sse/responses.rs:207-226`（Apache-2.0）读流内 `openai-model`，只给客户端自己用，不落库。
- cpr-jzjc `backend/src/passive.rs:283-346`（MIT）取首个 `top_p` 与模型；只记每账号最近一次，且为此上了热路径中间件。
- codex-retry-gateway `gateway.mjs:173-175` 读推理 token；无许可证，只借想法。它解析整条响应。

## 选择
按 51 共享结构：请求事实来自唯一一次扫描；响应事实由写线程解析事件切片和响应头。弃用现在的「头 4 KiB + 尾 16 KiB」：结束事件会回显整段指令和工具，`model`、`top_p` 可能落在两段之外（推断，验收里复现）。
放弃：热路径逐事件解析 JSON；全量缓存响应。

## 算法与复杂度
请求 O(B)；响应分帧 O(总字节)，切片零拷贝（跨块时拼一次），额外空间有上限；写线程解析 O(事件字节)。
事件白名单：`response.created/completed/incomplete/failed/metadata/headers`、`message_start/message_delta`、`content_block_start`（仅 fallback）、Chat 首块与带 `usage` 块、Gemini 首末块。非流式响应取整个正文（上限 256 KiB，超过取首尾并标「部分」）。

## 数据与字节
表 `ft_facts`（架构 17 节原样），加列 `cache_read`、`upstream_request_id`、`session`、`prefix`（改计划，约 +20 字节）。计划实测本表合计 +143 字节/请求。

| 项 | 下界 | 计划 | 建议 |
|---|---|---|---|
| 热路径 | 找行边界 | head/event/done 三钩子 | 事件口存切片，0 解析 |
| 分配/请求 | 1 | Slot + MetaEvent | 1 个切片 Vec |
| 依赖/行数（估） | 无 | serde_json，约 500 行含钩子 | 同依赖，约 250 行 |

## 热路径开销
每块一次 `memchr` 换行和前缀比较。未实测，验收要量。

## 误报与措辞
事实不下结论。注明「上游自报，可被中转改写」。

## 失败路径
事件超 256 KiB：丢该事件并记 `partial`。JSON 解析失败：字段留空并累加解析错误计数。上游忽略 `accept-encoding: identity` 返回压缩体：完整性一栏写「无法读取」（`partial` 为 2）。客户端中断：按已收事件落库。

## 文件
`src/scan.rs`、`src/proxy.rs`、新 `src/tap.rs`、`plugins/ft-facts/`、存储、`src/types.rs`。

## 验收（mock）
mock 发 200 KiB 指令回显的流，模型只在事件里：首末模型、强度、推理 token 齐全；换家的请求有两行；任意切块边界结果相同；直通字节与上游一致。
