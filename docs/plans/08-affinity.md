# 08 粘性会话

**形态**：已并进核心，不是插件。表在 `src/routing/sticky.rs`，选路在 `src/routing/route.rs`，等正文在 `src/forward/proxy.rs`，成功后绑定在 `src/forward/relay.rs`。设置是 `[server]` 的 `sticky_minutes`（默认 60，0 关，范围 0 到 1440），渠道另有 `sticky` 开关（默认开，`src/config/read.rs`）。

## 用户看到什么
同一个会话一直用同一个账号，提示词缓存不浪费。那个账号出问题时换到别的，之后就留在新账号。设置页给 15、30、60、240、1440 分钟几档（`ui/src/pages/Settings.tsx`）。渠道可单独关掉。请求详情里这一次选中的原因记为 `attempt.sticky`，即“沿用会话的账号”。

## 别人怎么做，弱在哪
- CLIProxyAPI `sdk/cliproxy/session/info.go:197-215`（MIT）：信号最全，十几种来源。
- ccLoad `internal/app/session_affinity.go`（MIT）：1 小时，一把锁的 map，只在最高优先级层内有效。我们照用这条限制。
- sub2api `gateway_service.go:1083-1145`（LGPL）：最后退到整段消息的哈希，每轮都变，等于没有粘性（其 issue #8805）。
- gpt-load `internal/gateway/affinity.go:19-91`（MIT）：默认用提示词前缀，适合没有会话头的客户端。

## 会话从哪里来
依次取，取到即止（`src/forward/scan.rs`，`facts`）：
1. 头：`ah-trace-id`、`x-claude-code-session-id`、`session-id`、`session_id`、`x-opencode-session`、`x-session-affinity`，以及 Codex 的 `x-codex-turn-metadata` 里的 `session_id`。
2. 正文：`metadata.user_id` 里的会话号（旧版 `user_…_session_编号`，新版是 JSON），再是 `prompt_cache_key`。
3. 两者都没有：系统提示词加首条用户消息，各取前 4 KiB（`CAP = 4096`），算成的会话不算“客户端写明的”。

会话号经 `secrets.fingerprint` 算成 64 位。粘性表的键是 `（会话指纹、公开模型名、客户端密钥编号）` 再哈希一次（`src/routing/sticky.rs` 的 `key`）。子代理的 `x-claude-code-agent-id` 不进键，只用来把这一轮记为子代理（`scan.rs`）。

**和边收边发怎么配合。** `src/forward/proxy.rs` 里只有“没有会话头、粘性开着、第一层有两个以上账号”同时成立时才等正文收完（`!req.complete && facts.session == 0 && route.sticky()`）。官方的 Claude Code 新版和 Codex 都带头，所以常见路径不等。旧计划测得 1 MiB 正文扫描约 0.2 ms（未在现代码里复测）。

## 数据与算法
```rust
const SLOTS: usize = 16_384; const REACH: usize = 8;
struct Slot { check: AtomicU64, bond: AtomicU64 }   // 每格 16 字节，共 256 KB，第一次绑定才分配
// bond 高 32 位是账号，低 32 位是成功时的秒数；check = 键 ^ bond
```
没有锁：两个线程同时写一格时键对不上，读的人当作没有。查找只看会话所在的 8 格，命中且未超过 `sticky_minutes` 就沿用。绑定时若 8 格里已有同一会话就改它，否则挤掉最久没用的（空格优先）。同一会话在这次请求期间已换到别的账号，就不换回来（`took_ms` 参数）。

| 项 | 计划 | 现在 |
|---|---|---|
| 时间 | O(1)，HashMap 加 LRU | O(1)，至多看 8 格 |
| 分配 / 请求 | 0 到 1 | 0（表只分配一次） |
| 容量 | 10,000 | 16,384 格 |
| 锁 | 一把锁 | 无锁，靠键校验 |

## 什么时候打破
- 只在渠道的第一次尝试用粘性（`ask.tried.is_empty()`）。之后失败就按策略另选。
- 绑定的账号不在本渠道的可用候选里（冷却、停用、到上限、被额度回避），这次不用它，按策略另选（`src/routing/route.rs`）。
- 成功后绑定改到新账号（`relay.rs`）。空回复不算成功，不绑定，免得会话粘在一个坏上游上。**原账号恢复后不搬回来**，因为缓存已经在新账号上。
- 粘性只影响第一次选谁，不减少重试（new-api #4541、CLIProxyAPI #8943 的教训）。

账号专属的值不跨账号：`x-codex-turn-state` 见卡 55，`previous_response_id` 指向上游存的会话。粘性让它平时落在原账号；原账号不可用时换人会得到上游的 400，按 R42 原样返回，不另做判断（Codex 默认不用它，属推断）。

## 失败路径
重启后表是空的：第一次按策略选，可能换账号，代价是一次缓存重建。两个不同会话哈希相同：64 位，可忽略；真撞上只是共用账号。账号删了：绑定找不到就当没有，下次成功时覆盖。`sticky_minutes = 0` 或渠道关掉：不查表，也不等正文，每次按策略选。

## 误差
第 3 种信号下，同一项目里两个首条消息相同的会话会粘在一个账号上。这只影响分流是否平均，不影响正确性。

## 文件
`src/routing/sticky.rs`、`src/routing/route.rs`、`src/forward/proxy.rs`、`src/forward/relay.rs`、`src/forward/scan.rs`、`src/config/read.rs`、`src/config/mod.rs`、`ui/src/pages/Settings.tsx`。

## 验收（本机实测，不写成测试）
两个账号轮询：同会话 20 次全在一个账号；两个会话分到两个；绑定账号被限流后换人，恢复后不搬回；`sticky_minutes = 0` 后交替；无头客户端三轮对话保持一个账号；`prompt_cache_key` 排在 2 MiB 正文末尾也能识别；超过设定分钟数后失效。

## 待你定
默认 60 分钟（代码里的默认，设置页可改）。订阅账号缓存多为 5 分钟到 1 小时，更长没有好处。
