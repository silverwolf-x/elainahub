# 13 模型：别名、分组、换路、场景

## 用户看到什么
「模型」页一行一个名字，点开是几层目标，拖动排序。例如 `cheap` 第一层用 DeepSeek，第二层用 Kimi。不建也能用：渠道自己有的模型默认自动出现（见下面“对外名单”）。支持 `gpt-*` 这样的通配。起标题、压缩这类小请求可以自动走便宜模型。

## 别人怎么做，弱在哪
- GoModel `internal/virtualmodels/types.go:30-75`（MIT）：一个「虚拟模型」概念管别名、分流和转移。照这个思路。
- axonhub、sub2api：别名、映射、分组、重定向各是一套，顺序难猜。
- v0.1：渠道内有别名和通配，没有跨渠道的虚拟模型。

## 选择（照计划 10.1、10.4）
只有一个概念：**模型**，含若干层，层含若干 `{渠道, 上游模型, 权重}`。查找顺序：精确的 `[[model]]`，再是渠道的别名和模型列表，再是最长前缀的通配，都没有返回该协议的 404。目标不能再指向另一个虚拟模型，这样不会成环，也一眼看得到结果。

启动或改配置时编译成表：`HashMap<名字, Arc<Route>>` 每协议一张，`Route` 是 `Vec<Tier>`。请求时一次查表。

| 项 | 下界 | 计划 | 本方案 |
|---|---|---|---|
| 查模型 | O(1) | O(1) | O(1)，通配 O(通配数) |
| 分配/请求 | 0 | 0 | 0 |
| 改名 | 改一段字节 | 前缀、新名、后缀三段 | 同左（性能分支已有） |
| 行数（估） | | 300 | 200 |

渠道内别名保留：`aliases = { "sonnet" = "claude-sonnet-x" }`，它只是自动生成一条模型目标。

## 模型页的反馈

- 开关和“保存”“恢复默认”不在 `run` 里再套同名的 `run`。`run` 忙时丢掉的调用会弹出提示，不再静默。
- 停用的模型留在“在用”里，开关显示关着。
- 有没归类的名字而列表是空的时候，页面说明并给按钮过去。
- “立即同步”每次都有回话：按钮旁写上次同步时间或失败原因，另弹一条提示。

## 对外名单
`/v1/models`、`/models`、请求放行和模型页的“对外提供 N 个”用同一个判断 `Routes::find`：选路找得到、没停用、至少有一个账号认它。模型页还列出停用的和停用渠道里的名字，好在那里打开。关着的请求 404。全局开关 `server.restrict_models`（页面叫“限制模型”，默认关）打开后，没明确启用的名字一律停用；自定义模型总是开着，自定义通配盖得住没写开关的名字，渠道通配别名盖不住。网关自己的测试和探测不经过这个判断。

别人怎么做：
- axonhub `internal/server/biz/system_default.go:92-93`：`query_all_channel_models` 和 `fallback_to_channels_on_model_not_found` 默认都是 true；`biz/model.go:791` 关掉后列表只给配置过的模型，`orchestrator/candidates.go:116` 关掉后请求报模型无效。
- sub2api `backend/internal/domain/model_allowlist.go:3`：分组白名单默认不开，开了同时过滤列表和请求。
- new-api `controller/model.go:280-282`：列表取分组里启用的模型，再按 `modelListPolicy.allows`（`:261-265`）过滤：密钥开了模型限制就只留限制内的，没配价格的默认不列（自用模式或用户设置接受未定价时列）。

跟共识：默认全部对外，收紧后列表和请求一起管。不同：axonhub 分两个开关，这里合成一个，因为要求是“列出的等于能请求的”；sub2api 按分组配，这里没有分组，放全局。

时间：请求时 O(1) 查表（自定义通配 O(通配数)，同原有通配）；空间 O(名字数)。

## 模型名归类
中转把同一个型号写成 `DeepSeek-Flash`、`deepseek/deepseek-v4-flash`、`deepseek-flash-free`、`[xx]deepseek-flash-1017`。官方名和价格同一个来源：插件的 `models()` 给出 `[{name, vendor, same}]`，由 `cost` 的价表提供，不另存名字表。插件关掉就不归类。

- 先洗干净：小写，去掉厂商路径、方括号标签和 `free`，Claude 还去掉 `-thinking`（同型号同价；别家的 `-thinking` 是单独的型号，留着），点、下划线、冒号、空格都写成横线。洗完先查表，再试去掉末尾日期的。横线有没有都算同一个，但数字之间的不能少（`gpt-5-6` 不是 `gpt-56`）。
- 默认正则由官方名生成，例如 `gpt-5.6-sol` 是 `gpt-?5-6-?sol`，只给人看和改。用户写了 `[name."…"] pattern` 才真的跑正则，整个匹配上游原名或干净的名字，不分大小写；优先级是用户正则高于内置表，同时匹配两条就不归类。改过规则的内置模型，内置表认得的叫法仍归它，除非别的用户规则明确分走。归类预览和实际归类是同一个函数。
- 价表里有带日期的版本，又没有用 `same` 说明是同一个模型时，这个名字不认别的日期（如 `gpt-4o`）。版本不同不合并。
- `deepseek-v4-flash` 和 `deepseek-v4-flash-vision-exp` 归到 `deepseek-flash`。DeepSeek 的价格页（2026-12-28 查）写着这两个旧型号已下线，请求由 DeepSeek-V4.1-Flash-1214 处理，按 Flash 的价格收费。这份对照写在 `plugins/cost/src/models_dev.rs` 的 `FLASH_NAMES`。
- `enabled = false` 停用一个官方名和它的所有写法，请求时回 404。没归类的名字也能这样停用。自己定义的 `[[model]]` 不受影响。
- 同一渠道有多个写法时，先用官方名，再用不带 `free` 和 `-thinking` 的。
- 每次尝试记下官方名，存在 `attempt.official`，计价用它；官方名没有价时看原来的写法。用户给中转的写法单独写过价格时照用户的。SDK 里它在 `RecordView::try_officials`：`TryView` 是数组元素，加字段会让旧插件读错位。
- `/api/state` 的 `names` 只列渠道里有的和用户改过的。`POST /api/names/preview` 返回 `{models}`。
- 插件换了价表后送一次 `op::MODELS`，主程序重新归类。

每个不同的名字只归一次类，O(名字长度 × (1 + 用户规则数))，其余是查表。200 个渠道各 2000 个相同的名字时，40 万次出现只归类 2000 次；原来是 40 万 × 316 = 1.26 亿次正则匹配。名字全不相同时是 40 万次归类，没有用户规则就不跑正则。

## 响应里的模型名
直通时不改响应里的模型名（改了就不是原样字节，也会骗过降智检测）。转换时写客户端要的名字。

## /v1/models
列出模型名和各渠道模型的并集，去重，按客户端密钥的权限过滤。形状由 agent 插件改（卡 10）。

默认列表每一行还带能力字段，数值直接取自价表（见“模型能力”），价表没写的字段整个不出现，不写 0、null 或空数组。插件给 Claude Code 和 Codex 的列表不带。

| 字段 | 内容 | 叫法来自 |
| --- | --- | --- |
| `context_length`、`max_output_tokens` | 上下文、输出上限 | OpenRouter、AxonHub |
| `max_input_tokens`、`max_tokens` | 同样两个数 | Anthropic ModelInfo |
| `reasoning.supported_efforts`、`reasoning.default_effort` | 档位从强到弱；有默认档才写后者 | OpenRouter |
| `supported_reasoning_levels` | `[{"effort": …}]`，从弱到强 | Codex、magpie |

按列出的名字查价表（同“模型名归类”），归不到的名字（包括多数自定义模型）没有这些字段。每个模型查一次表，整个列表 O(模型数)。

登录账号的渠道通常没有模型列表。这时名字取自预设文件里的 `login_names`，是从官方公开的列表抄来的，出处和日期写在文件里。它会过时，也不保证你的套餐都能用；没列出的官方模型照样能请求。存着的登录账号给任何客户端用，这些名字所有客户端都看得到；客户端自带登录的只在请求带着登录时列出。

## 场景（scene）
内置插件，钩子 `request`。设置是一张表：类别 → 模型名。类别由主程序认：先看客户端明说的头，压缩还看正文的开头句子（见 94）。例：`auxiliary → cheap`、`compaction → 某长上下文模型`。默认表是空的，等于不动。权限检查在改写之前做，按客户端要的名字判断。场景规则是你自己写的，不算越权。
Codex 的后台任务同样按卡 10 的类别走。

## 失败路径
`[[model]]` 引用不存在的渠道：保存时拒绝并写明；手改文件时整份不生效，旧配置继续用。某层所有目标都不支持客户端协议且转换插件关着：该层视为空。场景指向不存在的模型：保留原模型并在插件错误里显示，不让请求失败。

## 文件
`src/routing/route.rs`、`src/channels/names.rs`、`src/config/mod.rs`、`plugins/scene/`、`ui/src/`。

## 验收（mock）
两层转移；同层 2:1 分流；`gpt-*` 命中且精确名优先；五种类别进五个模型；权限只允许 `a` 时请求 `b` 返回 403，场景把 `a` 改成 `b` 时放行；循环引用无法保存；改名后请求其余字节不变。

## 官方渠道和测试模型

- 官方渠道（预设里写了 `vendor`，地址是它的官方域名）没有模型列表时，不接价表里别家的模型。中转、不认识的地址、不认识的名字照旧。
- 网关里存着 Codex 或 Claude 登录账号时，`/v1/models` 列出预设的 `login_names`。
- 测试和探测挑价表里最便宜的模型（标准档输入价加输出价），都没有价钱才按名字挑。标了弃用的跳过。
- 速度（`tokens_per_s`）只算流式请求。已经汇总的旧数据不重算。

## 模型能力

从 models.dev v2 里和价格一起取，一次解析、同一份缓存和更新。存成每个型号的 `about`：`[context, output, can, efforts, thinks, effort, wire, deprecated, released]`。`can`、`efforts` 和 `wire` 是位集，名字和顺序在 `sdk` 的 `about` 模块。每个型号在插件和主程序各多几十字节，价表原文每个型号多约 45 字节。

| 字段 | 来源 |
| --- | --- |
| `context`、`output` | `limit.input`，没有看 `limit.context`；`limit.output` |
| `can` | 识图、PDF、音频、视频和出图看 `modalities`；工具看 `capabilities.tools.supported`；按格式输出看 `capabilities.structured_output`；缓存看 `capabilities.cache`；联网搜索看有没有 `cost.web_search`。指定工具看各接口的 `capabilities.tools.choice`，有 `auto` 以外的就算；并行工具和操作电脑来源没写，一律留空，只影响模型页显示 |
| `efforts`、`effort` | `capabilities.reasoning.effort` 列了哪几档就是哪几档，没列是空。默认档看 `capabilities.reasoning.default`，`type` 是 `effort` 才取 |
| `thinks` | 看 `capabilities.reasoning`：`supported` 是 false → no；没有 `toggle`、档位里也没有 `none` → always（关不掉）；默认是开，或默认档不是 `none` → default；其余 → yes；没写 `supported` 是不知道（null） |
| `wire` | 四位。`capabilities.temperature` 是 false → 不收采样参数；Gemini 有档位 → 写档位，只有 `budget` → 写预算；工具间思考见下面 |
| `deprecated` | true 或 false，`status` 是 `deprecated` 就是 true。来源没有停用日期 |

- 自适应思考不看价表，按 Claude 版本号判断，4.6 起用，规则在转换插件里。
- 工具间思考（`between_tools`）来源没写。换算代码里按型号名写了一行，只有 `claude-sonnet-5-5` 算支持。没有读官方 Models API，以后有别的型号支持要手工加。

`released` 是来源的 `release_date`，没有是 null。模型页每家里按它从新到旧排，没有日期的排最后，同一天的保持名字顺序。网关排好 `GET /api/state` 的 `names`，不动归类规则的次序，所以不影响归类和计价。

`GET /api/state` 的每个官方模型带 `about`，价表里没有是 null。`can` 只列写明支持的，没列出的意思是“价表没写支持”。同一型号带日期的写法并到主名字时，用主名字的能力。价格被扣下的型号，能力也沿用旧的。

用法（只在协议转换时，同协议直通不改）：

- 推理强度：上游不收客户端要的档位时换最近的一档，距离相同取高的。收哪几档以价表为准（按型号、定时更新），价表没写档位才用渠道的 `efforts`。要关掉推理而型号收 `none` 时直接写 `none`。都没写就照原样。`thinks` 是 no 时不写，记进丢掉的字段。
- 转成 Messages 而客户端没给输出上限：渠道的 `max_tokens`，其次价表的 `output`，最后插件设置。
- 价表可能写错，不按能力拦请求。没写识图的模型，带图片照发。
- `plugins/translate/src/models.rs` 的型号判断都留着：它们决定参数叫什么名字，价表没有这项信息；价表缺型号时也要靠它们。
