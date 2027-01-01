# 渠道自己定哪些状态码重试（#298）

目标：上游回错状态码时，用户在渠道上填“也重试”和“不重试”就能改网关的下一步，不用等发版。行号以 `75c06faf` 为准。

## 要拍板的三点

1. 列表只改“下一步”，不改冷却，也不改重试次数。
2. 上游说明了原因的失败（密钥失效、欠费、额度用完、地区限制、Cloudflare 拦截）不受列表影响。填了“不重试 429”，登录账号额度用完时仍会换账号。magpie 的做法相反，连这些也直接交给客户端。
3. 两张表都写同一个码时，“不重试”优先。

## 现在怎么判

- `crates/base/src/routing/rules.rs:101-160` 是判定表，自上而下，先命中的一行给出冷却范围和下一步。入口是 `classify`（553-568）。
- `crates/proxy/src/lib.rs:2255-2358` 的 `fail` 拿到结果后再收紧一次：付费搜索和按次收费的接口发出去过就停（2270），绑定原账号的请求不换号（2279）。这些在判定之后，照样压过用户的列表。
- 原地重试的次数和等待由 `lib.rs:926-962` 管，用 `max_same_channel_retries` 和 `retry_delay_ms`。

| 内置规则 | 能不能覆盖 | 原因 |
|---|---|---|
| R42 其余 4xx、R43 其余 404、R34 其余 403、R40 模型不存在、R22 其余 429、R23 其余 402、R52 408、R50 和 R51 的 5xx（rules.rs:122-123、133-134、136、151-158） | 能 | 主要看状态码。R40 也放开：404 的正文带 model 就算它（rules.rs:470-485），认得宽 |
| R0 取消、R1 网关自己的错、没有响应头的各种断线和超时、已交付后断流、空回复（102-103、107-117） | 不能 | 没有状态码，或已给过客户端内容 |
| R2、R31、R35 密钥和登录失效（104-106、124-127） | 不能 | 401 一律归这里，填 401 不起作用，界面说明里写明 |
| R20 额度用完、R21 欠费、R36 和 R37 用途受限（118-121） | 不能 | 再发也一样，换账号才有用 |
| R32 Cloudflare 拦截、R33 地区不支持（128-131） | 不能 | 同一地址再发也一样 |
| R41、R45、R46、R47、R48 改写后再发（132、137-150） | 不能 | 网关已知道怎么修，修完通常能成 |
| R44 3xx（135） | 不能 | 列表只收 400 到 599 |

可能重复收费：504、524、500、408 现在就按单渠道次数重试，这次不增加次数。想不重发的填进“不重试”。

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

- “也重试”是在内置规则上加，只有 AxonHub 这样。magpie、new-api、sub2api 填了就替换整张表。issue 定的是“也重试”，而且我们有第二张表管“不重试”，不需要靠漏填来表达。
- “不重试”和它的优先级只有 magpie 有。要它是因为按次收费的上游回 5xx 时，用户没有别的办法让网关别再发。

## 数据形状

配置写在 `[[upstream]]` 里，两项都可省略：

```toml
retry_codes = "400, 404"
stop_codes = "502, 520-524"
```

`routing/rules.rs` 加一个类型：

```rust
/// 400 到 599 每个码一位。
#[derive(Clone, Copy, Default, Debug)]
pub struct Codes([u64; 4]);

/// 渠道对状态码的改动，两边都有时不重试。
#[derive(Clone, Copy, Default, Debug)]
pub struct Override { pub retry: Codes, pub stop: Codes }
```

- `Codes::parse(&str) -> Option<Codes>`：逗号、中文逗号、顿号、分号、空白都能分隔。越界、倒着写的范围、不是数字的都算错，存的时候报出来，不悄悄丢掉。时间 O(文字长度 + 200)，只在读配置时跑。
- 查询是一次位测试，O(1)，只在失败时跑。每个渠道多 64 字节加两段原文。成功的请求不查。
- `config::Channel` 存 `retry_codes: String`、`stop_codes: String`（给界面回显）和解析好的 `codes: Override`，`ChannelView` 只带两段原文。
- `Seen` 加 `codes: Override`。转发时取当前候选的渠道，没有候选时是空的。

只插一处，在 `classify` 末尾定 `next` 的那一步（rules.rs:566）：命中的规则在上表“能覆盖”的编号里，就按 `seen.status` 查列表，`stop` 中了是 `Next::Stop`，否则 `retry` 中了是 `Next::Retry`，都没中照旧。编号、冷却范围和恢复时间不动，所以请求详情里仍显示原来的规则。流内错误先换算成状态码再判（architecture.md 10.5），列表对它同样有效。

实际效果：

- “也重试”：原账号再发，默认最多 2 次、每次等 1 秒。用完后沿用原规则的冷却范围换候选；没有冷却的（R42、R43）换下一个账号，不再像 R43 那样跳过整个地址。
- “不重试”：把上游原话直接交给客户端，不换账号也不换渠道。原本会冷却的仍然冷却。
- 429 带 `Retry-After` 时，本请求照样原地重试，别的请求仍按上游给的时间避开这个账号。

## 界面

放在“渠道设置”卡片末尾，`stream_timeout` 之后（ui/src/pages/channels/settings.ts:58）。批量设置和站点页用同一张表，自动带上。用现成的文本框，不加控件。

| 名字 | 说明 | 空值 |
|---|---|---|
| 也重试的状态码 | 收到这些状态码时也重试，例如 400, 500-599。密钥失效、欠费和额度用完仍按内置规则处理。 | 只用内置规则 |
| 不重试的状态码 | 收到这些状态码时直接把错误交给客户端，两边都填时以这里为准。密钥失效、欠费和额度用完除外。 | 只用内置规则 |

空着时框里的灰字是“内置规则”。

## 要改的文件

- 界面：`ui/src/api.ts`、`ui/src/pages/channels/settings.ts`、`ui/locales/app.{zh,en}.toml`。
- 判定和配置：`crates/base/src/routing/rules.rs`、`config/mod.rs`、`config/read.rs`、`types.rs`，`crates/admin/src/state.rs`，`ui/locales/gateway.{zh,en}.toml`（填错时的报错）。
- 只补一个字段：`crates/proxy/src/lib.rs:1686`（取当前渠道的列表），`forward/relay.rs:200、1404` 和 `accounts/mod.rs:1393`（填空）。
- 测试：`tests/flow.rs`，`tests/accounts.rs:107` 只补字段。
- 文档：`docs/architecture.md` 10.5、10.6，`PROTOCOLS.md` 重试和冷却行（399），`docs/plans/16-config-storage.md`。

约 18 个文件，超过 10 个的惯例。接口和界面要一起用才有意义，不拆 PR。不加依赖。

## 分格

1. 本文，已交。
2. 界面草稿。验收：`nsh check` 和 `i18n.mjs` 通过，用 `demo.mjs --ui` 截图给主审。草稿配的是旧程序，只能看样子，存不了。
3. 后端、测试和文档，推上去开 PR，后台跑 `land.mjs --build`。验收：PR 号和编译运行号。
4. 编译通过后只跑 `node .github/scripts/test-local.mjs <PR 号> failover_stream_usage_and_restart`，再用编好的程序看界面存取。验收：测试输出和截图。

测试不新开，都加在 `tests/flow.rs:708` 的 `failover_stream_usage_and_restart` 里，复用假上游 `/limited/`（238 行，回 429）和 `/good/`：

- 渠道写 `retry_codes = "429"`：上游收到 limited 三次、good 一次，客户端得到 200。现在是 limited 一次就换。
- 渠道写 `stop_codes = "429"`：只收到 limited 一次，客户端得到 429。再加上 `retry_codes = "429"` 结果一样，守住优先级。
- 存 `stop_codes = "99"` 被拒绝。

“不能覆盖”的由同文件的 `drain` 渠道守：给它写上 `retry_codes = "400"`，第三个账号回 400 欠费（257-259 行），原断言的账号顺序和次数一个都不改。

## 不做

- 按正文或关键词匹配（issue 已定）。
- 全局列表、每个账号各一份。
- 每渠道的重试次数和等待时间。
- 改冷却时长，或让列表影响“自动停用账号”。
- 迁移和兼容。

## 没验证的

- 别家的行为只来自读代码。
- 我们这边的判断也只读了代码。“本请求在账号冷却后仍能原地重试”依据 lib.rs:936 只查地址的冷却（accounts/mod.rs:290），由第 4 格的用例证实。
