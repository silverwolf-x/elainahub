# 94 认出上下文压缩

对话太长时，客户端会让模型把前文压成一段摘要再继续。网关要认得出这次请求，转发不出错，钱算准，并让人看到压缩前后。

依据是三份调研，出处和行号都在里面：`docs/design/notes/compaction-codex.md`、`compaction-claude.md`、`compaction-others.md`。

## 有哪几种

| 种类 | 谁 | 凭什么认 |
|---|---|---|
| `prompt` 客户端自己压 | Claude Code 的 `/compact` 和自动压缩、Codex 本地压缩、Gemini CLI、OpenCode、Kimi 等 | 先看客户端自报：`x-claude-code-request-class`、`x-codex-turn-metadata` 的 `request_kind`、`x-openai-subagent`。没有再看最后一条用户消息的**开头** |
| `remote` 原厂压 | Codex 的 `/responses/compact`，和新写法：普通 `/responses` 里 `input` 末项是 `compaction_trigger` | 路径，或末项的类型 |
| `inline` 边答边压 | Claude 接口的 `compact-*` | 只看响应：`usage.iterations` 里有 `compaction`，或 `stop_reason` 是 `compaction`。请求只是允许压，不算 |

开头的句子放在一张表里，一行一个客户端。只比开头，不比包含：用户粘贴的日志里也可能有这句话。凭句子认的标“推断”。

## 现在错在哪

1. **漏算钱。** Claude 边答边压时，压缩那一轮的用量只在 `usage.iterations` 里，不在总数里。我们只读总数（`src/parse.rs`）。
2. **转给别家会丢。** `compaction_trigger` 转换时被忽略，别家当成普通对话回答（`plugins/translate/src/responses.rs`）。Claude 历史里的压缩块转给 OpenAI 时也被丢掉，模型会失忆（`messages.rs`）。
3. **认不全。** 只看头和路径。没有自报的 Claude Code、不带元数据的 Codex 新写法、其他客户端都认不出。
4. **看不到。** 类别没有进请求列表。
5. **成败不清。** 上游回 200 但没有压缩内容，会记成功。

## 怎么做

- **认。** 扫请求正文时顺便记下末项类型和最后一条用户消息的开头，每个请求额外 O(1)，不多扫一遍，不存正文。主程序认，不管是什么客户端。
- **算钱。** `usage.iterations` 里的压缩轮加进这次请求的用量，按同一个模型计价，再记一份单独的数字给界面。总数和分项都有时不重复加。
- **转发。** 同协议原样透传，一个字节不改。
  - 转给别家时遇到 `compaction_trigger`：换同协议的渠道，没有就明确报错。
  - Claude 历史里的压缩块有明文摘要，转成普通文本。OpenAI 的是密文，维持现在的报错。
  - 上游没有 `/responses/compact`（404、405、501）：换渠道，不冷却账号。
  - 压缩请求允许更长的静默时间。
- **成败。** `remote` 的回复里没有压缩条目，或 `prompt` 的摘要是空的，结果记 `empty`。
- **存。** 请求表加 `compact`（种类，是否推断）、`compact_before`、`compact_out`。行里给：

```ts
class: 'main' | 'subagent' | 'workflow' | 'compaction' | 'auxiliary' | 'unknown';
compact: null | { kind: 'prompt' | 'remote' | 'inline'; guessed: boolean; before: number; out: number; after: number | null };
```

  `before` 是送去压缩的全部输入，含缓存。`out` 是摘要的输出。`after` 是同一会话下一次主对话的全部输入，也就是压缩后真正的上下文；还没有下一次时是 `null`，读的时候按会话索引查，O(log n)。
- **筛选。** 参数 `class`。合计里加 `compactions` 和 `compaction_cost_usd`。
- **看。** 请求页那一行有灰色药丸“压缩”，点它只看压缩。tokens 格第二行写 `182K → 12K`。会话里在这一行上画一条细线，标出这里压缩过。

## 不做

- 网关自己压缩客户端的上下文：会让提示词缓存失效，headroom 自己也记录过客户端因此反复压缩。
- 两种原厂写法互转、替别家代写摘要：要改正文、造内容，和原样透传冲突。
- 密文强行锁账号：magpie 说 ChatGPT 账号之间读得了，sub2api 是删密文重试，各家不一致。保留现在的粘性优先。
- 起标题、预热在本地回假响应：sub2api、claude-code-hub、9router 都做。它省钱，但会让客户端收到不是模型写的内容，以后单独做成插件，默认关。

## 验收

1. 五种请求（Claude Code 有自报和没自报、Codex 旧写法、Codex 新写法、Claude 边答边压）各发一次，列表里种类、前后 tokens、费用都对，和手算一致。
2. 官方文档里 `iterations` 的例子，用量和手算一致，没有压缩的请求用量不变。
3. 用户消息中间含有那句开头的，不算压缩。
4. 只有别家渠道时，Codex 新写法得到明确报错，不得到一段普通回答。
5. `/responses/compact` 遇到 404 换到下一个渠道，第一个渠道的账号没有被冷却。
6. 同协议转发的正文前后逐字节相同。
