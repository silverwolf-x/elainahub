# 91 剩下要做的功能

讨论中定下的，90 是重构，这里是功能。**和用户后来说的冲突时，以后来说的为准，并改掉这里。**

## 现在的次序（2026-12-28 对过全部要求）

所有剩下的都在 `feat/i18n` 上做，最后统一编译一次、测一次、验收一次。

| 要求 | 代码现状 | 下一步 |
|---|---|---|
| 渠道能多选，多选时一起改设置 | 已做 | 列表加勾选；选中后出一条操作栏：启停、策略、粘性、代理、账号优先级、测试、删除 |
| 模型指纹做默认测试，隐藏提示词一起测 | 已做插件 model-fingerprint、POST /api/try/fingerprint、Test.tsx（未编译；Detail 还没接） | 已做：详情头、账号行、抽屉的测试都走 `FullTest`，无确认框（界面通过 nsh check） |
| 强度从模型名里自动拆出 | 后端已做，没编译过 | 界面已做：模型详情标强度、可关拆分，未归类里可恢复 |
| 进行中的请求，首字实时刷新 | 已做（未编译）：在途表在 `src/admin/live.rs`，事件 `flight`，网页按编号原地替换 | 编译后实测 |
| 看和改凭据，能输 JSON | 已做，未编译：`POST accounts/{id}/secret`，抽屉里直接看和改 | 网页口令框已去掉 |
| Claude 的几种登录、粘整段 settings.json | 已做（未编译） | 企业网关：粘 settings.json 新建渠道，网页识别；管理密钥在网页、导入、加密钥、改凭据和配置读取处都拒收（`import::refuse_admin_key`，未编译） |
| Codex 设备码、多行令牌、WebSocket 开关 | 没有 | 见“渠道和账号” |
| 共用设置：全局默认值，渠道可单独改 | 部分已做（未编译）：策略、粘性可全局设、渠道可改；尝试次数只有全局；代理原有。首字（默认 120 秒）和流中断（180 秒）超时可全局设、渠道可改；整个请求超时和自动停用默认没做 | 策略、粘性的渠道控件已接入详情 |
| 接口转换按渠道设 | 已做（未编译） | 控件已接入详情 |
| 上游倍率，自动探测，只展示 | 已做（未编译）：balance.rs 登记表随余额刷新，渠道详情显示 | 读不到就写“倍率未知”，不让用户手填 |
| new-api、sub2api 整站导入 | 后端已做，未编译；界面没做 | 界面已做：`pages/channels/Site.tsx`，没连过真实站点 |
| 点“检查更新”就现查，直连不通也能查到 | 只问 GitHub 一家 | 见“检查更新” |
| 上游 WebSocket | 已做（未编译）：`src/ws.rs` 已接进转发；渠道字段 `websocket` 默认关；记录 `upstream_ws`、`ws_conn`、`ws_fallback`；连接空闲 5 分钟关、寿命 50 分钟、最多 256 条。incomplete 后不复用；复用连接先探活，没发全就换新连接；`codex.rate_limits` 更新额度；界面已加。没做：turn-state | 最后做。渠道开关，默认关；自己写帧，不加依赖；握手失败退回 HTTP |
| 自定义模型（别名、换路）、提醒横幅、插件视图 | 后端有；请求详情里的插件视图和“展开”按钮已做。别名、换路已做：模型详情里改目标和先后（`ui/src/pages/models/Route.tsx`），含“结果不明时重发”；模型页还要放 `<Custom />` | `<Custom />` 已放上模型页 |

每一项都要守后来定的规矩：

- 不加二级菜单、页签和折叠。点分类就筛选，点数字看明细。
- 药丸、列宽、对齐只用 `ui/src/ui` 里的一套；数据变了，位置不动。
- 文字都进语言文件，不在代码里写中文或英文。
- 不迁移、不兼容旧配置和旧库；顺手删掉过时的代码。
- 不加自己的请求头，会话只认下游带来的。
- 能不加依赖就不加；加之前写明多编几个包。

## 定下的规矩

- 花费只按官方美元价算。上游倍率只展示，不进花费，不影响选路，也不用手填。
- 没有权重，渠道也不分级。优先级只在渠道内部，给账号和 API Key 排先后，数字小的先用。
- 几个渠道都有同一个模型时，按渠道列表的顺序，上面的先用。这是我们自己的决定，别家的拖动只改显示顺序。
- 同一优先级里有几个账号时，按策略挑：轮询（默认）、随机、余量优先、最少并发。粘性会话单独开关，默认开。

## 请求

| 功能 | 现在 | 要做 |
|---|---|---|
| 进行中 | 请求结束、写进数据库后才通知网页（`src/store/writer.rs:1046-1054`） | 内存里记在途请求，推送开始、首字、进度、结束；结束时用同一个编号，网页原地替换 |
| 流式 / WebSocket | 只有 HTTP 和流式（`src/types.rs:477` 的 `Transport` 只有 `Http`、`Sse`，记的是上游回包） | WebSocket 是连接，不是接口类型，也不是流式的第三个值。每条记录存 `client_transport`、`upstream_transport`（各为 http 或 ws）、连接编号、退回原因；一轮一条记录，各有用量、用时、花费，走 WebSocket 的一轮记为流式。工作量大，单独写 plan |
| 请求头对比 | 四份都已分开存（`src/admin/query.rs:114-117`） | 已做：网页自己比出改、加、删，详情里排第一段 |
| 接口转换 | 转换已有，请求记录里看不到上游接口 | 记下上游实际用的接口，能按“已转换”筛选 |
| 事实和头进核心 | ft-facts、ft-headers 两个插件 | 已做：事实是 `attempt` 表的列（库版本 5），头的设置是配置 `[headers]`，`replay_of` 删掉；未编译 |
| 强度、档位 | 只在可关掉的 `ft-model-check` 里 | 写进请求表，要的和实发的都存 |
| 列表 | 没有账号名，筛选项少 | 加账号名；按时间、类型、强度、档位、接口、账号筛选和排序；汇总跟着筛选走 |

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
  transport: 'http' | 'sse' | null;    // 上游怎么回的。null 是没有收到响应头。WebSocket 还没有做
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
- 库只有一份建表语句，版本记在 `PRAGMA user_version`。版本不同的库直接删掉重建，不迁移。坏掉的库改名成 `.bad` 留着。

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
| `bodies` | `ft_bodies.data` 的长度，不含页开销 | 用插件的按钮 `POST /api/plugins/ft-bodies/action/clear` |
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

| 功能 | 现在 | 要做 |
|---|---|---|
| **认出会话（先修）** | `plugins/agent-codex/src/lib.rs` 先看是不是 Codex 客户端，不是就直接退出，头里有会话编号也不读。pi、T3、zed 都漏掉，只能退到正文里的缓存键，或用开头几句话算出来（`src/scan.rs` 的 `session`），同一句开头的两场对话会被当成一场 | 不管什么客户端，只认下游请求自己带的会话头，按顺序认：`AH-Trace-Id`、`X-Claude-Code-Session-Id`、`Session-Id` / `Session_id`、`x-codex-turn-metadata` 里的 `session_id`、OpenCode 的会话头、正文 `metadata.user_id`、缓存键；都没有才算开头几句。放进主程序，不靠可关掉的插件。粘性会话用同一个编号，所以它也跟着修好 |
| 汇总 | 每条请求只存了会话编号（`src/types.rs:472` 的 `request.session`），没有索引 | 加索引；第几轮、起止时间、用量、花费、缓存率、换过几次账号由数据库算；会话有新请求时推送增量 |
| 筛选 | 不能按会话筛 | 能按会话筛，并且不受上面的时间范围限制 |

**不加自己的头。** 发给上游的请求和回给客户端的响应里都没有我们自己的头。会话只读下游带来的头，同协议时原样透传，不改名、不补造；没带就不往上游加。`x-elaina-key` 只用来收网关密钥，入口处取走，不发给上游。

依据是本机 AxonHub 的真实记录，只读，只看编号和数量：21,341 条请求里 20,939 条带会话编号，共 410 场对话。中位数 8 轮，九成在 97 轮以内，最长 2,258 轮；34 场换过渠道。最常用的客户端是 pi（9,524 条），其中 9,499 条有编号。AxonHub 的设置只从头里取，加上 Claude Code 的 `metadata.user_id`，所以 pi 的编号来自请求头。它没有保存头的内容，具体是哪个头名没有直接看到，最可能是 `Session_id`。

## 渠道和账号

| 功能 | 要做 |
|---|---|
| 调度 | ~~去掉权重，先按优先级分组再套策略，加随机~~（已做）；粘性会话时长可设 |
| 看和改凭据（已做） | 单个账号取明文、写回表单或 JSON、导出。要管理密码，不缓存，记谁在何时看过，不记内容 |
| 地址补全 | 带不带 `https://`、`/v1`、完整端点都认。本机和内网先试 http。已做（未编译）：只用 `src/discover.rs` 的 `normalize`；本机和内网默认 http，不自动退回 https |
| Claude | 浏览器登录、长期 OAuth 令牌、API Key、企业网关四种；按前缀识别，能粘整段 settings.json；管理密钥拒收并说明原因 |
| Codex | 补设备码登录、多行 refresh_token、逐条导入结果（设备码和多行令牌已做，未编译；设备码接口照 CLIProxyAPI `sdk/auth/codex_device.go`）；WebSocket、服务档位、图片工具三个开关 |
| 默认测试 | 模型指纹（lm-detector，MIT）和隐藏提示词，一次测完，推送进度，存历史 |
| 倍率 | sub2api 用密钥读 `/v1/sub2api/billing`；new-api 用密钥读 `/api/log/token`；读不到用账单核对实测；都没有就写“倍率未知”和原因 |
| 接口转换 | 每个渠道按客户端接口设：自动、原样、转成某个接口、不接。默认自动 |
| 全局默认值 | 代理、超时、尝试次数、自动停用、策略、粘性会话；渠道能单独改，也能恢复 |

## 模型

自动拆分强度，默认开，参考 AxonHub 的“自动推理强度”。`gemini-3.6-flash-high` 认成 `gemini-3.6-flash` 加 `high`；反过来，要 `high` 时换成上游带后缀的名字。只有去掉后缀剩下的是已知模型才拆，`qwen4-max` 这类真名不拆。拆错了能手动改回。

后端已做（`src/names.rs`、`src/route.rs`），没编译过：

- 认的强度：none、minimal、low、medium、high、xhigh、max（new-api 的后缀表，含 AxonHub 的五个）。整个名字已在价表或用户正则里就不拆。计价按去掉后缀的官方名。
- 选路查表：建快照时每个渠道记下“强度到带后缀的名字”。客户端没写强度、或写的没有对应写法时，先用不带后缀的名字，只有带后缀的就用 medium，再是 high。用户自定义模型和渠道别名不走这条。
- 关掉单个名字：配置 `[name."gemini-3.6-flash-high"] split = false`。
- 接口字段（状态接口）：`names[].members[].effort` 是拆出的强度或 null；`unnamed[].unsplit` 为 true 表示被用户关掉了拆分。界面（`ui/src/api.ts` 的 `Member`、`Loose` 和模型页）还没做。
- 没做：客户端直接请求带后缀的名字、而上游只有不带后缀的名字时，不会改写成“基础名加强度参数”。

## 数据占用

~~各部分的大小和分别清理~~ 已做，见“用量、存储和插件接口”。

## 站点导入

识别 new-api 和 sub2api，登录，列分组、倍率和模型，列出或创建密钥，每个分组存成普通渠道。同步时上游删掉的只停用，不删。遇到验证码或两步验证就提示改用令牌，不绕过。

后端已做（`src/sites.rs`、`src/admin/sites.rs`，配置 `[[site]]`），未编译，没连过真实站点。密码或令牌存进 `secrets.dat`。

| 接口 | 请求 | 回答 |
|---|---|---|
| `GET /api/sites` | 无 | `{items: [{id, kind: "new_api"\|"sub2api", base_url, user, groups: {分组名: 渠道编号}}]}` |
| `POST /api/sites/look` | `{base_url, user?, secret, user_id?}`。`user` 空着时 `secret` 是访问令牌 | `{kind, base_url, groups: [{name, description, ratio: number\|null, models: string[], keys: number}]}`。sub2api 的 `models` 是空的，导入后由渠道探测补上 |
| `POST /api/sites/import` | 同上，另加 `groups?: string[]`（不写是全部）；缺密钥的分组会在站点上新建一把 | `{id: number\|null, channels: {分组名: 渠道编号}, skipped: [{group, why: Said}]}` |
| `POST /api/sites/{id}/sync` | 无 | `{disabled: string[], rekeyed: string[], deleted_here: string[], new: string[], skipped: [{group, why: Said}]}`。`new` 只列出，不自动导入 |

出处（`tmp/ref`）：

- new-api：`router/api-router.go:28,81,99-101,292-300`；登录 `controller/user.go:63,159`、`service/auth_session.go:44`、两步验证 `service/login_verification.go:15`；分组和倍率 `controller/group.go:26`；模型 `controller/user.go:638`；密钥 `controller/token.go:132,190,299`、`model/token.go:17`；验证码 `controller/misc.go:73`。
- sub2api（`backend/`）：`internal/server/routes/auth.go:243`、`routes/user.go:83-96`；登录 `internal/handler/auth_handler.go:76,234,286`；分组和倍率 `internal/handler/api_key_handler.go:322,344`、`dto/types.go:56,93`；建密钥 `api_key_handler.go:34`；验证码开关 `dto/settings.go:62,65`。

没做：读旧版 new-api 的会话 Cookie 登录（账号密码拿不到 `access_token` 时提示改用令牌）；登录时要求加密密码的 new-api 站点同样只能用令牌；增加分组要删掉站点条目重新导入，界面上还没有删除站点的接口。

## 看板

~~按小时的分模型用量、接入密钥维度~~（已做）。按天的分模型用量（网页按小时合）、上一时段对比（用 `to_ms` 查两次）、53 周每日花费。用量现在保留多久还没核对。

## 检查更新

点一下就现查，几个来源同时问，走代理和直连两路，总共不超过 8 秒，最新的版本为准。下载能续传，校验签名。需要用户生成一对签名密钥，私钥放进仓库的 Actions secret。大陆直连哪个来源能通，没有验证。

## 没核实

- 倍率和站点接口只读过各家源码，没有连过真实站点。
- WebSocket 的上游行为只看过 AxonHub 等项目的代码。
- 任务栏面板的新样子用现有画法能不能做到，没有试过。

## 没做的想法（原 70，已删，一行一条）

- 额度耗尽预测：提前换号。原计划 72 已删，未做。
- 失败请求换渠道手动重放：分清是请求还是渠道的问题。原计划 74 已删，未做。
- 密钥泄漏迹象：网关零请求时余额下降。并入 71 账单核对，未核对是否做了。
- 同一请求并发发两家比答案：双倍花费，答案难自动比。不做。
- 定时健康探测：持续花钱，中转可能封号。不做。
- 会话账本：按会话看花费和换家次数。本文件“会话”一节已覆盖，不另做。
- 缓存过期感知粘性：属粘性模块，收益没有数据。不做。
- 导出脱敏诊断包：泄漏风险大。不做。
- 响应缓存：agent 每轮都不同，有答错风险。不做。
- 上下文压缩：破坏提示词缓存。不做。
- 价格变动提醒：价格变动在价表更新里已可见。不做。
