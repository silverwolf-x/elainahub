# 0.1.1 之后的这一轮

目标：网页和桌面客户端都好用；每个经过网关的请求都按官方美元价入账；价格和模型名自动同步。

所有分支从 `next` 开，PR 发往 `next`，做完一起进 main。

## 用户的决定

- 托盘面板用 NSH，照 AxonHub 桌面端的样子做，但只要最精炼的部分。
- 管理页只有网页一套，在浏览器里打开，手机和别的电脑也是它。不用 NSH 再写一遍，每个功能只做一次。（已定，还没做：改为网页和面板用同一份 NSH TSX，仍然每个功能只做一次，见 [93-one-ui.md](93-one-ui.md)。）WebView2 窗口删掉。
- 在本机测试时把所有按钮都按一遍，记下繁杂的地方，然后删减。
- 只按官方美元价计价，不要倍率。
- 去掉没有意义的确认框。能撤销的直接做，再给“撤销”；只有删数据和作废密钥才问。
- 不要接入指南。不要 GPT-5.5 的降智检测（`ft-lattice`）。
- 占用保持很低。动画只用 CSS 的 transform 和 opacity，并遵守 prefers-reduced-motion。

## 接口约定

### A 入账

- 所有发往上游的推理请求都写请求记录：客户端的、插件的、添加渠道时的探测、隐藏提示词检测、账号测试、界面上的手动测试。读模型列表和查余额不花钱，不记。
- `Origin` 能说明来源：`client`、`plugin`、`probe`、`hidden`、`test`。请求列表的接口带 `origin`。渠道还没保存时，渠道编号是 0，名字写主机名。
- `POST /api/try`，正文 `{channel_id, account_id?, model, text?}`，发一次真实的小请求，返回 `{request_id, status, ttft_ms, duration_ms, model_reported, usage, text, error?}`。

### B 和 C 是同一个模块

官方名字和官方价格来自同一份价表，由同一个插件（`ft-cost`，界面上叫“模型和价格”）提供。不另外维护名字表，`assets/names.toml` 删掉。

- 价表的键就是官方名。同步一次，名字和价格一起更新，新模型自动出现。
- 默认正则由官方名自动生成，不写进文件。配置里只存用户改过的规则和开关。
- 价表里同一个模型有几个官方写法时（带日期的、别名），主名字那条用 `same: [..]` 列出其他写法，由 `ft-cost` 换算时生成。
- 插件给主程序一份 `models()`：`[{name, vendor, same: [..]}]`。主程序在生成配置快照时和价表更新后各取一次，用来归类。请求路径上仍然只查表。
- 插件关掉时不归类，所有名字原样可用，也没有花费。

### B 价格

- 价格直接从 LiteLLM 的公开价表取，地址写在 `ft-cost` 的清单里。约 365 KB（gzip），解开约 7 MB，上限 32 MiB。`plugins/ft-cost/src/litellm.rs` 逐个型号换算成价表的形状，只存换算后的。
- 只收各家官方的文本模型。过了 `deprecation_date` 的、名字在过时清单里的（`gpt-4`、`claude-3`、`gemini-2` 等开头）、别家托管的、输入输出价全是 0 的不收。清单只列旧的，新型号自己会进来。读不懂或没有认识的型号，整份不收。
- 插件清单新增 `[[feed]]`：地址、几小时取一次。主程序负责下载（只许 https、限大小、走总代理、带 ETag），存进数据目录，交给插件。校验不过就继续用旧的，并把原因显示出来。关掉插件就不联网。
- `ft-cost` 用 feed 收价表，内嵌的那份垫底。
- 去掉渠道倍率 `price_permille`。旧配置里有这一项时照常读，不报错，不再起作用。
- 整份不收、继续用旧的：读不懂、有负数、日期不是真实日期、日期比今天晚两天以上、比正在用的旧。正在用的日期比今天晚时不比新旧，免得挡住之后的好表；但比程序内嵌的还旧的任何时候都不收。以前存下的未来价表启动时也按这条查，作废后重新下载。存盘的价表在插件建好时当场装上（启动、重新打开、换文件），早于第一笔账单。
- 其余按型号各自处理，一个可疑的不挡别的更新。和正在用的比，单价差十倍以上、变成 0、少了缓存价、长上下文价、低谷价或某一档、长上下文门槛变了、长上下文价变得和标准价一样，这个型号沿用旧价，在模型页列出哪个型号、哪个价、从多少到多少。没有期限，用户点“用新价”才换，换了重启也不变回去。新型号自己各档差十倍以上时暂不计价。
- 价表里没了的型号沿用最后的价，模型页标“沿用旧价”。真退役的型号也一直留着：没人再请求它就没有花费，中转还在卖就仍有价可算。
- 只有一个来源，不再和 models.dev 核对。单次变化一半以上、缓存读价高于输入价也不再单独扣下，只看上面那几条。
- 来源的价不对时，用户在插件设置里手写价格，它优先于价表。`assets/prices.json` 只在断网时垫底，在里面改价不会盖过下载的。
- 内嵌的比网上新（刚升级程序）不算出错。
- 测试开关 `ELAINAHUB_TEST_ENDPOINT` 也管清单里的下载地址：换成 `http://127.0.0.1:端口` 上的同一个路径。换了地址，上次下载的就作废。
- 长上下文加价、低谷价、已公布的调价都由价表表达（`over`、`week`、`from`），逐项和官网核对。
- `GET /api/prices` 返回 `{updated, fetched_ms, error, error_en, models, held}`，`POST /api/prices/refresh` 立即取。`held` 是 `[{name, known, changes: [{tier, over, week, field, old, new}]}]`。`POST /api/prices/accept`，正文 `{models: [名字]}`，用上这几个的新价，返回同上。

### C 模型名

- 新配置 `[name."官方名"]`：`pattern`（正则）、`enabled`。默认规则由官方名自动生成，用户改过的覆盖默认的，删掉就回到默认。
- 用 `regex-lite`。只在生成配置快照时匹配，请求路径上只查表。
- 归一只合并写法：厂商前缀、大小写、标点、日期、中转加的后缀。版本不同、价格不同的模型不能合并。
- 客户端用官方名或原来的名字都能请求。`/v1/models` 只列启用的官方名和没归类但启用的名字。停用的名字请求时回 404。
- 每次尝试记下官方名（`Try` 和 SDK 的 `TryView` 各加一个字段），计价用它。
- `/api/state` 加 `names: [{official, vendor, pattern, builtin, changed, enabled, members: [{channel_id, model}]}]` 和 `unnamed: [{model, channel_ids, enabled}]`。`POST /api/names/preview`，正文 `{pattern}`，返回 `{models: ["渠道里的原名"]}`，去重；正则写错时回 400，说明错在哪。
- `changed` 只表示用户写了自己的正则。只停用过的不算，所以“恢复默认”不会一直在，撤销也不会把默认正则写进文件。一个名字的改动都删掉后，配置里不留空表。
- 现状：`ft-cost` 的 `models()` 给的是正在用的价表，内嵌的或下载的；换了价表就重新归类。退役旧名（如 `deepseek-v4-flash`）写在 `litellm.rs` 的 `FLASH_NAMES`，每次换算都并进主名字。

### D 更新

- 配置 `[update]`：`channel`（`release` 或 `prerelease`）、`auto`（默认开，启动后和每 24 小时查一次）。
- `GET /api/update` 返回 `{current, latest, newer, prerelease, notes, url, published_ms, checked_ms, asset: {name, size, digest}, installed, error}`。
- `POST /api/update/check` 立即查。`POST /api/update/install` 只给安装版用：下载安装包，核对 GitHub 给的 SHA-256，对上了才运行。便携版给下载地址。
- 实现在 `src/update.rs`。`GET /api/update` 另带 `channel`、`auto`，`asset` 另带 `url`（便携版的下载地址）；两个开关用 `PATCH /api/config` 改 `update.channel`、`update.auto`。
- 默认值：启动 30 秒后首查；查列表超时 30 秒、下载超时 600 秒；安装包上限 200 MB；最多跳转 5 次；只看最近 30 个发布。安装包存在数据目录的 `update/` 里，运行的是带界面的安装程序，由它关掉正在跑的网关。

### E 压测和清理

- `bench` 不再链接网关，改为启动编译好的 `elainahub.exe --headless` 来测。现在是 269 秒，其中 238 秒在编译，要降到 27 秒以内。`bench.rs` 只用标准库，用 rustc 直接编；内存分配次数和最小中转对照不再测。CI 用 `--quick`（次数十分之一），完整次数手动跑。
- 删掉 `ft-lattice` 和发布附件里的 `bench.exe`。

### G Codex 防降智

参照 cpr-jzjc（MIT，跑在 codex-proxy-rs 上）的整套流程，做成一个默认编译进来的插件 `codex-guard`，取代 `probe` 和 `ft-fingerprint`。

- **流程**：被动信号命中 → 主动复测 → 确认后选路避开这个账号 → 定时再测 → 恢复正常后自动放回。避开不等于停用：没有别的账号可用时照样用它。
- **被动信号**：上游回报的模型不同、`top_p`、安全缓冲头。研究里有正常账号也命中的例子，所以信号只触发复测，从不直接下结论。
- **主动检测**：数字指纹（lm-detector，MIT）、10 毫秒音频、`top_p`。可以单独选，也可以设先后和复检方法。
- **花额度的地方要说清**：每次检测发几个请求、花了多少，都写进请求记录。同一账号有冷却时间，每天有上限。
- 不用客户端自带的登录做后台检测。不注入会话状态，不换 IP，不伪装客户端。
- 状态 `GET /api/guard`：每个账号 `{account_id, state: unknown | clear | suspect | degraded, avoided, signals, checked_ms, next_ms, last: {method, model_seen, score, requests}}`。`POST /api/guard/{account_id}/check`，正文 `{methods?}`，马上测。`POST /api/guard/{account_id}/release` 手动放回。

### H Claude 和 Codex 的官方登录

两家都给两种方式，并排放，不分主次：**账号登录（OAuth）** 和 **官方 API key**。

- Claude 还收 `claude setup-token` 生成的长期令牌，按 OAuth 令牌的方式发送。
- 粘贴时按前缀认出是哪一种。认错家、少粘一截，当场说明。
- 同一个官方渠道里两种账号可以混用，按优先级接力，例如订阅额度用完再走 API key。
- 接口：`GET /api/state` 的 `presets` 每项加 `logins: ["oauth", "api_key", "setup_token", "client"]`。`POST /api/upstreams` 收 `{preset, login}`，一次建好渠道和账号。

### I 余额

- 移出 `discover.rs`，单独成 `src/balance.rs`。每种接口一行登记：怎么认、取哪个地址、怎么读。
- 至少支持：new-api 和 one-api 系、sub2api、DeepSeek、Moonshot、OpenRouter、SiliconFlow。官方 OpenAI 和 Anthropic 的 API key 查不到余额，就直说。
- 添加后立即查，之后按用量定时查，也能手动刷新。记住上次成功的接口，不每次把所有地址试一遍。
- 失败要写明原因：不支持、密钥没权限、网络不通、格式变了。查不到绝不显示成 0。
- 现状：登记表、账号视图的 `balance`、`POST /api/accounts/{id}/balance`、定时查询和记住上次的接口已做。用过的账号最多 10 分钟一次，没用的 6 小时一次，连续查不到加倍到 6 小时，同时最多 4 个。new-api 按站点 `/api/status` 的 `quota_per_unit` 换算，读到一次记到退出。读数只在内存里，重启后重新查。还没做：`bill-check` 改用同一份读数（它走插件代发，要主程序给插件新接口）；DeepSeek、Moonshot、OpenRouter、SiliconFlow 的路径和字段还没对照官网复核。
- 账号视图加 `balance: {left, used, total, currency, low, unlimited, source, checked_ms, error}`。`POST /api/accounts/{id}/balance` 立即查。`bill-check` 改用同一份读数。

### J 真实的请求头和响应头

- 请求列表每行有一个“头”按钮，点开侧栏只看头：发给上游的请求头、上游回的响应头放在最前，客户端那两个方向在下面。多次尝试可以切换，能搜索，能整份复制。
- 存实际值，包括 `host`、`content-length` 这些发送时才加的。现在不认识的请求头默认只存长度，改为存原值。
- 密钥、令牌、Cookie 仍然只露末尾，复制出来也一样。
- `GET /api/requests/{id}/headers` 返回 `{attempts: [{seq, channel, account, status, sent, received, stream}], client: {received, sent}}`，每个头是 `{name, value, masked}`。

### K 托盘面板

参照 `tmp/ref/axonhub/designs/axonhub-desktop-panel` 和 `cmd/axonhub-desktop/panel_*.go`（Apache-2.0）。左键点托盘图标，在图标旁弹出；点别处或按 Esc 就收起。一屏看完，没有标签页。从上到下：

1. 名字和运行状态。出错时这里直接写原因。
2. 今天的四个数：花费（有没算出价钱的，下面小字写几个）、请求、词元（下面小字写缓存命中率）、失败。面板开着跨过零点，半秒内换成新的一天。
3. 最近一次请求的走向：客户端 → 网关 → 渠道，下面是模型、花费、用时。正在进行时线条有流动动画，用系统合成，空闲时不重画。
4. 要留意的账号，最多三个：要重新登录、被上游限制、降智、额度快用完、余额不足。没有就不显示这一块。降智和 `GET /api/guard` 同一份数据，面板开着时每 10 秒读一次。余额不足用 `balance.low`。面板高 660；三个提醒账号加出错原因的满载情形由窗口测试的 `panel-problem` 截图覆盖。
5. 最近五个请求：客户端 → 渠道、模型、花费、用时。点一下在管理页打开它。
6. 底部：打开管理页、退出。

口令 60 秒内有效，只能换一次（`POST /api/session`）。手动启动时直接弹出面板；开机启动带 `--tray`，只留图标。“今天”按本机时区。`[window] close_to_tray` 不再起作用，设置页里已去掉。

不搬的：密钥、渠道、模型三个标签，手动刷新，“每 5 秒”。打开时由网关推送更新，收起后不取数据、不占 CPU。右键菜单只留：打开管理页、开机启动、退出。

“打开管理页”用默认浏览器打开带一次性口令的地址，口令用过就作废，换成浏览器里的会话。

### M 接口里的花费

花费由 `ft-cost` 算，存在它的表里。主程序在 `src/cost.rs` 一处读，网页和托盘面板都从这里拿。插件关掉时，下面的字段是 null，`cost_state` 是 `off`。

- `GET /api/requests` 每行，和 `/api/live` 推的 `request`：加 `client`、`cost_usd`、`cost_state`（`ok`、`partial` 用量不全、`unpriced` 没有价格、`unknown` 上游没报用量、`off`）。列表能按 `origin` 筛。
- `GET /api/requests/{id}` 加 `bill: [{seq, state, usd, source, note, lines: [{kind, tokens, per_million, usd}]}]`，每次尝试一项。`kind` 是 `input`、`cache_read`、`cache_write`、`cache_write_1h`、`output`。`note` 写明用了长上下文价或低谷价。各行加起来等于 `usd`。
- `GET /api/usage` 每行加 `cost_usd` 和 `unpriced`（没算出价钱的次数）。另收 `from_ms`，给“今天”用，时区以浏览器为准。汇总按整点存，差半小时的时区，“今天”会多算进零点前的半小时。
- 状态的细则：失败又没报用量的尝试不计费，算 0 美元、`ok`。换过渠道的请求，花费记在每次尝试的渠道上，请求数只记在最后一个渠道上，所以可能有请求数是 0、花费不是 0 的行。按模型汇总时用量和花费都归到现在的官方名，没归类的用发出的名字。按客户端汇总时，网关自己发的合成 `key` 为空的一行。插件没开的那段时间，请求的状态也是 `off`。
- 插件开着却没算成的（出错、被自动停用）是 `unpriced`，也计入汇总的 `unpriced`，之后自动补算，见 58。等着补算的请求行带 `cost_pending: true`（`bill` 里那次尝试带 `pending`），列表和详情写“待补算”，不写“没有价格”。插件行带 `last_error_ms`，页面写明最近一次出错的时间。补算完一批，`/api/live` 推一条空的 `costs`，说明旧请求的花费变了。
- 托盘面板用 `cost::since`（从某时起的合计）和 `cost::of`（按请求编号查）。

### F 界面

导航六项：概览、请求、渠道、模型、插件、设置。“关于”放在设置里。

- **概览**：花费放在最前面，按今天、7 天、30 天切换，能按模型、渠道、客户端拆开。四个数（花费、请求、词元、失败）跟着时段走，下面一张花费图（今天按小时，其余按天，浏览器里归并按小时的行）和一张按花费排序的表。概览不再画插件视图和“看数字”折叠。没有花费数据时写“—”，不写 0。
- **请求**：每行有花费和来源。点开看计费算式：各类 token 乘单价，写明用了长上下文价还是低谷价。
- **渠道**：左边列表，右边详情。粘贴地址和密钥就自动检测并添加，一步完成。每个账号和模型旁边有“测试”。
- **模型**：按厂商分组，一行一个官方名，带开关。点开能改正则，边改边看匹配到谁。
  - 现状：页面已做，只在假后端上点过。分 在用、全部、没归类；厂商开关可撤销；归到… 把清理后的名字并进目标的规则，直接生效，不弹确认，给“撤销”；归不进去时说明原因，不保存；手工分层在“高级”里。规则框跟着网关里现在生效的规则走（保存、恢复默认、归到、撤销之后都一样）；常见的正则错误用直白的话说明；“立即同步”的结果和时间写在按钮旁边。
- **插件**：按 `group` 分组：客户端、选路、转换、计费、检测、记录、通知。清单新增必填的 `group`。每个插件一个详情页，设置、数据、按钮都在里面。
- **按钮反馈和长内容**：结果和时间写在按钮旁边，不弹提示。“检测降智”只给 Codex 登录账号，检测中两秒读一次。渠道列表和账号卡片显示余额，不够用用提醒色，查不到写原因。插件的渠道表和账号表在插件详情页看（`#/plugins/p/插件/channel|account/编号`），渠道“高级”和账号详情只留一行链接。花费一律写“按官方美元价”。
- **检测**：能主动跑的检测集中放在插件页最上面，选渠道和模型就能跑，结果留在原处。
- **设置**：网络、访问密钥、数据和备份、外观、关于。

### N Codex 账号管理

对照 codex-proxy-rs（下称 cpr，Apache-2.0，路径相对 `backend/crates/providers/openai/src/`）。这里只做了静态阅读，没有连过任何真实账号；标“未查”的没有核对。

| 能力 | 它们怎么做（文件:行） | 我们现在（文件:行） | 做不做，为什么 |
|---|---|---|---|
| 提前刷新、单飞、先落盘 | `credential/refresh.rs:239`、`:527`；分布式租约 `credential/admin/refresh.rs:22` | 提前 10 分钟加打散 `accounts/refresh.rs:58`，单飞 `:138`，落盘 `:181`，请求前 60 秒兜底 `accounts.rs:712` | 已有。租约是多机的，不做 |
| 临时失败重试 | 30 分钟窗口内 5 次退避，之后每 10 分钟；访问令牌过期后最多再救 2 小时 `credential/refresh.rs:36-42` | 30 秒翻倍到 10 分钟，一直试 `accounts/refresh.rs:76` | 不改。单机一直试更省事 |
| 哪些错误是终局 | `refresh_token_expired/reused/invalidated`；非 401 且文字含 `account has been deactivated` 记为封禁；其余 401 有限重试 `credential/token_client.rs:817` | 7 个错误码判重登，4 个字样判受限 `oauth.rs:334-372` | **做**：受限字样里没有 `deactivated`，封号会被当成临时失败一直重试 |
| 一个刷新令牌两个主人（codex CLI、AxonHub 还在用） | 只把 reused 记为失效 `credential/token_client.rs:835`；另一方的文件不去读（其余未查） | reused 直接判重登 `oauth.rs:334`；只有用户点按钮才读本机文件 `import.rs:86`；旧文件再导入不会覆盖新令牌 `accounts.rs:938` | **做提示**：reused 时说明“另一个程序用过这个令牌”，给“从本机重新导入”按钮。不自动读别人的文件（AGENTS.md），不回写别人的文件 |
| 账号停用后落盘、告知 | 写账号状态和原因 `credential/refresh.rs:609` | 停用状态只在内存 `accounts.rs:389`，重启后忘记并重新撞一次；只有账号行显示 `ui/parts.js:102`，刷新路径不发通知 | **做**：状态落盘，横幅和托盘提醒 |
| 空闲账号定时查用量 | 默认每 15 分钟 `config.rs:173`，挑选在 `credential/quota/scheduling.rs:380` | 只在点击和刚登录时查 `accounts.rs:810` | **做**：和余额同一节奏 |
| 窗口到点恢复 | 查到用量降到 10% 以下才放回 `credential/quota/recovery.rs:16`、`:38` | 过了重置时间按 0 算 `accounts.rs:434`，冷却按响应头的重置时间 `rules.rs:244` | 不改。定时查用量会纠正提前放回 |
| 重置券 | 列出和使用 `credential/quota/reset_credits.rs:119`、`:144`，接口 `transport/reset_credits.rs:93`、`:135` | 没有 | **做**：只显示数量，手动用，不自动花 |
| 订阅到期、套餐变化 | 查 `/backend-api/subscriptions` `transport/subscription.rs:26` | 套餐名随刷新从令牌里更新 `oauth.rs:192`，没有到期时间 | **做**：显示到期日；先读 id_token 的字段，没有再查接口（字段名未验证） |
| 工作区、组织 | 另存 `chatgpt_user_id` `credential/types.rs:60` | 账号编号取 `chatgpt_account_id`，再比邮箱 `oauth.rs:177`；但同一次导入只按 `subject` 去重 `admin/accounts.rs:232` | **做（修错）**：团队里两个人的文件一起导入会只剩一个，去重要带邮箱。登录时选工作区交给官方网页，不做 |
| 每账号模型列表 | 每账号拉取，1 小时刷新 `credential/catalog/mod.rs:41` | 按预设的模型名前缀 `discover.rs:56`、`route.rs:164` | 暂不做。账号少，模型不可用时换号已够 |
| 预热（发一次请求让窗口开始计时） | `credential/quota/warmup.rs:126` | 没有（`lib.rs:265` 的 warm 只是预连接） | 不做。自动花额度，用户没要求 |
| 批量导入 | `credential/admin/import.rs:29` | 数组、多文件拼接，上限 1000 个 `import.rs:16` | 已有 |
| 导出 | `admin/provider.rs:1096`，格式 `credential/admin/document.rs:78` | 没有 | **做**：换电脑要用；导出后两边共用一个刷新令牌，界面要写明 |
| 账号备注 | `admin/credentials.rs:162` | 只有名字 `types.rs:183` | **做**：一个字段 |
| 设备指纹、Cookie、亲和、租约 | `credential/devices`、`cookie.rs`、`affinity.rs` | 不对照 | 不做：多机或伪装用途 |

**做的顺序和接口**

1. 不丢账号、说清原因。
   - 导入去重键改为 `kind + subject + 小写邮箱`。唯一值得加测试的一条：两个同 `account_id`、不同邮箱一起导入得到两个账号。
   - `HELD` 加 `account_deactivated`、`account has been deactivated`。
   - 停用状态存进数据目录（和冷却同一处）：`{account_id, kind: "needs_login" | "restricted", cause: "reused" | "revoked" | "expired" | "refused" | "banned", reason, at_ms, fingerprint}`。`fingerprint` 是正在用的凭据指纹（API 密钥或刷新令牌），和现在的不同就作废这条记录。
   - 账号视图的 `status` 加 `cause`、`at_ms`。新停用时写一条通知（`account.dead.<id>`），恢复或删除时撤掉。`cause = reused` 的按钮是“从本机重新导入”（现有 `POST /api/upstreams/{id}/import` 的 `local`）和“重新登录”。
2. 定时查用量：Codex 账号用过的 10 分钟一次、空闲 30 分钟一次，停用的不查，失败退避到 6 小时，同时最多 4 个（沿用 `balance_due` 的写法）。账号视图加 `usage_checked_ms`、`usage_error`。查询不耗额度，失败不改账号状态。
3. 订阅和重置券：账号视图加 `plan_expires_ms: number | null`、`reset_credits: {available, expires_ms} | null`（随第 2 步一起查，查不到为 null，不显示成 0）。`POST /api/accounts/{id}/reset-credit` 用掉一张，返回 `{message}`，用完立刻查用量；请求结果不明时不自动重试。界面要先确认。
4. 备注和导出：`AccountConfig` 加 `note: String`（默认空），`PATCH` 账号可改。`POST /api/accounts/export`，正文 `{ids}`，返回 `{content}`：CLIProxyAPI 格式的 JSON 数组（`type, access_token, refresh_token, account_id, email, expired`），现有导入直接认。只在用户点击时生成，不落盘、不进日志。

费用：后台 O(账号数)，请求路径不变。

验收后补：手动测试的回答记进账号状态（成功和 401、402、403、429）；余额接口报错时写状态码和原话（404 才算没有这个接口）；账号全停用在渠道列表写明并给“启用账号”；并列的每一个都能分开；宽屏详情吸顶；隐藏提示词写出这次检测的花费；横幅超过 3 条收起，预热连不上并进渠道横幅。
第三轮验收后补：列表里的“启用账号”用渠道下的账号路径，出错写在那一行；经接口改渠道地址时，旧地址（同协议、主机、端口）上的手写接口跟着搬、路径不变，别处的不动并在“高级”写明，手改 config.toml 照字面；余额接口超时和格式认不出改成看得懂的话；同一渠道查不到余额的原因只写一次；隐藏提示词的花费写在结果旁边，这一块排到对比表前面。手动“重新检测”通过后和自动检测一样丢掉读失败的余额；自动再试写几点几分几秒；检测没通过统一叫“检测没成功”；合并横幅里相同的解释只写一遍；窄屏访问密钥换行写全。同一主机上只换路径，手写接口保留自己的路径并在页面写明。英文页里横幅共用的解释和状态码后的冒号也换成英文写法。

现状：第 1 步已做，账号状态带 `cause`、`at_ms`、`reason_en`，随停用记录存盘；英文页面显示 `reason_en`。第 2 步已做（登录账号含 Claude；长期令牌不查）。第 3 步已做：订阅到期只读接口的 `active_until`（id_token 里的字段没核对到，不读）；用券接口回复的 `code` 含义没核对，原样显示。第 4 步已做（备注、导出）。便携版实测还没做。

## 页面（u-polish）

- 页面脚本拼在一起：顶层定义重名或译文表键重复时 `build.rs` 停下并写出两个文件。没有任何账号的渠道直接给“添加账号”。后端新增的中文句子都要在 `text.js` 的 `RELAYED` 里配英文。（旧脚本的做法；已定，还没做：换成 TSX 后删掉。）
- 画整页出错写在页面上；动画帧 200 毫秒没来就用定时器画；读取途中要求重读，读完再读一次。
- 渠道上按方向键顺序不变是假后端不重排，网关按 `priority` 排好，页面不用改。
- `/api/try` 返回 `cost_usd`（这一次请求的花费，取自 `src/cost.rs`）。记录落盘最多等 1 秒；花费插件没开时会等满 1 秒再回空。
- 渠道列表：同级的渠道写“并列”；账号经常失败、余额用完时写出来。`balance.low` 的账号不再写“可用”，余额 ≤0 写“余额用完”，其余写“余额不足”，都不停用。
- 重画之后焦点留在原来的控件上（`dom.js` 的 `draw`），键盘可以连续排序。（旧脚本的做法；已定，还没做：换成 TSX 后删掉。）

## 验收

由没写代码的 agent 逐条实测。界面用本机的 agent-browser 无头打开、点按钮、截图，最后一轮对着编译好的程序跑。数据要极端：200 个渠道、2000 个模型、超长名字、全部失败、空数据、窄屏、深色、英文。
