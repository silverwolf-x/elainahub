# 渠道自己定哪些状态码重试（#298）

目标：上游回错状态码时，用户在渠道上填“重试状态码”和“直接返回的状态码”就能改网关的下一步，不用等发版。行号以 `a0b2d846` 为准。

## 定下的三点

1. 列表只改“下一步”，不改冷却、编号、统计和重试次数。
2. 两张表对上游回的所有 400 到 599 都有效，包括 401 和 429（密钥失效、额度用完、欠费也算）。AxonHub 的重试表和 magpie 的直接交给表都不排除这些码；magpie 的重试表排除 401、402、403、451、413，我们跟 AxonHub，因为有的中转站会回假的 401 或 429，用户最清楚。
3. 两张表都写同一个码时，“直接返回”优先（magpie）。

## 哪些不听列表的

判定在 `crates/base/src/routing/rules.rs` 的 `classify`（553），列表由同文件的 `steer` 套在结果上，只在 `crates/proxy/src/lib.rs` 的 `fail` 里调一次，位置在 `punish` 之后，所以冷却、账号成败统计和请求记录里的规则编号都照内置规则。

| 情况 | 为什么 |
|---|---|
| 没有状态码：取消（R0）、网关自己的错（R1）、转换失败（R14）、断线和超时、已交付后断流（R15）、空回复（R61） | 没有码可查，或已给过客户端内容 |
| 客户端自带的登录（R2） | 是客户端自己的凭据，不是渠道的 |
| 网关先修再发的：刷新登录（R35）、剥推理（R41）、换写法压缩（R45）、补空思考（R47）、去缓存标记（R48），以及剥过仍读不了旧密文（R46） | 修完通常能成。修不成时重新判定，新结果是普通规则的再套列表，所以 Codex、Claude 登录账号的 401 先刷新一次，还是 401 才看列表 |
| 按次或按量收费的单次接口、关了 `retry_search` 的付费搜索，已经可能发出（lib.rs `billed`） | 再发会重复收费，仍然停下 |
| 绑定原账号的请求 | 列表改成重试时只重发原账号，改成直接返回时停下，都不换号 |

可能重复收费：把 500、504 这类填进“重试状态码”，普通对话会按单渠道次数重发，和内置的 R51 一样。不想重发的填进“直接返回的状态码”。

## 别家怎么做

只读了代码，没有运行。

| | 叫法 | 默认 | 格式 | 冲突时 |
|---|---|---|---|---|
| AxonHub | 每渠道“重试状态码”（[zh-CN/channels.json:930-934](https://github.com/looplj/axonhub/blob/f444826/frontend/src/locales/zh-CN/channels.json#L930-L934)） | 空。内置 429 和 5xx 重试（[utils.go:171-185](https://github.com/looplj/axonhub/blob/f444826/llm/httpclient/utils.go#L171-L185)） | 单个码，400 到 599，去重排序（[channel.go:856-872](https://github.com/looplj/axonhub/blob/f444826/internal/server/biz/channel.go#L856-L872)） | 只能加，没有“不重试”（[retry.go:35-44](https://github.com/looplj/axonhub/blob/f444826/internal/server/orchestrator/retry.go#L35-L44)）。填 429 就改为原渠道重试（[retry.go:54-60](https://github.com/looplj/axonhub/blob/f444826/internal/server/orchestrator/retry.go#L54-L60)） |
| magpie | 全局加每渠道，“重试状态码”和“直接交给 Agent”（[i18n.js:6368-6372](https://github.com/yetone/magpie/blob/3c6f0fc/internal/gui/assets/i18n.js#L6368-L6372)） | 空，由它自己定 | 码和范围混写，`429, 500-599`，400 到 599（[retrycodes.go:21-38](https://github.com/yetone/magpie/blob/3c6f0fc/internal/settings/retrycodes.go#L21-L38)） | “直接交给”优先（[retry_rules.go:72-86](https://github.com/yetone/magpie/blob/3c6f0fc/internal/gateway/retry_rules.go#L72-L86)）。401、402、403、451、413 和说明了原因的不听用户的（[151-171](https://github.com/yetone/magpie/blob/3c6f0fc/internal/gateway/retry_rules.go#L151-L171)）。冷却和等待仍归它管（[13-18](https://github.com/yetone/magpie/blob/3c6f0fc/internal/gateway/retry_rules.go#L13-L18)） |
| new-api | 全局“自动重试状态码”（[zh.json:822](https://github.com/QuantumNous/new-api/blob/47c2452/web/src/i18n/locales/zh.json#L822)） | 除 400、408、504、524 外的非 2xx（[status_code_ranges.go:21-34](https://github.com/QuantumNous/new-api/blob/47c2452/setting/operation_setting/status_code_ranges.go#L21-L34)） | 码和范围混写，100 到 599（[117-169](https://github.com/QuantumNous/new-api/blob/47c2452/setting/operation_setting/status_code_ranges.go#L117-L169)） | 写死的 504、524 优先（[80-85](https://github.com/QuantumNous/new-api/blob/47c2452/setting/operation_setting/status_code_ranges.go#L80-L85)） |
| sub2api | 每账号，池模式下的同账号重试状态码（[EditAccountModal.vue:595-605](https://github.com/Wei-Shaw/sub2api/blob/97961b4/frontend/src/components/account/EditAccountModal.vue#L595-L605)）。另有状态码加关键词停用账号（[account.go:134-146](https://github.com/Wei-Shaw/sub2api/blob/97961b4/backend/internal/service/account.go#L134-L146)） | 401、403、429（[account.go:1413](https://github.com/Wei-Shaw/sub2api/blob/97961b4/backend/internal/service/account.go#L1413)） | 单个码，100 到 599（[account.go:1425-1436](https://github.com/Wei-Shaw/sub2api/blob/97961b4/backend/internal/service/account.go#L1425-L1436)） | 填了就替换默认表（[1484-1490](https://github.com/Wei-Shaw/sub2api/blob/97961b4/backend/internal/service/account.go#L1484-L1490)） |

取用：

- 每渠道一份：AxonHub、magpie。
- 默认空，空就是用内置规则：AxonHub、magpie。
- 只收 400 到 599：AxonHub、magpie。
- 一行文字，码和范围混写：magpie、new-api。单个码也能写，所以盖住另外两家。
- 403、429 允许填：AxonHub、sub2api。

和共识不同的：

- “重试”是在内置规则上加，只有 AxonHub 这样。magpie、new-api、sub2api 填了就替换整张表。我们有第二张表管“直接返回”，不需要靠漏填来表达。
- “直接返回”和它的优先级只有 magpie 有。要它是因为按次收费的上游回 5xx 时，用户没有别的办法让网关别再发。
- 配置键跟 magpie 叫 `retry_codes`、`pass_codes`；界面叫法跟 AxonHub、magpie 叫“重试状态码”，另一项按 magpie 的“直接交给 Agent”写成“直接返回的状态码”。

## 数据形状

配置写在 `[[upstream]]` 里，两项都可省略：

```toml
retry_codes = "429, 401"
pass_codes = "502, 520-524"
```

- `rules::Codes`：400 到 599 每个码一位，`[u64; 4]`。`Codes::parse` 认逗号、中文逗号、分号、顿号、换行和空白，范围两边可以有空格。越界、倒着写的范围、不是数字的整段报错，存的时候拒绝（`config.codes`），不悄悄丢掉。时间 O(文字长度 + 200)，只在读配置时跑。
- `config::Channel` 只存解析好的两张表，每个渠道多 64 字节。`ChannelView` 给界面的是规整后的文字，例如填 `429，401` 回显 `401, 429`。
- 查询是一次位测试。`steer` 另查一次规则表拿内置的下一步，O(规则数)，只在失败时跑，成功的请求不查。

## 实际效果

- 重试：原账号再发，次数和等待沿用全局的 `max_same_channel_retries`（默认 2）和 `retry_delay_ms`（默认 1000 毫秒）。用完后照内置规则的下一步走：R42 这类本来停下的就把原话交给客户端，R22 这类本来换账号的就换账号，R43 这类本来换地址的就换地址。为此 `Step::Retry` 带的是用完后的下一步，不再是冷却范围。
- 直接返回：不重试也不换账号和渠道，把上游原话交给客户端。原本会冷却的仍然冷却，401 仍然计入密钥失效次数。
- 原地重发又败在同一条规则上，不再记冷却和失败，一次请求在同一账号上只记一次。不然填了 401 的渠道原地发三次就到了密钥失效停用的 3 次（accounts/mod.rs `refused`），原来至少要隔两轮冷却。
- 429 带 `Retry-After` 时，本请求照样原地重试，别的请求仍按上游给的时间避开这个账号。
- 流内错误先换算成状态码再判（architecture.md 10.5），列表对它同样有效。

## 界面

放在“渠道设置”卡片末尾，`stream_timeout` 之后（ui/src/pages/channels/settings.ts）。批量设置和站点页用同一张表，自动带上。用现成的文本框，不加控件，空着时灰字是“只用内置规则”。

| 名字 | 说明 |
|---|---|
| 重试状态码 | 上游回这些状态码时在原账号重试，次数用完按内置规则处理，例如 429, 500-599。 |
| 直接返回的状态码 | 上游回这些状态码时不重试也不换账号，把原话交给客户端，两边都填时以这里为准。 |

## 测试

不新开测试，加在 `tests/flow.rs` 的 `failover_stream_usage_and_restart` 里，复用假上游 `/limited/`（回 429）和 `/spare/`，新加一个回 401 的 `/unauthorized/`：

- 三个渠道按 limited、unauthorized、spare 排。limited 填 `retry_codes = "429"`，unauthorized 填 `retry_codes = "401"` 和 `pass_codes = "429，401"`。
- 一个请求：limited 收到三次（原地重试两次），用完换到 unauthorized，401 按直接返回交给客户端，spare 一次都没收到。守住 429 重试、401 直接返回、两表都有时直接返回优先。
- 界面读回 `401` 和 `401, 429`，存 `99` 回 400。

## 不做

- 按正文或关键词匹配（issue 已定）。
- 全局列表、每个账号各一份。
- 每渠道的重试次数和等待时间。
- 改冷却时长，或让列表影响“自动停用账号”。
- 迁移和兼容。

## 没验证的

- 别家的行为只来自读代码。
- 实测见 [#321 的记录](https://github.com/silverwolf-x/elainahub/pull/321#issuecomment-8288558362)：假上游和经已配网关的真实渠道都按上文走。登录账号 401 先刷新、关了 retry_search 的付费搜索没测。
- 本机没有 `nsh`，界面的 `nsh check` 没在本机跑，由 PR 的打包检查。
