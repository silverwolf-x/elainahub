# #365 对外模型的范围：开关、口径、兜底、拒绝、正则、成功率

状态：方案，等用户确认后再写代码。代码基准 dev 4bf6d395。调研原文在 \`tmp/model-scope-out.md\` 和 \`tmp/model-reject-out.md\`，本文只留结论和改法。

用户已定：接受“渠道模型列表为空时不再什么都接”的代价。抓不到模型列表的 API 密钥渠道，要手写模型列表或建自定义模型才能用；纯登录渠道保持现状。

## 0. 总览

| 项 | 现在 | 改后 | PR |
|---|---|---|---|
| 1 开关 | \`server.auto_enable_models\`，页面叫“新模型自动启用”，默认开 | \`server.restrict_models\`，叫“限制模型”，默认关，意思反过来 | C |
| 2 口径 | \`/v1/models\`、选路、模型页各算各的，4 处对不上 | 后端一份名单，三处都用它 | D |
| 3 空列表 | 模型列表为空的渠道什么名字都接 | 只有纯登录渠道这样，含 API 密钥的不再兜底 | C |
| 4 不存在的模型 | 两处漏洞会报错成别的原因并留记录；Chat/Responses 错误没有 \`code\` | 一律“没有渠道提供”，不留记录，\`code: model_not_found\` | A |
| 5 正则 | 只比清洗后的小写名，区分大小写 | 不分大小写，原名和清洗后的名字都比 | C |
| 6 已关闭 | 记录，算失败 | 记录，结果是“已关闭”，不进成功率 | B |

请求路径：6 项都不在成功请求的路径上加步骤。选路仍是一次哈希查找加 O(通配数) 的前缀比较；改动落在建表（改配置时）、列模型、失败回复和写库。

## 1. 开关改名“限制模型”

**改哪些文件**

- \`crates/base/src/config/mod.rs:299\`、\`:354\`：字段 \`auto_enable_models: bool = true\` 换成 \`restrict_models: bool = false\`。
- \`crates/base/src/config/read.rs:633\`、\`:651\`：已知键表和读法换成 \`restrict_models\`，缺省 \`false\`。
- \`crates/base/src/channels/names.rs\`：\`Names::new\` 的参数和 \`auto\` 字段改成 \`restrict\`，\`is_off\`（\`:348-354\`）里的 \`unwrap_or(self.auto)\` 改成 \`unwrap_or(!self.restrict)\`。调用处 \`src/lib.rs:179\`、\`crates/base/src/lib.rs:368\`、\`:395\` 跟着改名。
- \`crates/admin/src/state.rs:157\`：输出字段改名。
- \`ui/src/api.ts:455\`、\`ui/src/pages/models/state.ts:101\`、\`:123\`、\`:168\`、\`:179-188\`：字段改名，\`flag\` 和 \`setAuto\`（改名 \`setRestrict\`）的方向反过来：打开限制时，同一次保存把开着的官方名和自定义模型写成明确启用（现在关掉自动启用时的做法，不变）。
- \`ui/src/pages/Models.tsx:320-323\`：开关文字和提示。
- \`ui/locales/app.zh.toml:1130-1131\`、\`app.en.toml:1130-1131\`：\`auto_new\`、\`auto_new_help\`、\`auto_on\`、\`auto_off\` 换成 \`restrict\` 一组：
  - 中文：“限制模型”；提示：“开启后，只放行这里打开的模型和自定义模型，其他请求一律拒绝。”
  - 英文：“Restrict models”；“When on, only models switched on here and custom models are served; every other request is refused.”
- \`docs/plans/13-models.md:33\`：改成新名字和新方向。

**行为变化**：默认行为不变（默认关等于现在的默认开）。只是名字和方向。

**共识**：sub2api 叫“限制模型”、默认关（\`tmp/ref/sub2api/backend/migrations/085_channel_restrict_and_per_request_price.sql:2\`，\`restrict_models BOOLEAN DEFAULT false\`）。claude-code-hub 的白名单默认空，即不限（\`tmp/ref/claude-code-hub/src/drizzle/schema.ts:231-232\`）。AxonHub 的两个相关开关默认都开，即不限（\`tmp/ref/axonhub/internal/server/biz/system_default.go:92-93\`）。三家默认都不限。

**和共识不同**：sub2api 的开关挂在每个渠道上，我们是全局一个。理由：按渠道限制已经由渠道自己的模型列表做了；模型页本来就是全局名单，开关放在那里最直接。AxonHub 把“列表”和“请求”分成两个开关，我们合成一个，保证列出的就是能请求的。

**删掉的**：\`auto_enable_models\` 字段、键名、两份语言文件里的 \`auto_new*\` 和 \`auto_on\`/\`auto_off\`。不写迁移：配置里写着旧键的会被 \`known\` 当成不认识的键处理（照 read.rs 现有规则）。用户本机配置没写这项（见 model-reject-out.md 第 1 节），不受影响。

**耗时**：无。建表时读一个布尔值。

**验收**：编好的程序，假上游一个渠道列出 \`a\`、\`b\`，模型页只打开 \`a\`。
1. 限制关：\`a\`、\`b\` 都 200。
2. 限制开：\`a\` 200，\`b\` 404 并留一条“已关闭”记录（见第 6 项）。
3. 页面切换开关后撤销，配置回到原样（读 \`/api/state\` 前后比对）。

**受影响的现有测试**：仓库测试里没有用到 \`auto_enable_models\`（\`rg\` 查过 \`tests/\` 和 \`crates/\`）。

## 2. 三处用后端同一份判断

判断只有一个：**对外的名字 = 选路表里精确能找到、且没停用的名字**，外加登录账号能用的官方名和 Codex 实时目录（同样先过停用，再过渠道名单）。通配（渠道别名 \`xxx*\` 和自定义通配）只放行、不列出，三处都这样。

实现：在 \`Routes\`（\`crates/base/src/routing/route.rs\`）里建表时算好 \`exposed: Vec<String>\`，\`listed()\` 和模型页都从它出发。

**4 处不一致各怎么收敛**

| # | 现在 | 改法 | 文件 |
|---|---|---|---|
| 1 | 模型页遍历所有渠道（\`crates/admin/src/state.rs:77\`），选路只用启用且有可用账号的（\`route.rs:975-978\`）。停用渠道的模型也算进“对外提供 N 个” | 页面的名单照旧列出停用渠道的名字（不然没处打开），但“对外提供 N 个”改由后端给：\`/api/state\` 加 \`exposed: {n, total}\`，\`n\` 取 \`Routes::exposed\` 的长度 | \`route.rs\`、\`admin/src/state.rs\` |
| 2 | Codex 实时目录里的新模型会出现在 \`/v1/models\`（\`route.rs:1143-1151\`），页面只认预设名单（\`state.rs:79-80\`） | 把 \`listed()\` 里“登录账号能列的名字”抽成 \`Routes::login_names()\`，\`listed()\` 和 \`state.rs::names\` 都调用它，页面也能看到、能关掉实时目录的名字 | \`route.rs\`、\`admin/src/state.rs\` |
| 3 | Codex 渠道手写了模型列表时，实时目录仍全部列出，但名单外的选路回 404（\`request_block\`，\`route.rs:265\`） | \`login_names()\` 里，账号所在渠道写了模型列表（\`lane.listed\`）时，目录名字必须在该渠道的列表里才列 | \`route.rs\` |
| 4 | “对外提供 N 个”前端自己算（\`ui/src/pages/Models.tsx:299-304\`）；清洗规则前端抄了一份（\`Models.tsx:25-31\`） | 删 \`exposed()\`，读后端的 \`exposed\`。删 \`cleaned()\`：第 5 项之后规则也比原名，建议规则直接用转义后的原名（\`literal\` 只做转义，\`rule\` 对官方名照旧把横线变可选，官方名本来就是干净写法） | \`Models.tsx\`、\`ui/src/api.ts\` |

\`docs/plans/13-models.md:33\` 写的“模型页是唯一的名单”改完后才成立，顺手把这句改成现在的说法。

**共识**：列表只给真正能请求到的名字，AxonHub（\`tmp/ref/axonhub/internal/server/biz/model.go:785-838\`，按已配置模型加渠道模型）、new-api（\`tmp/ref/new-api/controller/model.go:280\`，分组里启用的渠道）都这样。

**删掉的**：\`Models.tsx\` 的 \`cleaned()\`（5 行）和 \`exposed()\`（6 行）。

**耗时**：请求路径不变。\`/v1/models\` 多一次每个目录名字的哈希查找，O(目录条数)。建表多存一份名字表，空间 O(名字数)。

**验收**：编好的程序，假上游：渠道甲（启用，列 \`a\`）、渠道乙（停用，列 \`b\`）、一个 Codex 假账号，实时目录给 \`c\`、\`d\`，所在渠道手写列表只有 \`c\`。
1. \`/v1/models\` 只有 \`a\`、\`c\`；请求 \`a\`、\`c\` 能发出去，请求 \`b\`、\`d\` 404。
2. \`/api/state\` 的 \`exposed.n\` 等于 \`/v1/models\` 的条数（不带客户端密钥限制时）。
3. 模型页能看到 \`c\` 并能关掉，关掉后 \`/v1/models\` 没有 \`c\`。

**受影响的现有测试**：\`tests/client_adaptation.rs:835\` 起的 Codex 目录用例断言目录名字出现在列表里，它的渠道没手写列表，按新规则结果不变，要跑一遍确认。\`tests/cost.rs:443-445\` 读 \`/api/state\` 的 \`names\`，字段不删，不受影响。

## 3. 去掉空列表兜底

**改哪些文件**

- \`route.rs:866-876\` \`Source::serves\`：\`open\` 从“模型列表为空且不是别家官方”改成“模型列表为空、渠道里没有 API 密钥账号、且不是别家官方”。纯登录渠道仍靠 \`request_block\`（\`route.rs:265\`）按官方前缀挡住别家的名字。
- \`route.rs:1073-1079\`：\`rest\` 和 \`by_vendor\` 两张兜底表只收纯登录渠道，条件同上，写成 \`Source\` 上的一个方法，两处共用。
- \`route.rs:1107\` \`find\` 的注释、\`crates/base/src/channels/discover.rs:1142\` 的注释（“有端点没模型的渠道什么模型都接”）改成新规则。\`discover.rs:1143-1145\`“接口一个都没确认时不能先交出去”的理由随兜底一起消失，这段判断保留（没确认的接口本来就不该用），只改注释。

**行为变化**：含 API 密钥、模型列表为空的渠道只接自定义模型点名给它的请求和它的别名。抓不到模型列表的中转要手写列表或建自定义模型。

**共识**：空列表时拒绝的有三家：AxonHub（\`tmp/ref/axonhub/internal/server/orchestrator/candidates.go:147-149\`，渠道没有这个模型就跳过）、new-api（\`tmp/ref/new-api/service/channel_select.go:391-395\`，没有渠道就 404）、magpie（按调研原文 \`gateway.go:4178\`；本次在 tmp/ref 的 magpie 副本里没对上这一行，不作为依据）。放行的有两家：sub2api（\`tmp/ref/sub2api/backend/internal/service/account.go:1036-1037\`，没配映射就允许所有模型）、claude-code-hub（\`tmp/ref/claude-code-hub/src/app/v1/_lib/proxy/provider-selector.ts:140-142\`）。

**为什么跟拒绝的一边**：我们会自动抓模型列表，列表为空多半是没抓到，不等于“什么都支持”；放行会让写错的名字发到上游并计费。sub2api 自己也给 Codex 登录账号的空映射加了例外（\`account.go:1039-1043\`），说明全放行在混用渠道时出过事。

**删掉的**：兜底表里的 API 密钥渠道；两处注释里的旧说法。不加新开关。

**耗时**：建表时每个渠道多判断一次有没有 API 密钥账号，O(账号数)。请求路径不变。

**验收**：编好的程序，假上游两个渠道：甲是 API 密钥、模型列表为空；乙是假登录账号、列表为空。
1. 请求 \`xyz\`：甲不再收到请求（假上游计数 0），回 404，没有记录。
2. 给甲手写列表 \`xyz\` 后，同一请求发到甲。
3. 建自定义模型 \`xyz\` 点名甲，同样发到甲。
4. 请求官方前缀的名字（如 \`gpt-\` 开头），乙照旧收到。

**受影响的现有测试**：\`tests/flow.rs:529-540\`、\`tests/cost.rs:434-441\`、\`tests/interactions.rs:128-139\`、\`tests/client_adaptation.rs:462-472\`、\`tests/config.rs:41-47\` 的假渠道都写了模型列表，不靠兜底。\`tests/accounts.rs:84-93\` 列表为空，但是登录账号，规则不变。\`tests/checklist/\` 用真实渠道，不在 10 个测试里，不跑。

## 4. 不存在的模型：报“没有渠道提供”，不留记录，带 \`model_not_found\`

现在的主路径已经对（#181 起）：\`crates/proxy/src/lib.rs:371-379\` 查不到就调 \`reject_missing_model\`，\`:626\` 把不存在的名字标成不记录。要修的是两处漏洞和错误码。

### 4a. 登录账号冷却或停用时留记录

**位置**：\`route.rs:516-530\` \`only_login_model\`。除了“所有候选都因为 \`LOGIN_MODEL\` 被跳过”，还要求每个账号既没被地址冷却挡住（\`gate.blocked\`），也没有冷却或停用（\`:526-527\`）。账号在冷却时这个判断不成立，请求进入等待和重试，最后回 400 并留下记录。

**当初为什么加**：这段和函数一起在 #181（2188fc05，2026-12-30，提交标题“fix(forward): 登录账号都不支持的模型也直接拒绝，不写记录”）加入，之后 #231（4e7064b6）只给 \`blocked\` 加了一个参数。提交正文和 PR 正文都没写这段条件的理由。读代码推断是防御：怕把账号故障说成“模型不存在”。

**为什么可以删**：\`skip\`（\`route.rs:569-599\`）先调 \`request_block\`（\`:576\`），后查地址冷却（\`:590\`）和账号状态（\`:593\`）。\`LOGIN_MODEL\` 只取决于渠道有没有写列表（\`lane.listed\`）和名字是不是官方前缀（\`official_model\`，\`:221-223\`），都和账号状态无关。账号冷却与否，这个模型都发不出去，等它恢复也没用。sub2api 在 \`tmp/ref/sub2api/backend/internal/handler/no_account_error.go:67-83\` 写明了同一个理由：模型不受支持是定论，某个候选暂时冷却不能把它变成限流，重试永远不会成功。

**改法**：删掉 \`:522-529\` 的账号检查，只留“候选全被跳过且原因都是 \`LOGIN_MODEL\`”。净减约 8 行。

### 4b. 开了“限制模型”后，不存在的名字被报成“已禁用”并留记录

**位置**：\`lib.rs:618\` 先问 \`routes.is_off(model)\`。限制开着时，\`names.rs:352\` 对没见过的名字也返回停用，于是报 \`error.model_off\` 并记录。

**改法**：\`names.rs\` 加 \`knows(model)\`：渠道列出过（\`known\`）或配置里写过开关（\`toggles\`）的名字。\`reject_missing_model\` 只对 \`knows\` 为真的名字报“已禁用”。O(1) 哈希查找，只在失败路径上。

### 4c. 错误码

\`lib.rs:627-630\` 改走 \`refused(..., code: Some("model_not_found"))\`（\`:646-653\` 已有这个参数）。Chat、Responses 的 \`error.code\` 填 \`model_not_found\`；Messages 仍是 \`not_found_error\`；Gemini 仍是 400 \`INVALID_ARGUMENT\`（#346 的理由不变）。只给“没有渠道提供”这一种；“已关闭”“渠道全关”不是不存在，不给。

### 4d. 渠道还在检测时

现在 \`lib.rs:623-624\` 有渠道在检测、检测失败或排队时，找不到的模型会记录。第 3 项之后，没写列表的 API 密钥渠道不再兜底，检测中的渠道也不可能接这个名字，所以改成：回复里照旧写出这些原因（\`attempt.unserved\`），但不留记录，只写运行日志。**这一条和 #181 当时的取舍相反，需要用户确认。**

**共识**：不进请求记录三家：AxonHub（选渠道 \`tmp/ref/axonhub/internal/server/orchestrator/orchestrator.go:338\` 在写记录 \`:345\` 之前）、new-api（\`tmp/ref/new-api/middleware/utils.go:14-34\`，只写运行日志）、claude-code-hub（调研原文 \`guard-pipeline.ts:224-226\`，选供应商在建记录之前）。错误带 \`model_not_found\` 三家：new-api（\`channel_select.go:397\`）、sub2api（\`no_account_error.go:155\`）、CLIProxyAPI（\`tmp/ref/CLIProxyAPI/sdk/api/handlers/handlers_routing.go:379\`）。

**删掉的**：\`only_login_model\` 里的账号状态检查。

**耗时**：成功路径无。失败路径少一次遍历所有账号（4a），多一次哈希查找（4b）。

**验收**：编好的程序，假上游。
1. 纯登录渠道（假 Codex 账号，不写列表），请求 \`not-a-model\`：账号正常、冷却中、停用三种状态都回 404，假上游计数 0，请求页没有记录。
2. 限制开，请求 \`not-a-model\`：404“没有渠道提供”，没有记录；请求渠道列过但没打开的 \`b\`：404“已禁用”，有记录。
3. Chat 和 Responses 的错误体 \`error.code == "model_not_found"\`；Gemini 仍是 400。

**受影响的现有测试**：仓库测试里没有直接断言这几条路径（\`rg\` 查过 \`model_off\`、\`unserved\`、\`login_model\`）。\`tests/checklist/gateway.mjs:162-163\` 数连续 404，状态码不变，不受影响。

**同 PR 要改的文档**：\`PROTOCOLS.md:166\`、\`:191\`（拒绝路径和错误码）、\`docs/architecture.md:391\`。

## 5. 正则不区分大小写，原名也比

**位置**：\`names.rs:107-109\` \`compile\` 和 \`:283-304\` \`direct\`。现在规则只比清洗后的名字（小写、点变横线、去掉厂商路径），所以写 \`GPT-…\`、\`gpt-5\.6-sol\`、\`google/gemini-.*\` 都匹配不上。

**改法**：
- \`compile\` 加 \`(?i)\`：\`^(?i:(?:{pattern}))$\`。
- \`direct\` 的 \`fits\` 先比原名，再比清洗后的名字和去日期的名字。三个坑一起消失。
- \`ui/locales\` 里规则输入框的提示从“匹配规范化后的上游模型名”改成“匹配上游原名或规范化后的名字，不分大小写”。

**共识**：new-api 的模型正则比原名、区分大小写（\`tmp/ref/new-api/relaykit/match/model.go:134\`，\`regexp.Compile(pattern)\`）。AxonHub 的错误匹配规则会自动加 \`(?i)\`（\`tmp/ref/axonhub/internal/server/biz/channel_auto_disable.go:353\`），那是错误文本，不是模型名。模型名正则没有两家都不分大小写的共识。

**为什么不分大小写**：我们在清洗时已经把名字转成小写，区分大小写只会让大写规则永远不命中，不是有意的限制。上游的同一个型号大小写写法不一，比如 \`GLM-4.6\` 和 \`glm-4.6\`。比原名这一点跟 new-api 一致。

**代价**：一个名字可能同时命中两条用户规则，按现有规则不归类（\`:299\`），页面的预览（\`preview\`，\`:364\`）会照实显示。

**删掉的**：无。第 2 项删的 \`cleaned()\` 就是因为这一项不再需要前端抄清洗规则。

**耗时**：建表时每个名字每条用户规则最多多比一次，O(名字数 × 用户规则数)，不在请求路径上。没见过的名字在 \`find\`（\`:314-316\`）里现算，也只在失败路径和停用判断上。

**验收**：编好的程序，假上游渠道列出 \`GPT-5.6-Sol\`、\`google/gemini-9-pro\`、\`gpt-5.6-sol\`。分别建规则 \`GPT-5\.6-sol\`、\`google/gemini-.*\`、\`gpt-5\.6-sol\`，读 \`/api/state\` 看三个名字各归到对应的官方名下。

**受影响的现有测试**：\`tests/cost.rs:430-450\` 用 \`/api/state\` 的 \`names\` 检查归类，规则都是内置表，内置表不走用户正则，结果不变，要跑一遍确认。

## 6. “已关闭”照常记录，不算进成功率

**口径**：和 #316（964b9a30）刚合的“取消不计成功率”放在一起。两者都是“记录、计数、但不进成功率的分母”。#316 之后成功率 = 1 − 失败 ÷ (总数 − 取消)。改后 = 1 − 失败 ÷ (总数 − 取消 − 已关闭)。已关闭指两种：模型被关掉（\`error.model_off\`）、提供它的渠道全关着（\`error.model_channels_off\`）。都是用户自己的设置造成的，不是服务故障。

**改哪些文件**
- \`sdk/src/lib.rs:423-431\`：\`outcome\` 加 \`OFF = 5\`（网关在本地按用户设置拒绝）。
- \`crates/proxy/src/lib.rs:616-635\`：这两种情况把 \`record.outcome\` 设成 \`OFF\`。
- \`crates/base/src/store/mod.rs:183-187\` \`failed\`：\`OFF\` 也不算失败。
- \`crates/base/src/store/query.rs:393\` \`FAILED\`：\`r.outcome NOT IN (3, 5)\`；\`:765\` 分钟口径的 \`n_cancel\` 改成 \`r.outcome IN (3, 5)\`；\`:103-111\` \`result_name\` 加 \`"off"\`；\`:430-433\` 筛选加 \`Off\`。
- \`crates/base/src/store/writer.rs:527\`：小时汇总的计数改成 \`CANCELED || OFF\`，字段 \`canceled\` 改名 \`unrated\`，\`:66-70\` 的注释写明含已关闭。
- \`ui/src/api.ts:151\`、\`ui/src/pages/Requests.tsx:29\`、\`ui/src/pages/requests/cells.tsx:21\`：结果多一种“已关闭”，灰色。\`ui/src/pages/channels/state.ts:135\` 的过滤同时排除 \`off\`。两份语言文件加一个词。

**表结构不动**：小时汇总仍写 \`usage_cancel_hourly.n_cancel\`，只是含义扩大成“不计成功率的条数”，在 \`writer.rs\` 注释里写明。换表名或列名要么写迁移、要么抬库版本把用户的库改名放一边，都不值。这一点是取舍，写在这里。

**升级前的数据**：已经在库里的“已关闭”记录 outcome 是 \`ERROR\`，照旧算失败，不补算（项目不写迁移）。小时汇总同理。

**共识**：sub2api 把这类拒绝单独记进运维错误日志，并按“客户端配置问题”归类，不算路由容量问题（\`tmp/ref/sub2api/backend/internal/handler/no_account_error.go:78-80\`）。magpie 也留记录（调研原文 \`gateway.go:3920-3932\`）。“记录但不算失败”只有 sub2api 一家是同一思路。要它的理由：本机 751 条“已关闭”占全部失败的一半，12-31 当天去掉后失败率从 12.7% 降到约 2.7%（model-reject-out.md 第 2 节的只读查询），不拆开就看不出真实故障率。

**耗时**：写库时多一次整数比较。请求路径无。

**验收**：编好的程序，假上游渠道列 \`a\`、\`b\`，关掉 \`b\`。请求 \`a\` 成功 1 次、上游回 500 失败 1 次、请求 \`b\` 2 次。
1. 请求页 4 条，\`b\` 的两条结果是“已关闭”。
2. 仪表盘分钟口径和小时口径的成功率都是 50%（1 ÷ 2），不是 25%。
3. 筛选“失败”只出 1 条，筛选“已关闭”出 2 条。

**受影响的现有测试**：\`tests/flow.rs:2085-2089\` 断言取消的结果名是 \`canceled\`，不变。没有测试断言成功率。

## 7. 拆 PR

| PR | 内容 | 文件（约） | 格 | 依赖 | 分支 |
|---|---|---|---|---|---|
| A | 第 4 项 + 本方案 | \`route.rs\`、\`names.rs\`、\`proxy/src/lib.rs\`、\`PROTOCOLS.md\`、\`architecture.md\`、本文 | 1 | 无 | 普通分支 \`fix/unserved-model-not-recorded\`，把本文的提交拣过去；\`Refs: #365\` |
| B | 第 6 项 | \`sdk/src/lib.rs\`、\`proxy/src/lib.rs\`、\`store/mod.rs\`、\`store/query.rs\`、\`store/writer.rs\`、界面 4 个文件、语言文件 | 1–2 | A（同改 \`proxy/src/lib.rs\` 的 \`reject_missing_model\`） | 普通分支 \`fix/model-off-not-rated\`；\`Refs: #365\` |
| C | 第 1、3、5 项 | \`config/mod.rs\`、\`config/read.rs\`、\`names.rs\`、\`route.rs\`、\`discover.rs\`、\`src/lib.rs\`、\`base/src/lib.rs\`、\`admin/src/state.rs\`、\`Models.tsx\`、\`models/state.ts\`、语言文件、\`13-models.md\` | 2 | A（同改 \`names.rs\`、\`route.rs\`） | 普通分支 \`fix/restrict-models\`；\`Refs: #365\` |
| D | 第 2 项 | \`route.rs\`、\`src/server.rs\`、\`admin/src/state.rs\`、\`Models.tsx\`、\`api.ts\` | 1–2 | C（同改 \`route.rs\`、\`Models.tsx\`、\`state.rs\`） | 本分支 \`fix/issue-365-model-scope\`；\`Closes: #365\` |

顺序：A 先合；B 和 C 改的文件不重叠，可以同时做；D 等 C。本分支是 \`gh issue develop\` 建的，合并时会关 issue，所以留给最后一个 PR。

C 超过 10 个文件（12 个左右），大半是改名带出的一两行。不拆的理由：开关改名和去兜底要一起上，单独去兜底时开关名字还是反的，用户读不懂。

## 8. 没定、没验证的

- 4d“渠道还在检测时不再记录”和 #181 的取舍相反，要用户定。
- 所有行号基于 dev 4bf6d395；magpie 的 \`gateway.go:4178\`、\`:3920-3932\` 和 claude-code-hub 的 \`guard-pipeline.ts:224-226\` 是调研原文给的，这次在 tmp/ref 的副本里没对上，没有当成依据。
- “已关闭”在本机是 751 条、占失败一半，是调研时的只读查询，本次没重跑。
- 各 PR 的行数没估；测试要到实现时跑，本文只按 \`rg\` 列出可能受影响的用例。
