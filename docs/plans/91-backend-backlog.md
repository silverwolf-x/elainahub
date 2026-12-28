# 91 剩下要做的功能

讨论中定下的功能和管理接口约定。**和用户后来说的冲突时，以后来说的为准，并改掉这里。**

## 还没做

以代码为准核对过的清单。做完一项就从这里删掉。

| 项 | 说明 |
|---|---|
| 更新包签名校验 | 需要用户生成一对签名密钥，私钥放进仓库的 Actions secret |
| 缓存未生效提示（原 65） | 插件 `cache-check` |
| 额度预测（原 72）、失败请求重放（原 74）、探测（原 66） | 插件 `quota-forecast`、`replay`、`probe` |
| Codex 渠道开关 | 服务档位、图片工具 |
| 带强度后缀的请求改写 | 客户端请求带后缀的名字、上游只有基础名时，改成基础名加强度参数 |

## 定下的规矩

- 花费只按官方美元价算。上游倍率只展示，不进花费，不影响选路，也不用手填。
- 没有权重，渠道也不分级。优先级只在渠道内部，给账号和 API Key 排先后，数字小的先用。
- 几个渠道都有同一个模型时，按渠道列表的顺序，上面的先用。这是我们自己的决定，别家的拖动只改显示顺序。
- 同一优先级里有几个账号时，按策略挑：轮询（默认）、随机、余量优先、最少并发。粘性会话单独开关，默认开。

## 请求接口

`GET /api/requests`。前端照这一节写类型。旧参数 `upstream`、`outcome` 和 `client` 表示密钥的旧意思都已去掉。

参数都可以不写，写了的要同时满足：

| 参数 | 意思 |
|---|---|
| `before`、`limit` | 只要编号比它小的；一页 1 到 1000 条，默认 100 |
| `since`、`until` | 开始时间，Unix 毫秒。含 `since`，不含 `until`。按天筛就传当天的两个零点 |
| `channel`、`account` | 编号，按最后一次尝试算 |
| `model` | 客户端要的模型名，要完全一样 |
| `client` | 客户端程序，同一行里的 `client` |
| `key` | 访问密钥的编号，同一行里的 `key` |
| `protocol` | 客户端用的接口：`chat`、`responses`、`messages`、`gemini` |
| `stream` | `1` 或 `0` |
| `effort` | 客户端要的强度；`unset` 是没有写的 |
| `result` | `ok`、`error`、`empty`、`canceled`、`incomplete`。`error` 是一切没有成功的 |
| `session` | 一行里的 `session` |
| `class` | 请求类别：`main`、`subagent`、`workflow`、`compaction`、`auxiliary`、`unknown`。`compaction` 是一切 `compact` 不为空的，含边答边压的主对话 |
| `origin` | `client`、`plugin`、`probe`、`hidden`、`test` |
| `unpriced` | `1` 只要该计价却没有价钱的请求，口径同 `stats.cost_unknown`。计价插件没开时一条也没有 |
| `q` | 模型名或错误里含这一段，英文不分大小写 |
| `stats` | `1` 时多返回 `stats` |

返回 `{ items: Row[], stats?: Stats }`，新的在前。`/api/live` 推的 `request` 也是 `Row`。`GET /api/requests/{id}` 是 `Row` 加尝试、头和账单。

```ts
type Protocol = 'chat' | 'responses' | 'messages' | 'gemini';
type Usage = { input: number; cache_read: number; cache_write: number; cache_write_1h: number; output: number; reasoning: number };
type Row = {
  id: number; time_ms: number;
  key: string;                         // 访问密钥编号，网关自己发的是 ''
  client: string;                      // user-agent 里的程序名，如 claude-cli，没有写是 ''
  protocol: Protocol; upstream_protocol: Protocol | null;  // 两个不同就是转换过
  model: string; upstream_model: string;
  reported_model: string; model_mismatch: boolean;
  channel_id: number; channel: string; // 当时的名字。编号 0 是没有选出渠道，或渠道还没有保存
  account_id: number; account: string;
  stream: boolean;
  transport: 'http' | 'sse' | null;    // 上游怎么回的。null 是没有收到响应头。上游走 WebSocket 时见尝试记录的 upstream_ws
  effort: string | null;               // 客户端要的。null 是不知道，'' 是没有写
  effort_sent: string | null;          // 实际发出的，口径同上
  tier: string | null;                 // 客户端要的档位，口径同上
  tier_used: string | null;            // 上游回报的档位，null 是没有回报
  session: string | null;              // 客户端没有带编号就是 null，页面写“没有会话”
  class: 'main' | 'subagent' | 'workflow' | 'compaction' | 'auxiliary' | 'unknown';
  // 上下文压缩。before 是送去压缩的全部输入（含缓存），out 是摘要的输出，
  // after 是同一会话下一次主对话的全部输入。还没有下一次是 null，/api/live 推来的也是 null
  compact: null | { kind: 'prompt' | 'remote' | 'inline'; before: number; out: number; after: number | null };
  result: 'ok' | 'error' | 'empty' | 'canceled' | 'incomplete';
  status: number; attempts: number; aborted: boolean; error: string;
  gw_us: number; ttft_ms: number | null; duration_ms: number;
  usage: Usage;
  origin: 'client' | 'plugin' | 'probe' | 'hidden' | 'test'; plugin: string; replay_of: number | null;
  cost_usd: number | null; cost_state: 'ok' | 'partial' | 'unpriced' | 'unknown' | 'off'; cost_pending: boolean;
};
type Stats = {                         // 全部符合条件的，不看 before 和 limit
  count: number; failed: number; usage: Usage;
  cache_rate: number | null;           // 0 到 1：缓存读 ÷（输入 + 缓存读 + 缓存写）
  cost_usd: number | null;             // 算得出的加起来。一次都没算出来或没有开计价是 null
  cost_unknown: number | null;         // 该计价却没有价钱的请求数。没有开计价是 null
  compactions: number;                 // compact 不为空的请求数
  compaction_cost_usd: number | null;  // 它们的花费，inline 算整个请求的。为空的条件同 cost_usd
  ttft_ms: number | null; duration_ms: number | null;  // 平均
  first_ms: number | null; last_ms: number | null;     // 最早、最晚一条的开始时间
  account_changes: number | null;      // 只在按 session 筛时有：相邻两条换账号的次数
};
```

- 强度只认明写的词。用思考预算（`budget_tokens`、`thinkingBudget`）的，`effort` 是 `''`。
- 会话按这个顺序认，先有先用：`AH-Trace-Id`、`X-Claude-Code-Session-Id`、`Session-Id`、`Session_id`、`x-codex-turn-metadata` 的 `session_id`、OpenCode 的 `x-opencode-session` 和 `x-session-affinity`、正文 `metadata.user_id`、`prompt_cache_key`。都没有才用开头几句算一个，只用来选账号，不存也不显示。OpenCode 的两个头名凭记忆写，没有核对它的源码。
- 复杂度：渠道、账号、密钥、模型、会话、失败的结果各有索引，单独用是 O(log n + limit)。其余条件在时间范围里往回扫。合计是一条汇总查询，O(k log n)，k 是扫到的行数。
- 库只有一份建表语句，版本记在 `PRAGMA user_version`。版本不同的库和坏掉的库都改名成 `.bad` 留着，另建新的，不迁移。

## 用量、存储和插件接口

`GET /api/usage?by=&from_ms=&to_ms=`，返回 `{ items: UsageRow[] }`。

- `by`：`hour`（默认）、`model`、`hour_model`、`upstream`、`account`、`key`（接入密钥）、`protocol`。
- `from_ms` 不写是最近 168 小时。`to_ms` 不含，默认现在。汇总按小时存，两头都按整点算。
- `hour_model`：`key` 是小时起点毫秒，`name` 是模型官方名。
- `protocol`：`key` 是 `chat`、`responses`、`messages`、`gemini`，是客户端用的接口。花费表没有这一列，`cost_usd` 和 `unpriced` 恒为 null。

`GET /api/storage/parts`，返回 `{ items: { kind, bytes }[] }`。打开存储页时调，不要几秒一轮。

| `kind` | `bytes` 怎么算 | 清理 |
|---|---|---|
| `requests` | 库里在用的页减去下面两项，所以含请求和尝试记录、小时汇总、插件的表、索引和页内开销 | 删请求、尝试和头。汇总和插件的行不删 |
| `headers` | 头和头字典的内容长度，不含页开销 | 删头 |
| `bodies` | `ft_bodies.data` 的长度，不含页开销 | 用插件的按钮 `POST /api/plugins/bodies/action/clear` |
| `logs` | `elainahub.log`、`elainahub.log.1` | 只删 `elainahub.log.1` |
| `backups` | 改名留存的 `*.bad` | 全删 |
| `config_backups` | `config.*`，不含 `config.json` | 不清 |
| `prices` | `feeds/` 目录 | 全删，下次按时重新下载 |
| `free` | 库里的空闲页和 WAL 文件 | `POST /api/storage/clean` |

SQLite 不按表给页数（系统的 `winsqlite3.dll` 有没有 `dbstat` 没有核实），所以单独的请求记录大小拿不到。

`POST /api/storage/clean/{kind}`，`kind` 是 `requests`、`headers`、`logs`、`backups`、`prices`。删请求或头之后顺带跑一次立即清理收回空间。

插件清单（`GET /api/plugins` 的 `manifest`）加三项，都可以不写：`off: { zh, en }` 关掉会怎样，`edits: bool` 会改请求，`spends: bool` 会花钱。

## 会话

请求页加一列“会话”。点一下，表里只剩这个会话的全部请求，上面的统计只算它，并实时更新。不另做会话页。

**不加自己的头。** 发给上游的请求和回给客户端的响应里都没有我们自己的头。会话只读下游带来的头，同协议时原样透传，不改名、不补造；没带就不往上游加。`x-elaina-key` 只用来收网关密钥，入口处取走，不发给上游。

依据是本机 AxonHub 的真实记录，只读，只看编号和数量：21,341 条请求里 20,939 条带会话编号，共 410 场对话。中位数 8 轮，九成在 97 轮以内，最长 2,258 轮；34 场换过渠道。最常用的客户端是 pi（9,524 条），其中 9,499 条有编号。AxonHub 的设置只从头里取，加上 Claude Code 的 `metadata.user_id`，所以 pi 的编号来自请求头。它没有保存头的内容，具体是哪个头名没有直接看到，最可能是 `Session_id`。

## 站点导入

识别 new-api 和 sub2api，登录，列分组、倍率和模型，列出或创建密钥，每个分组存成普通渠道。同步时上游删掉的只停用，不删。遇到验证码或两步验证就提示改用令牌，不绕过。

后端已做（`src/channels/sites.rs`、`src/admin/sites.rs`，配置 `[[site]]`），已编译并合进 `dev`，没连过真实站点。密码或令牌存进 `secrets.dat`。

| 接口 | 请求 | 回答 |
|---|---|---|
| `GET /api/sites` | 无 | `{items: [{id, kind: "new_api"\|"sub2api", base_url, user, groups: {分组名: 渠道编号}}], importing: {done, total, failed}\|null}`。`importing` 是正在导入的进度 |
| `POST /api/sites/look` | `{base_url, user?, secret, user_id?}`，`user` 空着时 `secret` 是访问令牌；导过的站点给 `{id}` 就行 | `{kind, base_url, groups: [{name, description, ratio: number\|null, models: string[], keys: number, channel: number\|null}]}`。`channel` 是已经导成的渠道。sub2api 的 `models` 是空的，导入后由渠道探测补上 |
| `POST /api/sites/import` | 同上，另加 `groups?: string[]`（不写是全部）；缺密钥的分组会在站点上新建一把，同时最多 4 个。导过的站点接着导进原来那条，已有渠道的分组跳过。同时只许一个导入 | `{id: number\|null, channels: {分组名: 渠道编号}, skipped: [{group, why: Said}]}` |
| `POST /api/sites/stop` | 无 | `{}`。不再要新密钥，已经拿到的照样存成渠道 |
| `POST /api/sites/{id}/sync` | 无 | `{disabled: string[], rekeyed: string[], deleted_here: string[], new: string[], skipped: [{group, why: Said}]}`。`new` 只列出，不自动导入 |

出处（`tmp/ref`）：

- new-api：`router/api-router.go:28,81,99-101,292-300`；登录 `controller/user.go:63,159`、`service/auth_session.go:44`、两步验证 `service/login_verification.go:15`；分组和倍率 `controller/group.go:26`；模型 `controller/user.go:638`；密钥 `controller/token.go:132,190,299`、`model/token.go:17`；验证码 `controller/misc.go:73`。
- sub2api（`backend/`）：`internal/server/routes/auth.go:243`、`routes/user.go:83-96`；登录 `internal/handler/auth_handler.go:76,234,286`；分组和倍率 `internal/handler/api_key_handler.go:322,344`、`dto/types.go:56,93`；建密钥 `api_key_handler.go:34`；验证码开关 `dto/settings.go:62,65`。

没做：读旧版 new-api 的会话 Cookie 登录（账号密码拿不到 `access_token` 时提示改用令牌）；登录时要求加密密码的 new-api 站点同样只能用令牌；增加分组要删掉站点条目重新导入，界面上还没有删除站点的接口。

## 没核实

- 倍率和站点接口只读过各家源码，没有连过真实站点。
- WebSocket 的上游行为只看过 AxonHub 等项目的代码。
- 任务栏面板的新样子用现有画法能不能做到，没有试过。

## 没做的想法（原 70，已删，一行一条）

- 额度耗尽预测：提前换号。原计划 72 已删，未做。
- 失败请求换渠道手动重放：分清是请求还是渠道的问题。原计划 74 已删，未做。
- 同一请求并发发两家比答案：双倍花费，答案难自动比。不做。
- 定时健康探测：持续花钱，中转可能封号。不做。
- 会话账本：按会话看花费和换家次数。本文件“会话”一节已覆盖，不另做。
- 缓存过期感知粘性：属粘性模块，收益没有数据。不做。
- 导出脱敏诊断包：泄漏风险大。不做。
- 响应缓存：agent 每轮都不同，有答错风险。不做。
- 上下文压缩：破坏提示词缓存。不做。
- 价格变动提醒：价格变动在价表更新里已可见。不做。
