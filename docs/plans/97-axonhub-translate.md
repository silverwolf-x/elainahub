# AxonHub 协议转换调研

我们把 AxonHub 的转换代码、测试和相关 issue 拆成 **517 条**细节，逐条和我们的代码对比，去掉重复后是 **364 条**。

**现状（PR #144）：** 各行最后一列是当前状态。PR #144 做完的行标“已做（PR #144）”，用假上游在便携版上测过其中一部分，范围见 PR 评论，其余只过了编译。和 2.1 节不同的两处：DeepSeek 和 kimi-k3 的思考强度按它们的官方文档写；MiMo、MiniMax 只回传历史推理，不写关思考。错9 遇到改了模型名的中转站时，用渠道文件的 quirk `vendor = "gemini"` 指明出处。新8 没有真实流的录像。

第三节的决定是主 agent 按调研建议定的，用户没有另外表态。

几点说明：

- 第二节原有各行和附录里的旧行号以提交 0e5625a 为准。没写目录的文件在 plugins/translate/src/ 下，src/ 开头的是主程序。“我们现在怎么做”写的是改之前的样子。
- AxonHub 的路径从 llm/transformer/ 算起。它是 LGPL，这里只写行为和原因，不贴代码。
- 第二节每行都重新读过我们的代码。这次没有发模型请求，也没有跑测试。写着“要实测”的，动手前先试一次。
- 已在真实上游测过的（2026-12-28）：Codex 官方后端收 max_output_tokens，不收 temperature 和 metadata，可以没有 instructions；Claude、Chat、Gemini 三种客户端用 Codex 账号都是 200；WebSocket 的 400 错误约 0.9 秒回到客户端。

## 二、要做的

每行是一个原因，按严重程度和常见程度排。

### 会让请求失败或结果出错（21 件）

| 编号 | 用户会看到的现象 | AxonHub 怎么做 | 我们现在怎么做 | 怎么改 | 大概几行 | 把握 | 附录 | 状态 |
|---|---|---|---|---|---|---|---|---|
| 错1 | Claude Code 或 Codex 选的思考强度到了 DeepSeek、智谱、Kimi、Gemini 上没用或变了档；关不掉思考；新型号收到它不认的参数时，整个请求可能 400 | 也是手写名单，散在各厂商目录：shared/gemini_thinking.go:57-142、zai/outbound.go:139-206、moonshot/outbound.go:129-139、xai/outbound.go:112-143、deepseek/outbound.go:105-131 | 名单写死在 models.rs 全部 46 行；ir.rs:178-187 把 max 一律写成 xhigh；gemini.rs:19-20、408-435；chat.rs:373、430-438、476-486；messages.rs:322-324、385-414、432-441 | 能力从 LiteLLM 来，随价表每天更新，写请求时查。见 2.1 | 90，删掉约 50 | 字段和我们的代码都核对过；上游反应要实测 | G2 G3 G4 GT25 H1 H2 H3 H4 H5 H6 H12 H13 H14 CT3 CT4 CT5 CT6 CT7 CT8 M1 M9 M12 M19 R46 R47 G76 G77 MT25 | 已做（PR #144） |
| 错2 | Chat 客户端要 GPT 回 JSON（`response_format` 是 json_object），“用 JSON 回答”只写在 system 里：整个请求 400 | 发给 Responses 上游前看一遍用户消息，没有 json 字样就在 input 最前面补一条固定的提醒；助手说过的话不算。openai/responses/outbound_convert.go:161-251，issue #3004 | responses.rs:361-364 把 system 挪进 instructions，input 里就没有 json 了；全插件没有补提醒的代码 | 写 input 时判断一次，缺了就在第一条补提醒 | 12 | 代码确认；400 要实测 | R8 T21 | 已做（PR #144） |
| 错3 | Gemini 客户端要按格式回 JSON，上游是 GPT：400，说 schema 不合严格模式。Claude 客户端的 output_config.format 也有同样问题 | 只带名字和 schema，不写 strict。gemini/inbound_convert.go:313-324 | gemini.rs:58 和 messages.rs:90 都写死 strict:true，chat.rs:365 原样写出。严格模式要求每个字段都必填、不许有多余字段，一般的 schema 不满足 | 两处改成 false | 2 | 代码确认；400 要实测 | G1 | 已做（PR #144） |
| 错4 | 无参数的工具（很多 MCP 工具）在 GPT 上：一个工具写得不全，整个请求 400 | schema 只写了 type:object 时补空的 properties。openai/responses/outbound_convert.go:609-614 | chat.rs:349-354 只处理空串、{}、null 三种，{"type":"object"} 原样发 | write_schema 多认这一种 | 6 | 代码确认；400 要实测 | C10 T22 | 已做（PR #144） |
| 错5 | Codex 或 Claude Code 接 GPT 中转站，上游其实说了失败、取消或截断，客户端却当成正常答完，还会执行只写了一半的命令 | 先看状态，再看有没有工具调用；failed 是错误，cancelled 是取消，incomplete 没写原因算截断。openai/responses/outbound.go:459-484、outbound_stream.go:721-751 | responses.rs:458-464 只看 incomplete_details.reason，其余都算正常；flow.rs:345-348 再把它升成“要调用工具” | stop_of 读 status；失败和取消走报错 | 8 | 代码确认；哪家中转这样报，没抓到实例 | R60 R61 R45 T1 | 已做（47ec58e） |
| 错6 | 有的中转站把整段回答只放在最后一个事件里：客户端收到空回答 | 它从最后的事件补压缩块和搜索结果；正文没看到补。openai/responses/outbound_stream.go:710-760 | responses.rs:561-569 收到 completed 只读用量和停止原因。主程序 src/tap.rs:350-354 已经写明“有的中转只在最后一个事件里给出全部内容”，转换这边没跟上 | 前面一项都没收到时，用 completed 里的 output 补 | 8 | 代码确认；要用假上游实测 | T17 | 已做（PR #144） |
| 错7 | 走 WebSocket 时上游报错但没写 type，或发了 response.cancelled：客户端一直等到超时，429 也不会换账号 | 没有 type 但带 error 的帧也当错误；cancelled 是终点。openai/responses/websocket_executor.go:186-330、1475-1491 | responses.rs:528、592 当成不认识的事件；src/tap.rs:310-336 不认这两种；src/relay.rs:433-439 靠它收尾。带 type 的错误帧没事，已实测 0.9 秒返回 | tap.rs 和 responses.rs 各加两个分支 | 12 | 代码确认；没实测 | R62 C3 C5 T2 T7 | 已做（47ec58e） |
| 错8 | 同一段对话先用中转站的 Claude（或 DeepSeek、智谱的 Claude 接口），再切到官方 Claude：可能 400，说思考签名无效，而且不会自动重试 | 发官方前认一遍签名，认不出是 Anthropic 的就丢掉。anthropic/outbound_convert.go:90-117 | signature.rs:246-247 同协议时只清理带我们标记的签名；src/rules.rs:357-367 的“去掉旧推理再试”只认 OpenAI 的报错 | 先抓官方的报错原文，加进 rules.rs 的判断，复用现有重试 | 5 | 代码确认；报错文字要实测 | M43 | 已做（#147、#148） |
| 错9 | 中转站上的 Gemini 3 走 Chat 接口，Claude Code 第二轮带工具结果：可能 400，缺思考签名 | 把 tool_calls 里 extra_content 的签名读出来，下一轮放回去。openai/inbound_convert.go:23-33、outbound_convert.go:464-470 | chat.rs 读写都没有这个字段 | 签名存进我们已有的签名标记，写回时放回；没有签名的用 Google 给的占位值 | 25 | 代码确认；400 要实测 | H50 G63 | 已做（PR #144） |
| 错10 | 小米 MiMo 用工具，第二轮 400，因为没把上一轮的思考带回去 | 默认所有模型都带回。openai/outbound.go:184-194，issue #1654 | carry.rs:15 只认 deepseek、kimi、glm-。LiteLLM 没有这个字段 | 改成渠道没说就都带回，删掉名单；或名单加 mimo | 1 | 代码确认；没有 MiMo 账号实测 | H47 H48 | 已做（PR #144） |
| 错11 | Gemini 客户端带工具用 GPT 或 Claude：工具 schema 里 "minItems":"1" 这种带引号的数字被拒；默认值里叫 type 的数据还会被改成小写 | 只在 schema 的节点上改大小写，并把五种带引号的整数改回数字。gemini/inbound_convert.go:147-160、763-810，PR #3175 | gemini.rs:127-146 递归改所有叫 type 的值，不动带引号的数字 | lower() 只在 schema 位置改，顺便去引号 | 20 | 代码确认；被拒是推断 | G24 G25 GT27 | 已做（PR #144） |
| 错12 | 只写了 system、没写用户消息的请求发给 Claude 或 Gemini：上游回一个看不懂的 400 | 本地直接说清楚缺什么。anthropic/outbound.go:191-197、gemini/outbound.go:172-179，issue #2505 | messages.rs:371-382 发空 messages，gemini.rs:338-349 发空 contents | lib.rs 转换前判断一次 | 4 | 代码确认 | M21 G15 GT21 | 已做（PR #144） |
| 错13 | Gemini 客户端发 PDF 或视频的网址，或 Chat 客户端发文件网址：上游当成图片打开，报错 | 按声明的类型或扩展名分开；Chat 上游不收文件网址时直接说清楚。gemini/image_mime.go:12-33、openai/outbound_convert.go:379-391 | gemini.rs:228-231 读完就丢掉类型，没写类型的一律当图片；chat.rs:250-253 把任何网址都写成图片；gemini.rs:262 发网址时不写类型 | 网址带上类型；写不了的报清楚 | 30 | 代码确认；报错是推断 | G19 G20 GT2 H27 | 已做（PR #144） |
| 错14 | 兼容站漏掉工具参数的后半截，或工具名晚到：客户端拿到残缺参数或没有名字的工具 | 用结束事件里的完整值补缺的部分；名字没到就先扣着。openai/responses/outbound_stream.go:436-514、inbound_stream.go:828-835 | responses.rs:503-505 只有一点增量都没有时才用完整值，588 忽略参数结束事件；responses.rs:516、chat.rs:629-630 没名字也直接开始写 | 记住已发长度，补后缀；名字空着时先不写 | 30 | 代码确认；官方后端不会这样，中转没抓到实例 | R42 R43 T3 T4 T30 | 已做（PR #144） |
| 错15 | 上游流以 [DONE] 收尾但没说为什么停，工具参数只到一半：客户端当成完整命令执行 | 补停止原因前先查每个工具参数是不是完整 JSON。openai/inbound_stream.go:114-143 | lib.rs:154-156 见到 [DONE] 就按成功收尾 | 没有停止原因且参数不完整时报错 | 5 | 代码确认；没抓到实例 | H63 | 已做（PR #144） |
| 错16 | Claude Code 接 GPT 读文件时，模型给 Read 工具填了空的 pages：可能报参数错误，反复重试 | 删掉这个空参数；流式时等参数齐了再发。anthropic/read_tool_args.go:8-55 | 没有处理，插件里搜不到 pages | 写给 Messages 客户端时，只对 Read 工具删空 pages | 20 | 代码确认；要先抓一次真实失败 | M3 | 已做（PR #144） |
| 错17 | Codex 的两个工具拼名后重名（组 docs 里的 search，和组外的 docs__search）：上游报重名，或把调用还给了错的工具 | 发出前报错。openai/responses/namespace.go:30-83 | names.rs:45-68 不查重；responses.rs:69 只按组加名字去重 | 拼名后查一次重名，报清楚 | 6 | 代码确认；少见 | R31 T29 GT50 | 已做（PR #144） |
| 错18 | Codex 接严格的兼容站（例如 llama.cpp），历史里只有工具调用的那条被拒 | content 写空字符串，不写 null。openai/outbound_convert.go:274-285 | chat.rs:317-318 写 null | 改成空字符串 | 1 | 代码确认；被拒是推断 | H22 CT37 | 已做（PR #144） |
| 错19 | 智谱收到“必须用工具”：可能 400 | 一律改成 auto。zai/outbound.go:275-279 | chat.rs:411-418 原样发 | 先查文档；只改“必须用”，用户说不许用工具时不能改 | 6 | 代码确认；现状要查 | H36 | 已做（PR #144） |
| 错20 | 阿里百炼在工具参数后又多发一个 {}：参数拼坏，工具执行失败 | 前面已有参数时丢掉单独的 {}。bailian/stream_filter.go:133-153 | flow.rs:240-241 直接接在后面 | 参数已经完整时忽略多出来的 {} | 3 | 代码确认；没有百炼账号实测 | H40 CT1 | 已做（PR #144） |
| 错21 | 给 Claude 传 docx、csv 这类文件：可能 400 | 它不把这类文件发给 Claude。anthropic/outbound_convert.go:417-466 | messages.rs:245-256 不管什么类型都按 document 发 | 先实测；文本类转成文字，其余报清楚 | 5 | 代码确认；400 要实测 | M30 | 已做（PR #144） |

#### 2.1 错1 的做法：模型能力从 LiteLLM 来

**原因只有一个。** 哪个型号支持哪几档强度、能不能关思考、收不收 temperature，现在都手写在代码里。型号一更新，名单就错。AxonHub 也是手写，不学它这一点。LiteLLM 的公开价表里已经有这些，我们每天本来就在下载它。

**取哪些字段**（2026-12-28 下载核对，共 7,932 条，括号里是有这个字段的条数）

- 支持哪几档：reasoning_effort_levels（254），加上 supports_none / minimal / low / xhigh / max _reasoning_effort（226 / 333 / 61 / 489 / 380）。
- 会不会思考、默认开不开、能不能关：supports_reasoning（3020）、thinking_on_by_default（63）、thinking_always_on（195）、default_reasoning_effort（109）。
- Claude 用哪种写法：supports_adaptive_thinking（328）、supports_legacy_thinking（41）、supports_between_tools_thinking（30）。
- Gemini 写档位还是写预算：gemini_uses_thinking_level（105）。
- 收不收 temperature 这类参数：supports_sampling_params（323）。
- 能不能按 schema 回 JSON：supports_response_schema（3013）。
- 最长能写多少：max_output_tokens（4945）。

**现在写错的例子**

- GPT-6 系列支持 max，我们写成 xhigh，降了一档。
- gpt-5.1 到 5.6、gpt-6-sol、gpt-6-luna 支持关思考，我们写成 low，关不掉。
- Gemini 3.5-flash-lite、3.6 到 3.8-flash 不收 temperature，我们还在发（gemini.rs:408-412）。
- kimi-k3、glm-5.3 只有 low、high、max 三档，我们会写 medium。

**怎么传**

1. cost 下载价表时，把上面的字段和价格一起取出来，由 models() 交给主程序。
2. 主程序按官方名放进一张哈希表（和 src/names.rs 用同一个名字）。来请求时查一次，O(1)，内存随型号数增长。
3. 主程序把查到的能力放进交给转换插件的上下文（ConvertView）。插件写请求时直接读，自己不存名单。

**听谁的。** 渠道文件 channels/*.toml 写了就听它的，其次听 LiteLLM，都没有就算不知道。

**档位表没给全怎么办。** 官方 GPT、Claude、Gemini 大多没有档位列表，只有一个个“支不支持”的开关。这时用 low、medium、high 打底：low 明写不支持才去掉（例如 gpt-5.5-pro），none、minimal、xhigh、max 明写支持才加上。一个开关都没写就算不知道。只取列表会漏掉这三家。

**要的档位不支持时。** 换成最近的一档；两边一样近就取高的（AxonHub 对 GLM-5.3 也是这样：medium 变 high，xhigh 变 max，minimal 变 low）。思考关不掉就用最低档。每次改动都记进丢失报告。

**LiteLLM 没说时。** 不发强度，也不猜，记进丢失报告。DeepSeek、kimi-k2.x、glm-5.2 及更早只写了“会思考”，没有档位，由渠道文件说明。

**LiteLLM 里没有的，仍写在渠道文件里：** Kimi 固定的采样值、Grok 不收 stop、Gemini 预算的上下限、上一轮思考要不要带回去、开关和档位写在哪个字段。

**Claude 的 between_tools。** 现在写“关”时变成 low。支持它的型号（例如 claude-sonnet-5-5）应改写成 between_tools。读到它时现在当成打开思考（messages.rs:102），应当成“关”，一行。

**注意。** 写这份文档时，工作区里已有别人没提交的同类改动。只看了那份改动的代码，没有跑。它已经取了档位列表和逐档开关。和上面的做法比，还差三处：没取 supports_sampling_params、adaptive、between_tools、gemini_uses_thinking_level；被价表过滤掉的旧型号（例如 gemini-2、glm-4）没有能力数据；一样近时取低的，和 AxonHub 相反。

### 悄悄丢信息或多花钱（14 件）

| 编号 | 用户会看到的现象 | AxonHub 怎么做 | 我们现在怎么做 | 怎么改 | 大概几行 | 把握 | 附录 | 状态 |
|---|---|---|---|---|---|---|---|---|
| 丢1 | Claude Code 或 Codex 接 GPT 中转站，上游收不到缓存编号，长对话可能常按全价重读，费用变高 | 编号太长就换成哈希，不丢；Chat 上游也原样带 prompt_cache_key。shared/openai.go:39、openai/outbound_convert.go:35、48-52 | chat.rs:34-35、responses.rs:34-35 把缓存编号和用户名并成一项；responses.rs:438-439、chat.rs:454-455 超过 64 字就不写，Claude Code 的 user_id 通常更长；发给 Chat 时写成 user。Codex 登录渠道没事，会用会话头补（src/discover.rs:121-128） | 两项分开存；user_id 里本来就有会话编号，取出来用；仍太长的换哈希 | 20 | 代码确认；命中差多少没测 | R57 C12 T37 H7 M56 | 已做（PR #144） |
| 丢2 | 上下文超长、额度用完时，Codex、Claude Code 只看到一句话，认不出是哪种错，可能不会自动压缩或等一等再试 | 错误的 code、type 一路带给客户端。openai/responses/outbound_stream.go:908-940、openai/inbound.go:254-269 | 只留文字：responses.rs:745 固定 server_error，chat.rs:827-829 固定 upstream_error，messages.rs:787 固定 api_error，gemini.rs:661-663 固定 502，src/server.rs:109 的 code 固定 null | 报错时带上 code 和状态，四个写出端各自翻译 | 25 | 代码确认；客户端会不会因此压缩，没查它们的源码 | R75 R76 T9 M63 G50 GT6 H73 CT25 C16 T13 | 已做（PR #144） |
| 丢3 | 内容被审核拦下，客户端看起来像正常答完，只是空的或只有半截（智谱、Mistral、Gemini） | sensitive 当作被拦，model_length 当截断；Gemini 的 LANGUAGE 等三种也算被拦。openai/outbound_convert.go:524-535、gemini/convert.go:109-110 | chat.rs:525-532、gemini.rs:525-532 都落到正常结束 | 各加几个词 | 3 | 代码确认 | H55 H56 CT24 G45 GT33 GT48 | 已做（PR #144） |
| 丢4 | 联网模型（Perplexity、OpenRouter、Gemini）回答里的来源链接不见了，也没有任何记录 | 各家的引用统一成网址引用，再写给客户端。openai/aggregator.go:87-112、gemini/outbound_convert.go:509-587 | chat.rs:641-656、gemini.rs:505-534 不读也不记；Claude、GPT 上游的会记丢失（messages.rs:610、responses.rs:592） | 先记丢失；真正转换随第 3 节的联网搜索做 | 4 | 代码确认 | R74 T20 M6 MT17 H66 CT19 CT20 G57 G58 GT28 GT29 | 已做（PR #144） |
| 丢5 | 用户把强度或选项写错，或用了新出的值：没有提示，直接按别的意思执行 | 入口就回 400。anthropic/inbound.go:92-117 | 三处强度认不出就没了（messages.rs:84、responses.rs:40、chat.rs:46）；messages.rs:78-79 认不出的工具选择当 auto；gemini.rs:94 认不出的模式直接丢 | 都记进丢失报告 | 10 | 代码确认 | M13 M14 MT4 G27 | 已做（PR #144） |
| 丢6 | 客户端说“只许用这两个工具”，转换后限制没了，“必须用”也变成随意 | 保留模式和名单。openai/outbound_convert.go:425-433，issue #2504 | chat.rs:106-112 把它当成名叫 allowed_tools 的工具，lib.rs:191-200 再改成 auto；gemini.rs:87-91 多个名字时不限制。都记了丢失 | 读出名单，只发名单里的工具 | 20 | 代码确认 | R37 T27 H35 G28 | 已做（PR #144） |
| 丢7 | Codex Desktop 启动时塞进来的内容（交代的任务、目标），转给 Claude 或 DeepSeek 后没了 | 没有编号的工具结果改成用户消息。openai/responses/http_executor.go:71-125 | responses.rs:182 编号为空也当工具结果，pairs.rs:68-70 找不到对应调用就丢，记了丢失 | 编号为空时转成用户文字 | 6 | 代码确认；要抓一条真实请求 | R21 T33 H25 | 已做（PR #144） |
| 丢8 | 请求里格式不对的消息、system 整段消失，没有提示；历史里写坏的工具参数变成空的 | 格式不对回 400。anthropic/inbound_test.go:2025-2095 | messages.rs:56、59、66、166-169 直接跳过；messages.rs:299-303、gemini.rs:294 换成 {}。都不记 | 都记丢失 | 10 | 代码确认 | MT1 G37 G38 | 已做（PR #144） |
| 丢9 | 上游报了错，用户只看到“没给原因”或“断开了” | 认多种错误写法。anthropic/outbound_stream.go:382-437、mistral/error.go:63-161、openrouter/outbound.go:498-513 | messages.rs:556-557 只认 error.message；chat.rs:543-545 只认 error，不认 errors、detail、metadata.raw 和数组；665 不看事件名 | 两个 message_of 合成一个，多认几种 | 15 | 代码确认；智谱有样例，其余没抓到 | M62 H70 H71 H72 CT11 CT30 G66 | 已做（PR #144） |
| 丢10 | Codex 客户端把图片单独放一项（不在消息里）：模型看不到图 | 转成用户消息。openai/responses/inbound.go:642-663 | responses.rs:229-231 当不认识的项丢掉，记丢失 | read_item 加两个分支 | 8 | 代码确认；没见官方客户端这么发 | R23 | 已做（PR #144） |
| 丢11 | Claude Code 的计费标记写成一整段文字时没剥掉，每次都变，别家的缓存全部失效 | 字符串和大小写不同的也剥。anthropic/claudecode/outbound_test.go:289-311 | messages.rs:42 字符串 system 不检查；49 只认全小写 | 两处用同一个判断 | 3 | 代码确认；没见 Claude Code 这么发 | MT2 | 已做（PR #144） |
| 丢12 | 中转站把一个思考签名分几段发：下一轮推理接不上 | 攒齐再写。anthropic/inbound_stream.go:745-752 | messages.rs:606 每来一段就封口，后面的变成新的一块 | 攒到这一块结束再封 | 10 | 代码确认；官方只发一次，中转没抓到 | M44 MT5 T15 | 已做（PR #144） |
| 丢13 | Codex 转给 Claude 或 DeepSeek 时，OpenAI 的私有头 x-openai-… 也发过去了 | 非官方后端时删掉。openai/codex/outbound.go:230-236 | src/outgoing.rs:26-27 的名单有 openai-，没有 x-openai- | 名单加一项 | 1 | 代码确认 | C20 R89 T41 | 已做（#145） |
| 丢14 | 走 WebSocket 时正文被拆开重写：很大的整数会变，字段顺序也变，退回 HTTP 后缓存可能对不上 | 保留数字原文。openai/responses/websocket_executor.go:1182-1200 | src/ws.rs:103-110 整个解析再写回，Cargo.toml:80 没开保留顺序和精度 | 照 src/discover.rs:93-130 的做法，只动顶层字段 | 6 | 代码确认；影响没测 | C8 | 已做（47ec58e） |

### 缺的功能（8 件）

| 编号 | 用户会看到的现象 | AxonHub 怎么做 | 我们现在怎么做 | 怎么改 | 大概几行 | 把握 | 附录 | 状态 |
|---|---|---|---|---|---|---|---|---|
| 缺1 | Chat 客户端发录音或视频，模型说没看到 | 转成 Gemini 的内嵌数据或文件链接。gemini/outbound_convert_test.go 的音频、视频用例 | chat.rs:232-235 丢掉并记丢失；反过来，内嵌的音频写成普通文件（chat.rs:243-249） | 媒体带上类型，Chat 和 Gemini 两边读写。编码客户端很少用，排后 | 30 | 代码确认 | GT1 G21 H30 | 已做（PR #144） |
| 缺2 | 要求工具参数严格符合格式，转给 Gemini 后没有保证 | 用 Gemini 的 VALIDATED 模式。gemini/outbound_convert.go:219-253 | gemini.rs:378-380 记丢失 | 有严格工具且没强制时写 VALIDATED | 6 | 代码确认 | G26 GT26 | 已做（PR #144） |
| 缺3 | 客户端说不要显示思考内容，还是会收到 | 保留 includeThoughts 和 display。gemini/inbound_convert.go:328-356、anthropic/inbound_convert.go:378-380 | gemini.rs:50 跳过，不记；messages.rs:94-104 不看 display，389-391 固定写 summarized | 记住这个选择，写给对应上游 | 12 | 代码确认 | G8 MT3 | 已做（PR #144） |
| 缺4 | Chat 客户端设了 seed 或惩罚项，换到 Gemini 不生效 | 原样带。gemini/outbound_convert.go:50-63 | ir.rs:14-35 没有这三项，记丢失 | 中间表示加三项 | 20 | 代码确认 | G9 | 已做（PR #144） |
| 缺5 | 选了高清或低清读图，转换后都按默认清晰度 | 保留 detail。openai/outbound_convert.go:345 | chat.rs:220、responses.rs:254-266 记丢失 | 媒体加一个字段 | 12 | 代码确认 | R25 H29 | 已做（PR #144） |
| 缺6 | 会画图的 Gemini 经转换后，客户端拿不到图 | 转成图片内容。gemini/outbound_convert.go:675-696 | gemini.rs:496-499 记丢失；OpenRouter 的 images（chat.rs:641-656）连记都不记 | 先补记录；真正转图等有人要 | 2（只记录） | 代码确认 | G59 GT38 H68 MT18 | 做了一部分（PR #144：Chat、Responses、Gemini 客户端收得到图；Messages 客户端只记丢失，另开分支做） |
| 缺7 | Chat 客户端用 Google 的 extra_body 写法设思考预算，不生效 | 读出来，优先于 reasoning_effort。gemini/thinking_outbound_test.go | chat.rs:85 记丢失 | chat.rs 读这一处 | 20 | 代码确认；有多少客户端这么写没查 | GT3 G64 | 已做（PR #144） |
| 缺8 | Codex 长对话走 WebSocket，每轮都重传整段历史；停 5 分钟再问就重连 | 同一条连接只发新增的部分，历史对不上就发全量；空闲 50 分钟才关。openai/responses/websocket_retention.go:36-113、websocket_executor.go:43-50 | src/ws.rs:103-110 每轮发全量，33-34 空闲 5 分钟就关 | 先实测缓存命中有没有差别。可以先只改空闲时间 | 1 起 | 代码确认；收益没测 | C1 C2 T48 R91 | 已做（PR #150，假上游实测通过） |

### 顺手的小修（10 件）

| 编号 | 用户会看到的现象 | AxonHub 怎么做 | 我们现在怎么做 | 怎么改 | 大概几行 | 把握 | 附录 | 状态 |
|---|---|---|---|---|---|---|---|---|
| 小1 | Codex 接别家时看不到“写了多少缓存”，Chat 客户端也看不到 | 回写缓存写入量。openai/responses/usage.go、openai/usage.go:15 | responses.rs:762、chat.rs:520 只写缓存读取量 | 各加一行 | 2 | 代码确认 | R66 H60 | 已做（PR #144） |
| 小2 | SGLang 上的模型，思考用量显示 0 | 也读顶层的 reasoning_tokens。openai/usage.go:94-97 | chat.rs:511 只读嵌套的 | 加一个来源 | 1 | 代码确认 | H59 | 已做（PR #144） |
| 小3 | 缓存标记超过 4 个时，去掉的不是最没用的那个 | 结构上的标记先去工具的，再去 system 的。anthropic/ensure_cache_control.go:262-277 | cache_marks.rs:60-66 先去 system，再去工具。Claude 的缓存次序是工具在最前，靠前的工具标记最没用 | 对调两步 | 2 | 代码确认 | M49 | 已做（PR #144） |
| 小4 | 开了“空回复重试”时，被审核拦下的请求会换号再发一次，白花钱 | 被拦算有结果，不重试。llm/pipeline/empty_response.go:31-167 | src/tap.rs:366-374、381-383 只看有没有内容；src/proxy.rs:932，默认关 | 这几个停止原因按有结果算 | 4 | 代码确认；默认不受影响 | G74 GT42 GT47 | 已做（#145） |
| 小5 | Codex 非流式时，几项输出的次序可能乱 | 按序号排。openai/responses/aggregator.go:816-835 | src/compact.rs:52-56 按到达次序拼 | 按 output_index 排 | 6 | 代码确认；少见 | C17 | 已做（#145） |
| 小6 | 只看参数结束事件的客户端拿不到工具名 | 结束事件带 name 和 call_id。openai/responses/inbound_stream.go:1190-1198 | responses.rs:884-886 只写参数 | 加两项 | 2 | 代码确认；没见客户端报错 | C15 | 已做（PR #144） |
| 小7 | 同一会话换了 OpenAI 组织，用量可能记到旧组织上 | 组织头参与认连接。openai/responses/websocket_executor_test.go:766-806 | src/proxy.rs:712 的名单没有 openai-organization、openai-project | 名单加两项 | 1 | 代码确认；少见 | T49 | 已做（#145） |
| 小8 | 失败的请求没有带回用量 | 先记用量再报错。openai/responses/outbound_stream.go:766-780 | responses.rs:570-573 不读 usage | 加一行 | 3 | 代码确认；账本从上游事件另读 | R68 | 已做（PR #144） |
| 小9 | 推理密文只在开头给、结尾没给时丢失（个别中转） | 结尾没有就用开头的。openai/responses/outbound_stream.go:315-324 | responses.rs:500 只读结尾的 | 记住开头的值 | 5 | 代码确认；没抓到实例 | R53 | 已做（PR #144） |
| 小10 | Gemini 一次回了几个候选，只用第一个，没有记录 | 每个都输出。gemini/outbound_stream_test.go 的 PreservesMultipartThoughts | gemini.rs:518 只取第一个 | 记一条丢失 | 1 | 代码确认；正常不会发生 | GT7 | 已做（PR #144） |

### 这次核对新发现的（53 件之外）

| 编号 | 用户会看到的现象 | 怎么做 | 状态 | 附录 |
|---|---|---|---|---|
| 新1 | Codex 账号走 HTTP 时带着 previous_response_id，上游可能 400 | 回 400 previous_response_not_found，让客户端重发全量。和 AxonHub 不同（它直接删）：删掉后客户端只发了新增内容，上游看不到历史，会答非所问还照扣钱 | 没做 | 已做（#145） |
| 新2 | 非流式拿到空回复或丢半截正文 | 没有 done 项时用 delta 拼，和小5 一起改 | 没做 | 已做（#145） |
| 新3 | 复用的 WebSocket 连接发送出错时可能扣两次 | 只在确认没写出时换连接重发 | 没做 | 已做（#145） |
| 新4 | 几 MB 的请求走 WebSocket 一帧发完，慢网络可能断 | 按 1 MiB 分片 | 没做 | 已做（#147） |
| 新5 | 转到 DeepSeek 的 messages 接口可能 400 | 给历史助手消息补空 thinking 块 | 没做 | M48 |
| 新6 | 正文没收完就判断流式，长对话拿不到回复 | 先收完再判断 | 已做（#142） | - |
| 新7 | 正文没收完就选路，服务层级等还读不到 | 收完整个正文再选路 | 正在做（分支 fix/forward-gaps，还没有提交） | 已做（#145） |
| 新8 | 两个推理项交错时签名可能配错 | 按项缓冲；先录一段真实流确认会不会交错 | 没做 | 已做（PR #144） |

## 三、六件待定的决定

| 编号 | 问题 | 现在怎样，AxonHub 怎样 | 建议和理由 | 附录 | 决定 | 状态 |
|---|---|---|---|---|---|---|
| 定1 | 非 Messages 客户端转到 Claude 时自动缓存历史 | AxonHub 在没有断点时加顶层 cache_control（anthropic/outbound.go:209-215） | cache_marks 和 auto_cache 默认开，二者都开、带工具或已有回复且历史和顶层没标记时才补，最多 4 个断点。只写未命中可能增加费用 | M2 M50 M52 | convert_open 用 BYTES 的 n=1 报告本次自动添加。仅明确拒绝自动顶层字段时 R48 去掉重试一次，与 R41/R47 的一次正文修复共用总次数上限 | #151 |
| 定2 | 归属头：x-title、http-referer、x-zcode-*、x-os-* 要不要在发给 Codex 登录后端前删掉？ | 现在原样透传（src/outgoing.rs:77-99）。AxonHub 会删，理由是这些头只说明用的是哪个第三方客户端（openai/codex/headers.go:60-107，issue #2635） | **先不删，守住“原样透传”。** 混用已实测都是 200，没有功能坏；删掉唯一的作用是让上游看不出客户端 | R88 T42 | 不做：删了没有功能上的好处，还破坏原样透传 | 不做 |
| 定3 | 联网搜索跨协议转换：整组做不做？ | 现在默认去掉搜索工具继续，记进丢失报告（plugin.toml:124-127），模型不会上网。AxonHub 把搜索工具、结果、来源链接、历史在三家之间互转。要一起做的有：工具声明、强制搜索、搜索结果两种写法、引用、历史里的旧搜索 | **做，单独开分支，先做 Claude Code 接 GPT 这一对，再做 Gemini。** 这是用户最容易察觉的缺口；约 300 行，和小修混在一起不好验收 | R71 R72 R73 C13 C14 T23 T24 T25 T26 M4 M5 M7 M8 M66 MT13 MT14 MT15 G31 | 做，单独开分支 | 已做（feat/web-search） |
| 定4 | 一个会话里的多个子代理要不要各用一个缓存编号？ | AxonHub 用“会话编号 + 开头几句话的哈希”，子代理互不挤占（openai/responses/cache_anchor.go:15-94）。我们同会话共用一个 | **先不做。** 先把 B1 修好，再用真实账单看命中率 | H8 | 不做：先看真实账单的命中率 | 不做 |
| 定5 | 思考预算和强度怎么互换？ | AxonHub anthropic/thinking.go 与 shared/gemini_thinking.go | 0 关闭，正预算按 ≤5000、≤15000、≤30000、更大转 low、medium、high、xhigh。反向 Claude 手动预算用 5000、15000、30000，Gemini 用 1024、8192、24576，更高档受上限约束 | M9 G5 GT5 | 价表优先，Claude 4.6 起默认 adaptive 加 output_config.effort，不发 budget_tokens | #154 |
| 定6 | 要不要加 /v1/completions（代码补全）和 /alpha/search 两个入口？ | 现在不认这两个地址（src/server.rs:135-155） | **不加。** 没找到哪个常用客户端在用，等有人要 | CT27 CT40 R90 | 不做：没找到常用客户端在用 | 不做 |

## 四、不做的

| 什么 | 为什么不做 | 附录 |
|---|---|---|
| 冒充官方客户端 | AxonHub 会补出官方客户端的 User-Agent、来源名、版本号、安装编号、固定系统提示词、计费标记，还会给思考块配随机签名；Antigravity、Grok 命令行、Cline 渠道也一样（openai/codex/outbound.go:306-396、headers.go:122-139、models.go:44-52）。#191 已获准只对官方 Claude、Codex 登录账号的生成请求补客户端特征（见 docs/plans/191-client-adaptation.md），默认关；其它渠道、伪造思考签名和 guardian 头仍不做。 | R87 T43 M46 M67 MT28 H83 CT15 CT38 G68 G69 G70 G71 G73 GT12 GT45 |
| 客户端没给会话号或请求号时，编一个 | 规则是会话只认下游带来的头，不补造（#191 官方登录账号的客户端特征适配除外，见 docs/plans/191-client-adaptation.md）。 | H82 CT17 CT35 R86 |
| Codex 后端删长度上限、补空 instructions、改默认值 | 实测后端收长度上限，也不要求 instructions。 | R1 R3 R5 T39 T40 |
| 我们没有的渠道的专门处理 | LongCat、Copilot、Cline、OpenCode、NanoGPT、Bedrock、Vertex 现在都没有，等加渠道时再做。Mistral 的字段清理、思考块写回和错误形状本分支已做（只读过代码，没打真实上游）。 | H24 H45 H51 CT10 CT14 CT16 CT31 CT34 M53 MT29 G39 G62 GT40 C19 |
| 用上一条回复的编号续聊、用文件编号引用文件 | 我们不存对话，编号换了账号也无效。 | R12 R13 R24 H28 R78 |
| 系统消息、同角色消息、工具编号、工具结果的另一种排法 | 结果等价，我们的写法没有出错的例子。 | R7 M22 M23 H19 G17 R20 M20 M28 M39 G32 G35 GT16 GT20 CT2 T6 |
| 签名、思考文字和交错分片的另一种排法 | 我们按来源标记签名，按顺序发，客户端能用。 | R81 T14 M45 H39 H78 GT4 GT24 G43 H50 M41 |
| 极少有人用的输出：费用字段、音频输出、logprobs、拒答单列、分模态用量、缓存写入分时长 | 编码客户端不读这些。 | R70 M57 H69 CT22 CT23 H67 H76 G11 G56 R82 R83 R69 M35 CT9 |
| 强度、预算和长度的另一种默认 | 我们尊重客户端给的值，或按型号判断得更细。 | R48 R49 M10 M15 MT24 H9 CT7 |
| WebSocket 压缩、发大包分片、断后重放 | 压缩要多一个依赖；已经发出的请求重放会重复扣费。 | C6 T45 T50 T52 |
| 给严格模式的工具硬加“不许多余参数” | 会改变客户端工具的意思。 | C11 |
| 断流时猜着补一个正常结束 | 宁可报错，不能让人以为答完了。 | H62 MT7 MT11 |

## 五、我们比它好的

- 协议相同时原样转发，不拆开重写。
- 思考签名按来源标记，不猜，也不编假的。
- 缺了的工具结果会补上，没有对应调用的结果会去掉。
- 上游断流会报错，不会当成正常答完。
- 转换时丢了什么会写进丢失报告。
- 太长的工具名用哈希缩短，回来时能还原。
- Codex 的自定义工具能双向转换。
- Gemini 的拦截原因和坏的工具调用会报给客户端。
- 正文里的 &lt;think> 会拆成思考。
- Codex 的压缩请求能转给别家上游。

附录里差距写着“我们更好”的是逐条依据。

## 六、还缺的证据

- 错8：官方 Claude 签名无效的报错原文。
- C4：客户端认不认事件流里的 previous_response_not_found。
- C7：假上游收大包实测。
- MT6：官方上游两个推理项会不会交错，要录一段真实流。
- MT27：空密钥渠道能不能建。
- T41：中转认不认 Lite 头。
- H46：各家文档要的历史推理字段名。
- GT10：单事件超过 16 MiB 时的行为。
- 非流式：仓库里没有录下来的 Codex 流，官方后端是否一定发 output_item.done 没有依据。
- response.cancelled 从没在真实上游见过。智谱、百炼、MiMo、Kimi、Grok 没有实测。
- LiteLLM 写的能力没有逐个型号和官方文档比。

## 七、附录：全部细节

“归到”一列指向第二到第四节、第六节；写“已有”的是我们已经做到或更好的。“笔记里的建议”是调研时的初步看法，和前几节不同时，以前几节为准。

### Responses

**行为（93 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| R1 | 不做 | Messages/Chat→Codex 上游,请求:长度上限 | openai/codex/outbound.go 清掉 MaxTokens 和 MaxCompletionTokens;透传正文里带这类字段时不许透传(73-77,180-191) | Codex 后端拒收长度字段;TestCodexOutbound_RejectsPassThroughBodyWithTokenLimitFields | 后端接受 max_output_tokens（2026-12-28 实测），不用删 | 一样 | 按代码,Claude Code(每次带 max_tokens)走 Codex 登录账号时 max_output_tokens 会原样发上游,很可能 400。没有实测 | 不做，实测后端接受 |
| R2 | 已有 | 任意→Codex,请求:stream/store | 强制 stream=true、store=false(compact 除外)(openai/codex/outbound.go) | 后端硬要求 | channels/codex.toml forced.set;compact.rs:19 | 一样 | - | 不做 |
| R3 | 不做 | 任意→Codex,请求:include/summary/parallel 默认值 | include 没给就补 reasoning.encrypted_content;summary 补 auto;parallel 一律 true | TestCodexOutbound_AppliesReasoningDefaultsWhenMissing | codex.toml forced.default:只在客户端没给时补 | 做法不同(我们尊重客户端的 false) | - | 不做 |
| R4 | 已有 | 任意→Codex,请求:删 user、metadata | openai/codex/outbound.go 置空 | 后端对 user 回 400;TransformRequestStripsUserField | codex.toml drop | 一样 | - | 不做 |
| R5 | 不做 | 任意→Codex,请求:instructions 缺省 | 只从 system 消息拼,不注入 CLI 提示词 | TestCodexOutbound_DoesNotInjectCLIInstructions | 实测 instructions 可以没有 | 一样 | 后端是否要求必带:没查到 | 待定:实测一次无 system 的请求 |
| R6 | 已有 | Chat/Messages→Responses,请求:单条纯文本 | 单条消息时可写成字符串 input;Codex 强制数组(ForcesArrayInputs) | ForcesArrayInputsForSingleMessage | responses.rs:364 总是数组 | 我们更好(少一个分支) | - | 不做 |
| R7 | #154 | system/developer | AxonHub 在 Responses 把 system 提到 instructions，保留 developer。Chat 可合并 system，Messages 和 Gemini 收到顶层 | lib.rs fit_input 保持中途顺序 | 两种 OpenAI 格式保留身份，Claude 按型号和位置写 system | 无法表示时就地降级并记损失，避免改变之前轮次的指令 | #154 |
| R8 | 错2 | Chat→Responses:json_object 但 input 里没有 "json" | 前面补一条 developer 提醒,且固定放第一条;assistant 里的 json 不算(outbound_convert.go:161-251) | #3004、#3005:上游拒收;提醒位置变了会破坏前缀复用 | 没有任何补提醒的代码（responses.rs:361-364 只写 instructions） | 缺 | assistant 历史里出现 json 时不补,上游可能仍拒;同一对话各轮决定会变,前缀缓存失效 | 做:responses.rs 只看非 assistant 文本,约 3 行 |
| R9 | 已有 | 任意→Responses:response_format/verbosity | text.format 带 name/schema/strict/description;text.verbosity | TestConvertToTextOptions | responses.rs:45-55,440-452;chat.rs:89、359(缺 name 补 output) | 一样 | - | 不做 |
| R10 | 已有 | Responses→其它:metadata、include、max_tool_calls、truncation、prompt_cache_retention | 记在元数据里,回到 Responses 上游时还原 | TestConvertToLLMRequest_TransformerMetadata | 同协议直通(lib.rs:251);跨协议记丢失 responses.rs:25、71 | 我们更好(直通不重写) | - | 不做 |
| R11 | 已有 | Responses→Responses:不认识的顶层字段(client_metadata、context_management、prompt 等) | 按白名单把原始 JSON 补回(request_extensions.go:10-24,339) | PreservesOfficialRawTopLevelFields | 同协议只做签名清洗,原文保留(lib.rs:251-256) | 我们更好 | - | 不做 |
| R12 | 不做 | Responses→其它:previous_response_id/conversation/prompt | 保留 previous_response_id 并按会话续接;换上游时无法续接则报恢复错误 | continuation_lease_test.go | responses.rs:20-23 直接报错 | 做法不同(我们不存对话) | 依赖服务端存历史的客户端不能跨协议 | 不做:违反不存对话 |
| R13 | 不做 | 客户端带 stream_id | 返回 400 Unsupported parameter | inbound.go:65;RejectsHTTPStreamIDWithParam | 没有专门处理;直通交给上游 | 缺(无害) | 上游自己会报错 | 不做 |
| R14 | 已有 | Responses→Chat/Messages:连续的 function_call | 合成一条 assistant 消息(inbound.go:423-451) | GroupsConsecutiveToolCalls | responses.rs:235 push 按角色合并 | 一样 | - | 不做 |
| R15 | 已有 | Responses→Chat/Messages:调用和结果之间插了别的消息 | 结果提到紧跟调用之后(inbound.go:471-512) | KeepsToolOutputAdjacentAcrossAnInterveningMessage;Chat 上游要求相邻 | pairs.rs:11-85 按编号重排 | 我们更好(还补缺失结果、去孤儿) | - | 不做 |
| R16 | 已有 | Responses 历史:reasoning 后面跟调用或正文 | 并进同一条 assistant(inbound.go:517-616) | TestConvertReasoningWithFollowing | responses.rs:206-221 加 push 合并 | 一样 | - | 不做 |
| R17 | 已有 | 多段 reasoning 各带密文 | 每个 item 单独保留 id、摘要、密文 | PreservesMultipleReasoningSignaturesBeforeToolCall | 每个 item 一个 Part::Thinking(responses.rs:220) | 一样 | - | 不做 |
| R18 | 不做 | 空内容:响应没有任何输出项 | 补一个空文本 message(inbound.go:1242-1262) | 客户端要求 output 非空 | responses.rs 的 output 可为空数组 | 做法不同 | 取 output[0] 的客户端会出错 | 不做 |
| R19 | 已有 | 空内容:工具结果为空 | output 写空字符串(outbound_convert.go:503) | 缺 output 上游拒收 | responses.rs:342 写 result.text()(空串) | 一样 | - | 不做 |
| R20 | 不做 | function_call_output 缺 output | 请求报错(inbound.go:704) | - | responses.rs:172-180 当空结果继续 | 做法不同(我们宽松) | - | 不做 |
| R21 | 丢7 | Codex Desktop 启动类输出没有 call_id(create_thread、goal 等) | 降级成 user 消息(http_executor.go:71-125) | HTTP 端点拒收缺 call_id;DowngradesCodexBootstrapNames | responses.rs:182 call_id 退到 id 或空串,当工具结果;pairs.rs 把配不上的当孤儿丢掉;同协议直通原样发 | 缺 | 跨协议时这段上下文丢失;走 HTTP 直通到上游可能 400。没实测 | 待定:responses.rs/core,约 30 行 |
| R22 | 已有 | Responses 流:refusal | refusal delta 在出站流里没有单列处理 | - | responses.rs:488、557:refusal 当正文 | 我们更好 | - | 不做 |
| R23 | 丢10 | input 里单独的 input_image / input_file 项(不在 message 里) | 转成 user 消息(inbound.go:642-663) | PreservesInputFiles | responses.rs:229-231 按未知项记丢失 | 缺 | 客户端这样发时图片整个丢失 | 做:responses.rs read_item,约 8 行 |
| R24 | 不做 | Responses→其它:input_image/input_file 只给 file_id | 保留 FileID,回 Responses 上游时带上(inbound.go:864-887) | PreservesInputFiles | responses.rs:254-260 只认 image_url/file_data/file_url,否则记丢失 | 缺(跨协议本来也用不了别家 file_id) | 无实际影响 | 不做 |
| R25 | 缺5 | 图片 detail | 保留 detail;工具结果里缺省补 auto(outbound_convert.go:489-498) | custom_tool_call_output 要求 detail;CustomOutputImageCarriesDetail | responses.rs:270-275 不写 detail;ir::Media 没这个字段 | 缺 | 高清/低清选择丢失;自定义输出我们转成 function_call_output,不受必填限制 | 待定:ir.rs 加字段,约 15 行 |
| R26 | 已有 | PDF 没有文件名 | 补 document.pdf(outbound_convert.go:309) | 上游要求 filename | responses.rs:278 messages::file_name | 一样 | - | 不做 |
| R27 | 已有 | 工具结果带图片 | 写成内容数组(outbound_convert.go:482-500) | 不处理会变成空的成功结果 | responses.rs:339-340 | 一样 | - | 不做 |
| R28 | 已有 | Claude→Responses:strict 缺省 | 补 strict=false(outbound.go:259-263) | 省略时上游按严格模式改 schema;tool_strict_test.go | responses.rs:378 总是写 strict | 一样 | - | 不做 |
| R29 | 错4 | 任意→Responses:JSON Schema 清洗 | Responses 出站原样写 parameters | 未见清洗 | 见 C10 | 缺 | - | 不做 |
| R30 | 已有 | Responses namespace 工具→其它 | 拼成 ns__name,记映射,回程拆开;重名报错(namespace.go:30-83) | namespace_validation_test.go | names.rs:24-83 拼接、超长哈希截断、回程还原 | 我们更好(有长度限制) | - | 不做 |
| R31 | 错17 | 拼接后两个工具撞名 | 报 400 | NamespaceValidation_NameConflicts | responses.rs:68 只按(组,名)去重,names.rs 不查拼接后撞名 | 缺(少见) | 上游报重名,或调用还原到错的组 | 待定:names.rs,约 8 行 |
| R32 | 已有 | namespace 组内的自定义工具 | 只收 function,其余跳过(inbound.go:969-991) | - | responses.rs:77-81 组内走同一个 read_tool | 我们更好 | - | 不做 |
| R33 | 已有 | Responses→其它:custom 自由文本工具 | 同协议原样;跨协议由各出站自行处理或过滤 | shared/messages_test.go FilterOutResponseCustomToolMessages | custom_tools.rs:188-275 换成 input 函数,流式解码再变回 | 我们更好 | - | 不做 |
| R34 | 已有 | local_shell/shell/apply_patch/tool_search | 入站跳过不认识的工具类型(inbound.go:992) | - | custom_tools.rs:28-156 换函数再变回 | 我们更好 | - | 不做 |
| R35 | 已有 | additional_tools 项(Responses Lite) | 原样插回原位置,供 Responses 上游 | additional_tools_roundtrip_test.go | responses.rs:201-205 并进 tools;同协议直通 | 我们更好(直通) | - | 不做 |
| R36 | 已有 | tool_search_output 搜到的工具 | 未见专门处理 | - | responses.rs:187-199 | 我们更好 | - | 不做 |
| R37 | 丢6 | tool_choice:allowed_tools 带 tools 清单 | 保留原始对象回放(request_extensions.go:233-243) | allowed_tools_test.go | chat.rs:99-113:对象取 name,否则取 type,得到 Choice::Tool("allowed_tools");lib.rs:191-200 因没有同名工具改成 auto 并记丢失。同协议直通不受影响 | 缺 | 跨协议时"只许这几个工具"失效,模型可能调别的 | 待定:chat.rs/ir.rs 过滤工具表,约 20 行 |
| R38 | 已有 | tool_choice 指向的工具被丢掉/没有工具 | 没有 tools 时删 tool_choice(outbound 349-354) | 上游拒收 | responses.rs:365 整段在 tools 非空内;lib.rs:191 | 一样 | - | 不做 |
| R39 | 已有 | parallel_tool_calls 且无工具 | 删掉(outbound.go:330-334);Lite 强制 false | 有的上游拒收 | responses.rs:390 只在有工具时写 | 一样 | Codex forced.default 无工具时也补 true:是否被拒没实测 | 不做 |
| R40 | 已有 | 工具调用编号 | call_id 原样 | - | responses.rs:158、182;pairs.rs 补空号;flow Ids.or_new | 一样 | - | 不做 |
| R41 | 已有 | function_call 的 arguments 是对象不是字符串 | 接受(model_test AcceptsObjectArguments) | 有客户端这么发 | responses.rs:151-155 接受 | 一样 | - | 不做 |
| R42 | 错14 | 上游流:参数只在 done 事件里给 | 补发缺的后缀;增量与最终值不一致就报错;JSON 等价不重发(outbound_stream.go:436-514) | EmitsArgumentsProvidedOnlyInDone;RejectsDistinctLargeJSONNumbers | responses.rs:503 只有完全没增量时用 item.arguments;有部分增量时忽略最终值,arguments.done 忽略 | 缺(部分增量场景) | 个别中转丢尾部增量时客户端拿到残缺参数,且我们不报错 | 待定:responses.rs Upstream 记已发长度,约 20 行 |
| R43 | 错14 | 上游流:工具名迟到(added 里没名字) | 压住 added,名字到了再发并回放参数(inbound_stream.go:828-835);#2648 不重复发 id/name | DefersFunctionCallUntilLateIdentityArrives | responses.rs:515 added 时用空名开块 | 缺(少见兼容站) | 客户端收到空名调用,无法执行 | 待定:responses.rs/flow.rs,约 25 行 |
| R44 | 已有 | 上游流:自定义工具 input 只在最终事件 | 补发(reconcile) | PreservesCustomToolInputProvidedOnlyInFinalEvents | 我们对上游只发 function,不会收到 | 一样(不适用) | - | 不做 |
| R45 | 错5 | 工具参数残缺(被截断) | 非正常结束状态优先于 tool_calls,避免客户端执行残缺参数(outbound.go:459-484) | 注释同处 | 见 T1 | 缺 | - | 不做 |
| R46 | 错1 | 推理强度换算 | effort 原样传;effort 与 max_tokens 同给时只留 effort(outbound_convert.go:720-751) | 注释:只能给一个 | ir.rs:163-186 解析 7 档,max→xhigh;responses.rs:403-418 | 做法不同 | 不认识的新档位在跨协议时整个丢掉(effort=None),且不记丢失 | 待定:responses.rs:40 解析失败记丢失,约 3 行 |
| R47 | 错1 | reasoning.effort=none→Responses 上游 | 原样发 none | - | responses.rs:406-408 改成 low 并记丢失 | 做法不同 | 支持 none 的型号被迫推理,多花钱 | 待定:按型号决定,models.rs |
| R48 | 不做 | 只给推理预算(无 effort)→Responses | 写 reasoning.max_tokens | 同上 | responses.rs:403 用 effort() 从预算换算 | 做法不同(max_tokens 非官方字段) | - | 不做 |
| R49 | 不做 | reasoning.summary/generate_summary/context | 保留并回放(inbound.go:245-259;ReasoningContext) | - | responses.rs:41 summary 跳过,写出固定 auto(431);context 记丢失 | 做法不同 | 跨协议时无所谓;同协议直通不受影响 | 不做 |
| R50 | 已有 | 客户端没给推理但要密文(include) | 按客户端 include;Codex 总补 | - | responses.rs:415 只在有 effort 时加;Codex 渠道由 forced.default 补 | 一样 | - | 不做 |
| R51 | 已有 | 上游没给摘要,推理在 content/reasoning_content | summary 空时读 content.reasoning_text(outbound_convert.go:940-968) | 有的兼容站 | responses.rs:493 summary 和 content 都读;567 reasoning_text.delta | 一样 | - | 不做 |
| R52 | 已有 | 多段摘要 | 同一 item 内拼接 | - | responses.rs:542-546 段间加空行 | 我们更好 | - | 不做 |
| R53 | 小9 | 加密推理:added 是临时值,done 是最终值 | 只用 done 的,缺了才用 added 的(outbound_stream.go:315-324,653-664) | UsesFinalEncryptedContentPerReasoningItem | responses.rs:500 只读 done 的;没有回退到 added | 做法不同 | 某中转只在 added 给密文时会丢 | 待定:约 5 行 |
| R54 | 已有 | 别家签名混进 Responses 历史 | 按格式猜厂商,只回放 OpenAI 的(shared/openai.go:21-31) | shared/openai_test.go | signature.rs 按厂商前缀;responses.rs:309 只放自家 | 一样 | - | 不做 |
| R55 | 已有 | 上游拒绝旧密文(换账号) | 未在本范围查到 | - | rules.rs:122 去掉密文重试(proxy.rs:1318) | 我们更好 | - | 不做 |
| R56 | 已有 | 没有密文的 reasoning 回放给 Responses 上游 | 丢弃 | TestBuildReasoningItems_OmitsEmptyEncryptedContent | responses.rs:322 记丢失 | 一样 | - | 不做 |
| R57 | 丢1 | Claude→Responses:缓存键 | 没给键时用 会话ID+对话锚点(开头 system 和首条用户消息的哈希),超 64 用 SHA256 截 32(outbound.go:316-326;cache_anchor.go;shared/openai.go:39) | 同一会话多个子代理互相挤掉缓存;PromptCacheKeyScopedPerConversation | Codex 渠道会从会话头补上键（src/discover.rs:121-128）；别的 Responses 渠道会丢 | 缺 | 缓存命中变低、多花钱(命中率影响没测) | 做:超长改为哈希,约 5 行;不从会话补造头。锚点方案待定 |
| R58 | 已有 | 客户端显式给空缓存键 | 保留空串,不兜底 | PreservesExplicitEmptyPromptCacheKey | 有键就原样用 | 一样 | - | 不做 |
| R59 | 已有 | cache_control 断点→Responses | 丢弃 | Responses 无此字段 | cache_marks.rs:clear | 一样 | - | 不做 |
| R60 | 错5 | 上游 response.completed 但 status=failed/cancelled | 按 status 映射成 error/cancelled(outbound_stream.go:721-751;outbound.go:463-479) | 有兼容站这样报;MapsCompletedStatusToFinishReason | responses.rs:458-463 stop_of 只看 incomplete_details,当正常结束 | 缺 | 上游失败被当成功,客户端拿到半截答案(吞错误) | 做:stop_of 读 status,约 8 行 |
| R61 | 错5 | status=incomplete 但没有 reason | 当长度截断(length) | 同上 | responses.rs:462 当正常结束 | 缺 | 截断当完成,客户端不续写 | 做:同上一处 |
| R62 | 错7 | response.cancelled 事件 | 映射为 cancelled 终态(outbound_stream.go:810-823) | ResponseCancelledCompletes | responses.rs:592 当未知事件记丢失 | 缺 | 收不到终态,只能按断流处理(结果仍是报错,原因不清) | 做:responses.rs 加分支,约 4 行 |
| R63 | 已有 | content_filter | incomplete/content_filter ↔ content_filter | - | responses.rs:461、771 | 一样 | - | 不做 |
| R64 | 已有 | 结束后传输层又出错 | 终态优先,不发第二个结局 | SemanticTerminalWinsOverLateSourceError | flow.rs finished 标志 | 一样 | - | 不做 |
| R65 | 已有 | 上游没有终态就断流 / 只有 [DONE] | 视为不完整并报错 | ProviderDoneRequiresSemanticTerminal | 没终态按断流（proxy.rs、relay.rs）；非流式会换路重发一次 | 流式一样 | 非流式可能扣两次 | 不做，重发是现有设置 |
| R66 | 小1 | 用量:缓存读、缓存写、推理 | input_tokens_details.cached_tokens/cache_write_tokens、output reasoning;回写时带 cache_write(usage.go) | usage_test.go CacheWriteTokens | responses.rs:447-455 读全;778-785 回写缺 cache_write_tokens | 缺（回写缓存写入量，1 行） | 缺 | 做:加 1 行 |
| R67 | 已有 | 用量含缓存口径(Messages↔Responses) | input 含缓存 | - | messages.rs:519、529 加减缓存 | 一样 | - | 不做 |
| R68 | 小8 | 失败的终态也带用量 | failed/incomplete 先记用量再报错 | ResponseFailedUsageBeforeError | responses.rs:570-573 failed 不读 usage | 缺 | 客户端看不到失败请求的用量；账本从上游事件另读 | 做:约 4 行 |
| R69 | 不做 | 每个分片都塞零用量的上游 | 只有真实数字才收尾(inbound_stream.go:340-353) | #2615 ModelScope | usage.merge 取最大值(ir.rs:370);收尾时机由上游结束决定 | 做法不同 | 不受影响 | 不做 |
| R70 | 不做 | 响应 cost 字段 | 透传 usage.cost | IncludesCost | 没有 | 缺 | 无(网关自己算价) | 不做 |
| R71 | 定3 | Claude/Chat→Responses:web_search | 转成 web_search,带 allowed_domains、user_location,去掉 Anthropic 专有项(outbound_convert.go:537-567) | web_search_version_test.go | responses.rs:96-101 及 messages.rs:按设置报错或丢弃(lib.rs:76) | 缺 | Claude Code/Codex 的联网搜索跨协议不可用 | 做(优先级高):ir+responses+messages,约 150 行 |
| R72 | 定3 | web_search_call 结果回给客户端、合并多次快照 | 按 id 合并 action/sources,终态快照补来源,输出序号固定(outbound_convert.go:797-867;inbound_stream.go:404-448) | aggregator_test WebSearch* 一组;anthropic_web_search_* | responses.rs:508 记丢失 | 缺 | 上一条做了才需要 | 随上一条 |
| R73 | 定3 | Claude 搜索历史→Responses | 已执行的搜索写成 assistant 文本,不当待执行函数(outbound_convert.go:364-391) | anthropic_web_search_history_test.go | 没有处理，上游的搜索过程直接丢 | 缺 | - | 待定 |
| R74 | 丢4 | 引用/标注 annotations | 读 url_citation,起止下标按字符数平移,挂到第一个文本块(outbound_convert.go:754-794) | PreservesFinalItemAnnotations | responses.rs:716 固定写 [];读时不取;annotation 事件记丢失 | 缺 | 引用链接丢失 | 随联网搜索一起做,约 40 行 |
| R75 | 丢2 | 错误码:response.failed/error 转给 Responses 客户端 | 保留 code/type/param;按 code 分类能否重试(outbound_stream.go:908-988) | PreservesCode;context_length_exceeded 等不当空响应重试 | responses.rs:570-576 只取 message;763-766 写出固定 code=server_error | 缺(重要) | Codex 认不出 context_length_exceeded 就不会自动压缩,额度类错误也分不清(Codex 依赖 code 是经验判断,本次没查它源码) | 做:flow.fail 带 code,约 20 行 |
| R76 | 丢2 | 非 2xx 错误正文跨协议 | 转成客户端协议的错误格式(TransformError) | TransformError 测试 | 错误会换成对方格式，但只留下说明文字，code 和 type 丢了 | 缺 | 客户端可能读不懂别家错误格式 | 待定:先查清 |
| R77 | 已有 | 错误帧没有 type、字段嵌套、status 是字符串 | 识别成错误帧并保留原因(websocket_executor.go:186-397;stream_event.go) | ErrorEventWithoutType;MalformedWebSocketErrorFrame | responses.rs:574-576 认 type=error 或事件名;data.str("message") 或嵌套 error.message | 一样(大部分) | 无 type 无事件名时记丢失 | 不做 |
| R78 | 不做 | compaction 项 | 作为密文内容块保留,往返不丢 | PreservesCompactionSummary | responses.rs:222-227 跨协议报错并说明;输出侧记丢失 | 做法不同(别家本来读不了) | - | 不做 |
| R79 | 已有 | 上游没有 /responses/compact | 发 compact 端点 | compact_outbound_test.go | compact.rs 改写成新写法再变回 | 我们更好 | - | 不做 |
| R80 | 已有 | 写给 Responses 客户端:事件次序 | created、in_progress、item.added、part.added、delta、done 系列、terminal,带 sequence_number | inbound_stream_test.go | responses.rs:830-987 | 一样 | - | 不做 |
| R81 | 不做 | 推理项交错、密文晚到 | 推理项可同时开着,先占输出序号(inbound_stream.go:570-614) | ReasoningDeltasStreamBeforeInterleavedItemsFinish | flow 一次一个块(flow.rs:24) | 做法不同 | Responses 上游同协议直通;跨协议上游很少交错 | 不做 |
| R82 | 不做 | 终态 response 回显请求字段 | 输出、状态、用量、previous_response_id | - | responses.rs:756-758 固定 parallel=true、tool_choice=auto、tools=[] | 做法不同 | 个别 SDK 拿回显做判断时不准;没查到实例 | 不做 |
| R83 | 不做 | response.metadata/响应头类事件 | 原样转给客户端 | PreservesResponseMetadata | responses.rs:589-591 忽略 | 缺(跨协议无意义) | 同协议直通不受影响 | 不做 |
| R84 | 新2 | 非流式:上游回 SSE 要聚合成整段 | 聚合器,内容下标上限 1024 防恶意(aggregator.go:17) | aggregator_test.go | src/forward/compact.rs 的 whole 只收 output_item.done | 缺 | 终态 output 为空又只有 delta 时给空回复，照扣钱 | 做 |
| R85 | 已有 | 兼容中转对非流式请求直接回 JSON | 按 Content-Type 分派,不重发(openai/codex/outbound.go:491-500) | 避免重复扣费 | responses.rs:597 body() 读整段 JSON | 一样 | - | 不做 |
| R86 | 不做 | Codex 头:Session-Id、turn-state、window-id 等透传 | 白名单透传;Session_id 归一成 Session-Id(headers.go:40-53) | PassthroughModernCodexHeaders | outgoing.rs:24-27 按 x-codex- 等前缀透传,不改名(项目规则) | 做法不同 | - | 不做 |
| R87 | 已做 | Codex 伪造身份:假 User-Agent、Originator=自家、假 installation_id/turn-metadata/thread/window/beta 头、假时间戳、Conversation_id、guardian 头 | openai/codex/outbound.go:306-396;headers.go:122-139 | 让上游看起来像官方客户端 | 只对官方 Codex 登录账号的生成请求补；真实 Codex 客户端透传、API 密钥和第三方不参与、默认关；标识按账号派生，不做 guardian 头 | 部分做到客户端特征适配，见 docs/plans/191-client-adaptation.md（src/forward/adapt.rs） | 未接真实账号验证 | 已做（feat/axonhub-client-adaptation，默认关闭；不做 guardian 头） |
| R88 | 定2 | 删客户端归属头(X-Title、Http-Referer、X-Zcode-* 等) | 发 Codex 前删(headers.go:64-107) | #2635 | 客户端带来的头原样透传 | 做法不同 | 上游看到第三方客户端指纹 | 待定:先查 outgoing.rs |
| R89 | 丢13 | Responses Lite 头 | 只在客户端自带且官方后端时保留 | ResponsesLiteIsExplicitAndOfficialOnly | x- 头原样透传;未按后端区分 | 做法不同 | 中转站收到私有头 | 不做 |
| R90 | 定6 | alpha/search(Codex 独立搜索端点) | 单独请求类型,改 model,走非流式(alpha_search.go) | alpha_search_test.go | server.rs 不认 /alpha/search | 缺 | Codex 用它会 404 | 不做（定6） |
| R91 | 缺8 | WebSocket:复用连接时只发新增 input,前缀按指纹比对 | websocket_executor.go、websocket_retention.go | 省流量;replay 测试 | ws.rs 每轮发全量 | 缺 | 费流量 | 已实现，假上游实测通过，见 96-websocket.md |
| R92 | 新3 | WebSocket:发送前连接已关才重试;发过就不重放;带 previous_response_id 时报恢复错误 | websocket_executor.go:438-453 | 避免重复执行和扣费 | 复用连接上任何发送错误都换新连接重发 | 做法不同 | 字节已发出时可能扣两次 | 做 |
| R93 | 新1 | WS 退回 HTTP:去掉 responses_websockets beta 头;Codex 去掉 previous_response_id | http_executor.go:38-64,128-180 | HTTP 端点不收 | 删字段清单没有 previous_response_id；退回 HTTP 发原字节 | 缺 | 上游可能 400 | 做：回 400 让客户端重发全量 |

**WebSocket 和补充（21 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| C1 | 缺8 | Codex WS 复用连接,第 2 轮。输入:整段历史 input。期望:只发 previous_response_id + 新增项;对不上就发全量 | websocket_retention.go:36-113;websocket_executor.go:1112-1179 | 注释(executor 43-48):实探发现缓存命中只在复用同一条 WS 时出现,重连会丢续接。assistant 开头的后缀不裁;native WS、conversation、prompt、context_management 不裁 | src/ws.rs:103-109 每轮发全量 input,只去掉 stream、background | 缺 | 上传量随轮数增长;缓存命中是否受影响没实测 | 已实现，假上游实测通过，见 96-websocket.md |
| C2 | 缺8 | WS 连接空闲 10 分钟后来下一轮。期望:还用原连接 | websocket_executor.go:49-50(空闲 50 分钟、寿命 50 分钟) | 同 C1 | ws.rs:33-34 寿命 50 分钟,空闲 5 分钟就关 | 做法不同 | 停下来想一会儿再问就重连,可能掉缓存 | 待定:先实测,改一个常量 |
| C3 | 错7 | WS 上游发 response.cancelled 后不再发数据、不关连接。期望:立刻结束并丢掉连接 | websocket_executor.go:1475-1491 | cancelled 是终态 | tap.rs:310-335 不认它是终态;relay.rs:438 的 over 不会被调,只能等超时(relay.rs:119)。按代码推断,没跑 | 缺 | 请求挂到超时才失败 | 做:tap.rs 加一个分支,和 responses.md 第 62 条一起改 |
| C4 | 已有 | 复用连接时上游回 error,code=previous_response_not_found。期望:400 同名错误,提示重发全量;连接淘汰 | websocket_executor.go:1295-1299;websocket_lease_write.go:23-30;shared/responses_continuation.go:14-42 | 客户端靠这个 code 决定重发 | 错误帧按状态 400 停下，原文交给客户端 | 大体一样（流式时在 200 的事件流里） | 缺证据：客户端认不认事件流里的错误码 | 不做 |
| C5 | 错7 | WS 错误帧没有 type:{"error":{"message":"x"},"status":429};status 也可能是字符串。期望:立即结束,状态 429,原因 x | websocket_executor.go:186-330,1457-1473;stream_event.go:123-147 | 兼容站帧形状不一;不认就一直等超时 | ws.rs 原样包成 data:;responses.rs:528 取不到类型,记丢失 event:;tap 也不当终态。按代码推断会等超时,状态丢失 | 缺 | 挂到超时,429 不触发换账号 | 做:tap.rs/responses.rs 认带 error 对象的无类型帧,约 8 行 |
| C6 | 不做 | 连官方 WS。期望:协商 permessage-deflate(不共享字典) | websocket_executor.go:74-81;openai/codex/outbound.go:430-434 | 省上行流量 | ws.rs 没有(src 里搜不到 deflate) | 缺 | 长对话上行字节多 | 不做:要加压缩依赖 |
| C7 | 新4 | 发几 MB 的 response.create。期望:按 1MiB 分片,中间能回 pong | websocket_lease_write.go:33-93 | 抄 Codex 官方的分片大小 | 一帧发完（ws.rs） | 缺 | 慢网络下大请求可能断；缺证据：假上游大包实测 | 做 |
| C8 | 丢14 | WS 请求正文里有超过 u64 的整数、或工具 schema 的键有特定顺序。期望:数字原样 | websocket_executor.go:1182-1200;websocket_retention.go:33-35(UseNumber) | 保留数字原文 | 只拆最外层，值原样（ws.rs:103-111） | 一样 | - | 已做 |
| C9 | 新3 | 发送前发现旧连接已关。期望:换新连接用原始请求重发;带 previous_response_id 的报恢复错误;写到一半失败不重发 | websocket_executor.go:438-453,476-485 | 上游可能已收下,重发会重复扣费 | 复用连接任何发送错误都重发 | 做法不同 | 可能扣两次 | 做 |
| C10 | 错4 | 工具 schema 是 {"type":"object"}(无参工具)。期望:补 properties:{} | outbound_convert.go:609-614 | 注释:OpenAI 拒收没有 properties 的 object | chat.rs:349-354 只在空串、{}、null 时补;{"type":"object"} 原样发 | 缺 | 按注释会被上游拒;没实测 | 做:chat.rs write_schema,约 6 行 |
| C11 | 不做 | strict=true 的工具,schema 缺 additionalProperties:false 或 required 不全。期望:补齐 | outbound_convert.go:617-648 | strict 模式的硬要求 | chat.rs:355 原样发 | 缺(少见) | 上游 400,客户端能看到原因 | 不做:改了客户端 schema 的含义 |
| C12 | 丢1 | Chat 请求 {"user":"alice"},没有 prompt_cache_key。期望:user 仍是 user,缓存键另算 | outbound.go:294,302,316-326 | 键按会话和对话分;用户名不是会话 | responses.rs:34-35、438-440:user 当 prompt_cache_key 写出,chat.rs:34 同样取法 | 做法不同 | 同一 user 的所有对话共用一个缓存键;user 本身丢失 | 待定 |
| C13 | 定3 | Claude 历史里有已执行的搜索(server_tool_use + web_search_tool_result)。期望:写成 assistant 文本,不当待执行函数 | outbound_convert.go:364-395 | 当函数调用回放会缺结果 | messages.rs 不认这两种块 | 缺 | 跨协议丢搜索历史 | 随定3 |
| C14 | 定3 | Anthropic 客户端带 web_search 工具;或 tool_choice 点名 web_search。期望:include 加 web_search_call.action.sources;choice 写成 {type:web_search}(有同名函数则仍是 function) | outbound.go:310-313;outbound_convert.go:673-684 | 客户端要链接列表 | choice 变成 Tool("web_search"),lib.rs:192-199 改成 auto;include 只有密文一项(responses.rs:415-416) | 缺 | 强制搜索失效,拿不到来源 | 随第 71 条做 |
| C15 | 小6 | 写给 Responses 客户端的 function_call_arguments.done。期望:带 name、call_id、namespace | inbound_stream.go:1190-1198 | 有的客户端只看 done | responses.rs:884-886 只写 arguments(外加 item_id、output_index) | 缺(低) | 少数 SDK 拿不到名字 | 做:2 行 |
| C16 | 丢2 | 还没发出任何事件上游就断了。期望:发 error 事件,code=upstream_eof / timeout | inbound_stream.go:1229-1294 | 客户端可按 code 判断 | responses.rs:1027-1033 发 response.failed,id=resp_failed,code=server_error | 做法不同 | 和第 75 条同源 | 不单独做 |
| C17 | 小5 | 非流式客户端走强制流式:done 事件先到 output_index=1 后到 0,终态 output=[]。期望:按序号 [0,1] | aggregator.go:816-835 | 推理项和正文可能交错完成 | compact.rs:51-64 按 done 到达顺序拼 | 缺(少见) | 输出项顺序错 | 做:按 output_index 排,约 6 行 |
| C18 | 新2 | 同上,但 response.incomplete,正文只有 delta 没有 output_item.done。期望:保留半截正文 | aggregator.go:339-602 | 截断也要把已生成内容交回 | 只收 done 项 | 缺 | 空回复，照扣钱 | 做 |
| C19 | 不做 | Codex 账号发 codex-auto-review、拉模型目录 | openai/codex/constants.go:4,18-30;openai/codex/models.go:27-107(按 priority 排,只取 visibility=list) | 目录跟账号走 | channels/codex.toml 静态 login_names,没有 codex-auto-review;src 不请求 /models 目录(搜不到 client_version);login_models 含 "codex",点名仍能路由 | 做法不同 | 新型号要改预设 | 待定 |
| C20 | 丢13 | Codex 客户端带 x-openai-internal-codex-responses-lite,被转到 Chat/Claude 上游,或发往非官方站。期望:删掉 | openai/codex/outbound.go:230-236;openai/codex/headers.go:21-24 | 私有协议头,中转不认识 | outgoing.rs:26-27 的前缀是 "openai-",匹配不到 "x-openai-…",原样发给别家 | 缺 | 别家收到 OpenAI 私有头 | 做:前缀加 "x-openai-",1 行 |
| C21 | 不做 | Responses WS 客户端发 generate:false 预热、stream_id | protocol_codec.go:31-73 | HTTP 上游做不了预热 | 没有下游 WebSocket 入口 | 缺 | Codex 只能走 HTTP | 不做，超出范围 |

**测试和 issue（53 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| T1 | 错5 | 状态异常又带工具调用:status=failed/cancelled/incomplete(无原因),output 里 function_call 参数只有 `{"city":`。期望结束原因 error/cancelled/length,不能是 tool_calls | outbound_test.go:172-200;outbound_stream_test.go:1401-1462 | 客户端看到 tool_calls 就执行残缺参数 | stop_of 只看 incomplete_details.reason,其余回 End(responses.rs:458-464);flow.finish 在有调用时把 End 升成 ToolUse(flow.rs:343-346)。tap 按事件名把 completed 当成功,不看 status(tap.rs:309-322) | 缺(重要) | 失败/取消的回合里的半截命令被客户端执行 | 做:stop_of 读 status,约 8 行,和R60/61 同一处 |
| T2 | 错7 | 上游事件 response.cancelled / 状态拼作 canceled | outbound_stream_test.go:583-604;aggregator_test.go:47,168 | 终态要认得 | 转换层当未知事件记丢失;core 旁路 tap 的 responses() 只认 completed/incomplete/failed/error,cancelled 落到"当内容"分支,finished 不置位(tap.rs:309-322) | 缺 | 记账、账号健康和客户端三处都按断流处理 | 做:转换层和 tap 一起改(R62 只提了转换层) |
| T3 | 错14 | 参数只在 function_call_arguments.done 给,之后直接 completed(output 为空),没有 output_item.done。期望客户端拿到完整 JSON | outbound_stream_test.go:607-635 | 有的上游省掉 item.done | arguments.done 被忽略(responses.rs 忽略列表);只在 item.done 时补 | 缺(缺证据：官方后端会不会每次都发 item.done，没有录下来的流) | 工具调用参数变成 {}(flow.rs close 补空对象),不报错 | 做:读 arguments.done 补缺,约 6 行 |
| T4 | 错14 | added 里没有 name,name/namespace 只在 done 事件给;或参数增量先到、名字最后到。期望客户端收到一个带名字和完整参数的调用 | outbound_stream_test.go:764-861 | 兼容站行为 | open 用空名开块,done 里的 name 不回填(responses.rs open/item) | 缺(R43 只覆盖迟到场景,这里加上 done 专给身份) | 空名工具调用,客户端无法执行 | 随R43 一起做 |
| T5 | 已有 | 增量已发 `{\"city\":`,done 给全量 `{"city":"Paris"}`,id/name 在 done 里重复(issue #2648:SDK 把重复字段拼接,37 字符 id 变 74,下一轮超 64 被拒) | outbound_stream_test.go:638-703 | Chat 客户端按字符串累加 | 只在开块时发一次 id/name,done 不再发;但有增量时不补后缀 | 一样(不重复);缺后缀见R42 | - | 不做 |
| T6 | 不做 | 最终参数只是键顺序/空白不同 → 不重发;大整数 9007199254740992 对 ...993 → 报错 | outbound_stream_test.go:708-761 | 按浮点比会漏掉差异 | 不比较最终值 | 做法不同 | 无额外影响(R42 已记) | 不做 |
| T7 | 错7 | 事件流里 error 帧没有 type 也没有 event 名:`{"error":{"type":"invalid_request_error","code":"bad_request",...}}`。期望立即失败并带原因 | outbound_stream_test.go:1824-1856;websocket_executor_test.go:294-382 | 兼容站和 WS 错误帧这样发;否则一直等终态 | 转换层用 data.type 或事件名判,都空时记丢失继续读;tap 对 Responses 也按类型名判(tap.rs:309-322),同样不算失败 | 缺(转换层) | 客户端拿不到上游原因,最后只看到断流 | 做:顶层有 error 对象就 fail,约 4 行 |
| T8 | 已有 | WS 错误帧:status 是字符串"503"/小数 400.9、code 是数字、嵌套 error 为空串。期望:不可用的 status 归 502 可重试,正文保留原帧 | outbound_stream_test.go:1620-1686;websocket_executor_test.go:475-580 | 解析要宽松 | 认不出状态归 0，走规则 99 换路 | 一样 | - | 不做 |
| T9 | 丢2 | response.failed 的 error.code 是 context_length_exceeded / server_is_overloaded;非流式 status=failed 正文。期望保留 code/type/message/param,客户端错误类不当可重试 | outbound_test.go:113-167;outbound_stream_test.go:1760-1794 | 客户端按 code 决定压缩还是重试 | 转换层只取 message;core 跨协议时把错误改写成客户端协议但只带 message(proxy.rs deliver,told()) | 缺(R75 的证据;R76 见更正) | Codex/Claude Code 认不出上下文超长 | 做:随R75 |
| T10 | 已有 | response.failed 没有 code、只有 message;或 response:{} 空对象 | outbound_stream_test.go:1797-1874 | 终态必须成立 | 有默认文案收尾(responses.rs:570) | 一样 | - | 不做 |
| T11 | 已有 | 完成事件顶层带字符串 status(`"status":"completed"`),错误事件带数字 status 429 | stream_event_test.go:14-38 | 兼容站字段类型混用 | 我们按需取字段,不因类型整体解析失败 | 一样 | - | 不做 |
| T12 | 已有 | created_at 写成 1786360449.0 | outbound_stream_test.go:1494-1547;model_test.go:377-511 | 个别上游用浮点,整数解析会让整条流失败 | 不读上游 created_at,自己取当前时间 | 一样(不会崩) | - | 不做 |
| T13 | 丢2 | 流中途传输出错:还没开始回复发 error 事件;已开始发 response.failed(code=stream_error) | inbound_stream_test.go:683-803 | 客户端要有终态 | 写 response.failed,code 固定 server_error(responses.rs:745,986,1028) | 做法不同 | - | 不做 |
| T14 | 不做 | 两个推理项交错增量 rs_a/rs_b/rs_a,期望增量立即下发、各归各的项、按 output_index 排序 | inbound_stream_test.go:359-418 | 交错时不能串文本和密文 | flow 只有一个开着的推理块(flow.rs thinking/seal),index 不区分 | 做法不同 | 上游真交错时密文可能挂错段;同协议直通不受影响 | 不做(R81),Responses→Responses 直通已覆盖 |
| T15 | 丢12 | 没有 id、没有密文的推理增量,遇到消息/工具边界要各自关项;无元数据的密文分片 part1+part2 拼在一起 | inbound_stream_test.go:421-501 | Chat 类上游的推理 | end_thought 在边界关块;seal 分片会被当两个签名 | 缺(分片场景,少见) | 密文被截成两段,下一轮回放失败 | 待定 |
| T16 | 已有 | 每个 chunk 都带全零 usage(issue #2615,ModelScope),真实用量在末尾只含 usage 的 chunk;或在 finish chunk;或补全 token 合法为 0;或用量先于 finish_reason | inbound_stream_test.go:841-1190 | 过早收尾会记 0 用量;过晚会丢状态 | 账本和转换都取最大值（src/store/parse.rs、ir.rs） | 一样 | - | 不做 |
| T17 | 错6 | 只有 completed、没有 output_item.* 的上游(内容全在 completed.output) | outbound_stream_test.go:523-580(压缩项);anthropic_web_search_history_test.go:66-92 | 终态快照是兜底 | completed 只读 usage 和停止原因,不读 output(responses.rs:560 附近) | 缺(兼容站) | 回答整个为空 | 待定:无任何项时用 completed.output 兜底,约 8 行 |
| T18 | 错15 | 重复的 completed / [DONE];完成后源再报错;没有终态就 [DONE] | outbound_stream_test.go:179-389 | 终态只一次;无终态算失败 | 收到 [DONE] 就写完成（lib.rs:165-167） | 缺 | 半截当成功 | 随错15 |
| T19 | 已有 | 非流式聚合:content_index 为负数或超大要拒绝,不能 panic 或撑爆内存 | aggregator_test.go:944-964 | 上游给的下标不可信 | Collector 按到达顺序追加,不按下标开数组(flow.rs Collector) | 我们更好 | - | 不做 |
| T20 | 丢4 | 聚合时最终 item 没带 annotations,要保留先前增量里收到的 | aggregator_test.go:401-671 | 两处报告不一致 | 引用整个不支持 | 缺 | 见R74 | 随R74 |
| T21 | 错2 | Chat response_format=json_object,"json" 只在 system 里。期望 input 第一条补 developer 提醒(issue #3004);assistant 或工具参数/结果里的 json 不算(#3005);用户消息里已有则不补 | openai/codex/outbound_test.go:120-159;outbound_test.go:1531-1580;outbound_convert_test.go:987-1150;websocket_executor_test.go:982-1115 | 上游只查 input,不查 instructions;提醒位置固定才能复用前缀 | 没有任何处理:rg "json_object" 在 src/ 无命中,translate 里只有解析和写 format(responses.rs:49,426);system 进 instructions | 缺(重要,R8 写错) | 这类请求走 Responses 上游会 400 | 做:无 "json" 时在 input 最前补一条 developer,只看非 assistant 文本,约 10 行 |
| T22 | 错4 | 零参数工具 schema 只写 `{"type":"object"}`。期望补 `properties:{}` | outbound_test.go:1121-1151 | OpenAI 拒收缺 properties 的 object(AX 测试名如此,未实测) | write_schema 只对 "" / "{}" / "null" 补(chat.rs:349-354),`{"type":"object"}` 原样发 | 缺 | 无参 MCP 工具可能让整条请求 400 | 做:约 3 行;先实测 Codex 是否真拒 |
| T23 | 定3 | Claude tool_choice={type:tool,name:web_search} 对原生 web_search → {"type":"web_search"};同名自定义函数优先;include 追加 web_search_call.action.sources,不重复、不改共享请求 | anthropic_web_search_test.go:16-60 | 否则当成指定一个不存在的函数 | 没有 web_search 支持;Choice::Tool 一律写成 function | 缺 | R71 做的时候要一起做 | 随R71 |
| T24 | 定3 | 两轮历史:上一轮 server_tool_use+结果 回传,同时有个客户端函数也叫 web_search。期望只有客户端那个成为 function_call,搜索历史写成文本(含查询、网址、失败时 unavailable) | anthropic_web_search_history_test.go:17-62 | 已执行的搜索不能变成待执行调用 | messages.rs 里 rg 不到 web_search/server_tool | 缺(R73 的答案:没有) | 多轮搜索对话丢历史 | 随R71 |
| T25 | 定3 | 搜索结果给 Claude 客户端:server_tool_use+web_search_tool_result 成对,重复 done 和终态快照只算一次;来源只在终态才到、或只能从引用里取,也要补上;块不许重叠 | anthropic_web_search_response_test.go:16-214 | 多次快照是常态 | web_search_call 记丢失 | 缺 | 同上 | 随R71 |
| T26 | 定3 | Anthropic web_search 的 max_uses、strict、版本号、allowed_callers 不能漏进 Responses;只映射 allowed_domains 和 user_location(缺 type 补 approximate) | web_search_version_test.go:25-52;outbound_convert_test.go:498-580 | 上游拒未知字段 | 不转发 web_search | 缺 | 同上 | 随R71 |
| T27 | 丢6 | allowed_tools:往返原样;请求改过工具表后以新清单为准,不回放旧原文 | allowed_tools_test.go:15-83;namespace_test.go:138-158 | 原文和结构化两份不能打架 | 跨协议会变 auto(R37);同协议直通原样 | 缺(R37 已记) | - | 随R37 |
| T28 | 已有 | 历史工具调用的 namespace 指向本轮没声明的组(retired)。期望仍拼成 retired__query | namespace_roundtrip_test.go:163-206 | 历史里的旧工具不能撞名或丢组 | read_item 用 qualified(space,name),不依赖声明 | 一样 | - | 不做 |
| T29 | 错17 | 函数名本身带组前缀(docs__search 同时声明在 docs 组外);tool_choice 里的名字不许改写;组内同名回程要变 docs__docs__search | namespace_test.go:120-230 | 不能靠名字猜组 | qualified 见 name 以 "space__" 开头就不再加前缀(names.rs qualified) | 做法不同 | docs 组里叫 docs__search 的工具和组外同名工具撞名(R31) | 待定 |
| T30 | 错14 | Chat/Anthropic/Gemini/Ollama 上游回 docs__search,名字迟到(第二个分片才有)。期望回程拆成 name=search、namespace=docs | namespace_roundtrip_test.go:53-85;namespace_chat_roundtrip_test.go:44-155;namespace_provider_roundtrip_test.go:21-91 | 四种出口共用一套映射 | 工具名只读第一个分片（chat.rs） | 缺 | 工具名为空，调用失败 | 随错14 |
| T31 | 已有 | Claude 工具没写 strict → 发 Responses 时显式 strict=false,schema 原样;原生 Responses 请求不补 | tool_strict_test.go:17-103 | 省略等于 strict,会把可选字段变必填 | 转换时写 tool.strict;同协议直通 | 一样 | - | 不做 |
| T32 | 已有 | 工具结果只有图片(Codex view_image)、图文混合、含不支持部分。期望内容数组保序;不支持部分丢掉后为空串 | outbound_convert_test.go:13-384,420-495 | 丢图会让模型以为成功的空结果 | 带媒体写数组(responses.rs:330 附近);不支持部分记丢失 | 一样 | - | 不做 |
| T33 | 丢7 | 调用没有 call_id 的输出:create_thread、automation_update、goal_objective、codex_apps_open_page(带 namespace)转 Chat 时变 user 消息;普通 exec_command 缺 call_id 仍当工具结果;output 是数组带图也要保住 | http_executor_test.go:96-207;tool_output_identity_test.go:42-113 | Codex 启动注入的上下文不是某个调用的结果 | call_id 为空当工具结果,pairs.rs 找不到调用就丢掉(记 Orphan) | 缺(R21 的名单和例子) | 跨协议丢掉委派任务/目标文本 | 做:空 call_id 一律转 user 文本,不必按名单,约 6 行 |
| T34 | 已有 | 历史里 reasoning summary 为空且无密文,其后跟 additional_tools / tool_search_call。期望跳过推理项后,原始项的相对位置不变;二次转换不重复 | additional_tools_roundtrip_test.go:82-198;compact_outbound_test.go:163-209;outbound_test.go:590-664 | 下标错位会把工具声明排到问题前面 | 同协议直通原文不重排;跨协议 additional_tools 并进 tools | 我们更好 | - | 不做 |
| T35 | 已有 | 原文回放的工具表和当前工具表不一致(被改过)时不回放旧原文;没有工具时 tool_choice 必须删 | outbound_test.go:687-811 | 双份状态 | 无原文回放层 | 我们更好 | - | 不做 |
| T36 | 不做 | input 项带 reasoning_content(字符串或数组),对象则报错 | model_test.go:88-149 | Chat 兼容客户端在 function_call 上带推理 | function_call 上的 reasoning_content 进丢失记录 | 缺（约 8 行） | 丢推理文本 | 不做 |
| T37 | 丢1 | 客户端自己给的超长 prompt_cache_key 原样保留;只有网关生成的键才哈希;同一会话不同首条用户消息(含只差一张图)键不同 | outbound_test.go:1583-1800;shared/openai_test.go:94-122 | 并行子代理互相挤缓存 | 超 64 直接不写(responses.rs json 段) | 做法不同(R57 的补充:只该哈希我们从 user 派生的键) | - | 随R57 |
| T38 | 已有 | 压缩端点:previous_response_id 且没有 input、prompt_cache_options、service_tier 原样过;流式压缩请求报错 | compact_outbound_test.go:141-160;compact_inbound_test.go:387-393 | 官方可选字段 | 改写只动 stream、store、input | 一样 | - | 不做 |
| T39 | 不做 | Codex 后端:透传正文带 max_output_tokens/max_tokens/max_completion_tokens 时不许透传,并删掉该字段 | openai/codex/outbound_executor_test.go:101-150,856 | AX 认为后端拒收 | 后端接受 max_output_tokens（实测）。temperature、metadata 会回 400，codex.toml 已处理 | 一样 | - | 不做 |
| T40 | 不做 | Codex 后端:instructions 字段必须在(可为空串) | openai/codex/outbound_executor_test.go:792-813 | AX 经验 | 实测 instructions 可以没有 | 一样 | - | 不做 |
| T41 | 不做 | 非官方中转时去掉 Responses Lite 头、不改客户端的 reasoning.context;官方保留 | openai/codex/outbound_executor_test.go:902-985 | 中转不认私有头 | 同协议原样过 | 做法不同 | 缺证据：拿中转试它认不认 Lite 头 | 不做 |
| T42 | 定2 | 客户端私有归属头 Http-Referer、X-Title、X-Platform、X-Zcode-*、X-Os-Name 不许到 Codex,X-Custom 照转(issue #2635) | openai/codex/outbound_test.go:74-117 | 上游看到第三方客户端指纹 | outgoing_headers 只删逐跳头和 host、content-length、accept-encoding、expect(outgoing.rs:21,72-100);换协议时另删 anthropic-/openai-/x-codex- 等前缀(translate_headers)。Http-Referer、X-Title、X-Zcode-* 不在任何名单里,会原样发给 chatgpt.com | 缺(R88 可定) | 第三方客户端指纹发给官方后端 | 做:只对登录账号渠道删这几个头,约 8 行(删头不违反"不加自己的头";和"原样透传"的取舍请用户定) |
| T43 | 已做 | 伪造身份类断言:假 UA/Originator/Version/installation_id/turn 时间戳/beta 头/guardian 头/Conversation_id | openai/codex/codex_simulator_test.go:48-295;openai/codex/outbound_test.go:18-71 | 冒充官方客户端 | 只对官方 Codex 登录账号的生成请求补，真实 Codex 客户端和第三方不动，默认关；不做 guardian 头 | 部分做到客户端特征适配，见 docs/plans/191-client-adaptation.md（src/forward/adapt.rs） | 未接真实账号验证 | 已做（feat/axonhub-client-adaptation，默认关闭；不做 guardian 头） |
| T44 | 已有 | response.create 里不带 stream、background | websocket_executor_test.go:91-148 | WS 上没有这两个字段 | ws::create 删掉两者(ws.rs:103-110) | 一样 | - | 不做 |
| T45 | 不做 | 已发出后读失败:不许重发;发送前发现连接已关:无 previous_response_id 的整轮换新连接发一次,带的报"续接不可用" | websocket_executor_test.go:2095-2384 | 防重复执行和扣费 | 只有 send 失败且是复用连接才换新连接(proxy.rs:745-750);带 previous_response_id 时不特判,照样重发 | 做法不同(R92 核实:不重放) | 换新连接后上游回 previous_response_not_found | 不做(错误原样给客户端) |
| T46 | 已有 | 上游回 previous_response_not_found → 标记为不可重试的续接错误,不换账号乱试 | websocket_recovery_test.go:15-41;shared/responses_session_test.go:11-41;continuation_lease_test.go:19-45 | 换账号也找不到历史 | 4xx 停下，不换号 | 一样 | - | 不做 |
| T47 | 已有 | failed/cancelled/incomplete 结束后连接不回池 | websocket_executor_test.go:1295-1360 | 上游会话状态不可信 | over(tap 未失败且未 incomplete)才回池(relay.rs:438);cancelled 不被 tap 认,见 R2 | 一样(cancelled 除外) | - | 随第 2 条 |
| T48 | 缺8 | 复用连接只发新增 input + previous_response_id;历史被改写或最新输出之外有差异就发全量;指纹忽略对象键序但区分大整数 | websocket_executor_test.go:1364-1560;websocket_replay_test.go:16-134;websocket_retention_test.go:15-85 | 省上行流量;比错会让上游用错历史 | 每轮发客户端给的完整 input,不做裁剪 | 做法不同 | 只多占上行带宽 | 已实现，假上游实测通过，见 96-websocket.md |
| T49 | 小7 | 连接池要按组织头和会话分开;没有会话不进池;每请求追踪头不参与键 | websocket_executor_test.go:766-806,1246-1292,2386 | 串账号/串组织 | 键 = 账号 + 地址/代理/客户端密钥/会话 + authorization、chatgpt-account-id、openai-beta、user-agent、session_id(proxy.rs:709-716);追踪头不进键;openai-organization、openai-project 不在名单 | 缺(少见;追踪头部分一样) | 同一会话换组织头时复用旧握手,记到旧组织上 | 做:名单加两个头,1 行 |
| T50 | 不做 | 终态后上游不发关闭帧也要结束;应答上游 ping(含大上传期间);空闲超时不算排队和消费慢的时间;超大消息 | websocket_executor_test.go:151-188,1627-2000,2578-2770;websocket_coder_test.go:25-55 | 长回合的实际故障 | 终态由旁路解析收;ping 回 pong;消息有 MAX_MESSAGE 上限(ws.rs start);大上传期间不读不回 ping | 做法不同 | 极大请求体上传时上游可能因 ping 超时断开(未测) | 不做 |
| T51 | 不做 | 客户端 stream_id、generate=false 预热帧转 HTTP 必须拒绝,不能变成真生成 | protocol_codec_test.go:129-139;inbound_test.go:592-605 | 预热变生成会扣费 | 没有 WS 入口，不会把预热帧转成 HTTP | 不适用 | - | 不做 |
| T52 | 不做 | 只对官方后端协商 WS 压缩,不用客户端带来的扩展头 | openai/codex/websocket_compression_test.go:26-85 | 压缩是带宽优化 | 不协商压缩(ws.rs 拒 RSV 位) | 做法不同 | 多占带宽 | 不做 |
| T53 | 已有 | 客户端在回答中途丢掉流,同一会话马上发下一轮。期望旧连接作废、新开一条 | websocket_executor_test.go:1562-1625 | 半截连接里还有上一轮的消息 | 只有 over(true) 且读写状态干净才回池(ws.rs Live drop、Turn::reusable) | 一样 | - | 不做 |

### Messages

**行为（67 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| M1 | 错1 | Messages 客户端→别家；thinking.type=between_tools | 记成不推理，强度给 none（inbound_convert.go:366-371,392） | 注释：拒收 disabled 的型号只能用它关推理 | messages.rs:102 落进 `Some(_)`，变成 high 强度 | 做法不同（我们错） | 用户关了推理，反而按 high 推理，多花钱 | 做；messages.rs；约 2 行 |
| M2 | 定1 | 别家→Messages；请求没带任何缓存标记（Codex、Chat 客户端用 Claude） | 顶层加 cache_control:ephemeral 开自动缓存；原生 Messages 客户端不加（outbound.go:209-215,303-308） | 注释：别的协议没有对应字段 | 没有。cache_marks.rs:3 写明从不自己加 | 缺 | 每轮全价重读整个历史，输入费用可能高很多（本次没实测） | 做（和现有“不加断点”的决定冲突，先问用户；顶层自动方式不用猜位置）；messages.rs；约 5 行 |
| M3 | 错16 | Messages 客户端（Claude Code）→GPT；Read 工具参数带空的 pages | 删掉 `"pages":""`；流式时 Read 参数攒齐再发（read_tool_args.go:8-55；inbound_stream.go:129-166,961） | 测试 InboundStream_RemovesEmptyReadPages；提交和 issue 没查到 | 没有（插件源码搜不到 pages） | 缺 | Claude Code 读文件时可能报参数错误并反复重试 | 做，做成可关的小修补；flow.rs 或 messages.rs Client；约 20 行 |
| M4 | 定3 | Claude Code→别家；联网搜索工具 web_search_20250305/20260209 | 认两个版本，保留域名、位置、次数；未知版本拒绝；转成上游原生搜索（tools.go:29-74；inbound_convert.go:759-807） | web_search_version_behavior_test.go：不许悄悄降级 | 默认是丢掉搜索工具并记一笔（plugins/translate/plugin.toml:124-127），不是拒绝请求 | 缺 | Claude Code 接 GPT 时不能联网搜索 | 待定（要和 Responses 一起做）；messages.rs、responses.rs；100 行以上 |
| M5 | 定3 | Responses 上游→Claude Code；web_search_call 结果 | 转成 server_tool_use + web_search_tool_result 两个块，不伪造 encrypted_content；失败给错误块（responses_web_search.go:39-181） | 8 个 ResponsesSearch* 测试 | 没有 | 缺 | 即使放行搜索，客户端也看不到搜了什么和来源 | 待定（跟第 4 条一起）；messages.rs；约 80 行 |
| M6 | 丢4 | 引用（citations）：流式 citations_delta、整段 text.citations | 两个方向都和 annotations 互转（outbound_stream.go:298-306；inbound_stream.go:105-126；inbound_convert.go:432-510） | 测试 InboundStream_EmitsCitations* | messages.rs:610 记为丢失 `event:citations_delta` | 缺 | 搜索回答没有来源链接 | 待定；flow.rs、各读写端；约 60 行 |
| M7 | 定3 | Anthropic 上游流里出现 server_tool_use（转换时） | 当工具调用处理；没登记过的参数增量直接忽略（outbound_stream.go:261-269） | 测试 ServerToolUse_NoPanic | messages.rs:607-609 对任何块的 input_json_delta 都调 flow.args；flow.rs:253 对没登记的块报 late_arguments | 缺（目前走不到：我们不向上游发服务端工具） | 一旦放行联网搜索，整条流会报错中断 | 做，和第 4 条一起；只对 self.tools 里的编号调 args；约 2 行 |
| M8 | 定3 | Messages→别家；历史里的 server_tool_use / *_tool_result 块 | 原样保存 caller 和内容字节，发回 Anthropic 时还原（tool_blocks.go；inline_tool_result.go） | server_tool_use_roundtrip_test.go | messages.rs:217-219 丢掉并记丢失；同协议直通原样保留 | 做法不同 | 换到别家后模型看不到搜索历史（正文还在） | 不做 |
| M9 | 定5 | 预算换档位 | ≤5000 low，≤15000 medium，≤30000 high，更大 xhigh | anthropic/thinking.go | ir.rs 同一组分界 | 一致 | 目标能力限制时选支持的档位 | #154 |
| M10 | 不做 | thinking.type=enabled 但没给预算和强度 | 默认 medium（inbound_convert.go:350-357） | 测试 EnabledWithoutBudget（注释提到 Z.AI/GLM 客户端） | messages.rs:98-101 得到空强度、空预算 | 做法不同 | 上游用自己的默认强度 | 不做 |
| M11 | 已有 | adaptive 没给强度 | 记 high；output_config.effort 原样带（inbound_convert.go:371-394） | 注释：官方默认 high | messages.rs:102 同样 | 一样 | 无 | 不做 |
| M12 | 错1 | disabled；effort=max/xhigh 到 OpenAI | disabled→none；max 原样带出 | 注释 | GPT-6 系列支持 max，我们把 max 写成 xhigh（ir.rs:178-187），降了一档 | 缺 | 无 | 不做 |
| M13 | 丢5 | output_config.effort 写了不认识的值 | 入口直接 400（inbound.go:92-97，只查 adaptive/between_tools） | — | messages.rs:84 解析失败就没了，也不记丢失（静默丢弃） | 缺 | 用户拼错强度没有任何提示 | 做；记一条 losses；2 行 |
| M14 | 丢5 | thinking.type、tool_choice.type 不认识 | 400（inbound.go:99-117） | — | thinking 当 high；tool_choice 当 auto（messages.rs:79,102），都不记录 | 做法不同 | 新取值被悄悄改义（between_tools 就是例子） | 做：至少记丢失；messages.rs；4 行 |
| M15 | 不做 | 别家→Messages；只给强度 | 支持的平台写 output_config.effort + adaptive；老平台查预算表（outbound_convert.go:184-205；thinking.go:66-93） | 测试 ReasoningEffortToOutputConfig | messages.rs:323-414 按模型版本选 adaptive 或预算 | 做法不同（按型号判断更细） | 无 | 不做 |
| M16 | 已有 | minimal 强度 | 改成 low（thinking.go:54-64） | Anthropic 没有 minimal | messages.rs:435 同样 | 一样 | 无 | 不做 |
| M17 | 已有 | 开推理时强制工具 tool_choice=any/tool | 去掉推理（claudecode/outbound.go:133 一带，utils.go，仅 Claude Code 渠道） | Anthropic 不许两者并存 | messages.rs:326-332 所有 Messages 上游都处理 | 我们更好 | 无 | 不做 |
| M18 | 已有 | 温度、top_p、top_k | 原样带 | — | messages.rs:470-504 超 1 截断，推理时或新型号去掉 | 我们更好 | 无 | 不做 |
| M19 | 错1 | max_tokens 缺省 | 客户端值→max_completion_tokens→模型卡默认→8192（outbound_convert.go:240-258） | Anthropic 必填 | messages.rs:325 用渠道怪癖或插件设置 32000；预算超过时抬高（:395-402） | 做法不同 | 无 | 不做 |
| M20 | 不做 | max_tokens ≤0、messages 为空 | 本地 400（outbound.go:162-165；inbound.go:55-66） | — | 不校验，交给上游报错 | 做法不同 | 多一次上游往返 | 不做 |
| M21 | 错12 | 只有 system/developer 消息→Messages | 明确报错（outbound.go:191-197） | issue 2505（已读标题和开头） | messages.rs:371-382 会发出 `messages: []` | 缺 | 上游报一个看不懂的 400 | 待定；messages.rs；3 行 |
| M22 | 不做 | system/developer 合并 | system 在前、developer 在后合进顶层 system；保留原来是字符串还是数组（outbound_convert.go:959-1012） | 测试 DeveloperMessageBecomesSystem | messages.rs:41-57,369 读成块列表，一律写数组 | 做法不同 | 无 | 不做 |
| M23 | 不做 | Messages→别家；messages 里夹 role:system | 保留 system 角色，出站时提到顶层 | — | messages.rs:60 当 user，位置不变 | 做法不同 | 模型把它当用户的话，位置信息保住了 | 不做 |
| M24 | 已有 | 开头的 x-anthropic-billing-header | 只在特定渠道删（claudecode/utils.go RemoveBillingSystemMessages） | 注释：计费标记 | messages.rs:17,49 转换时一律删并记录 | 我们更好 | 无 | 不做 |
| M25 | 已有 | 连续同角色消息、tool_result 和后续用户文字 | 按 MessageIndex 把结果和同轮用户文字并成一条 user（outbound_convert.go:468-650） | 测试数据 tool-result-mixed | messages.rs:69 读时合并；pairs.rs 结果排最前 | 一样 | 无 | 不做 |
| M26 | 已有 | 工具调用缺结果、结果无主、顺序乱 | 按编号找回结果；没有匹配的仍按原样发出（outbound_convert.go:511-524,593-650） | — | pairs.rs:11-71 补占位结果、丢无主结果、按调用顺序排 | 我们更好 | 无 | 不做 |
| M27 | 已有 | 空 text 块 | 丢掉（outbound_convert.go:1030,914） | outbound_empty_text_test.go：Anthropic 拒收 | messages.rs:151,233 | 一样 | 无 | 不做 |
| M28 | 不做 | 整条消息的内容类型目标不认（audio、只有 document 等） | 明确 400 并指出类型（outbound_convert.go:417-466） | issue 2505 | 丢块并记丢失，空消息整条跳过（messages.rs:217-219,375） | 做法不同 | 模型可能回答一个缺内容的问题；丢失报告能看到 | 不做 |
| M29 | 已有 | 图片和文件 Messages→别家 | 只转 text/image，document 直接忽略；空 media_type 补 octet-stream（inbound_convert.go:13-49,134-161） | — | messages.rs:164-177 image、document、text 源都转；file 源记丢失 | 我们更好 | 无 | 不做 |
| M30 | 错21 | 别家→Messages；document 不是 PDF | 不发 document | Anthropic 的 base64 文件只收 PDF | 我们把非 PDF 文件也写成 document（messages.rs:245-256）。AxonHub 一律不发 document，连 PDF 也不发 | 缺 | 传 docx、csv 等会被上游 400 | 待定（先实测）；messages.rs；5 行 |
| M31 | 已有 | tool_result 没有 content | 整个结果丢掉（inbound_convert.go:164-165 的 TODO） | — | messages.rs:207 保留空结果 | 它做错了 | — | 不做 |
| M32 | 已有 | tool_result 的 is_error、结果里的图片、缓存标记 | 都保留（outbound_convert.go:862-933；inbound_convert.go:166-209） | — | messages.rs:201-216,286-294 | 一样 | 无 | 不做 |
| M33 | 已有 | 工具参数是空、null、缺 type 的 schema | 空或 null 补 `{type:object,properties:{}}`（outbound_convert.go:286-289） | — | messages.rs:306-319 还会给缺 type 的补上 | 我们更好 | 无 | 不做 |
| M34 | 已有 | strict、cache_control 在工具上 | 原样带（outbound_convert.go:291-298） | strict_test.go | messages.rs:133-135,346-349 | 一样 | 无 | 不做 |
| M35 | 不做 | allowed_callers | 两边保留 | allowed_callers_test.go | 记丢失（messages.rs:137） | 缺 | 只影响服务端代码执行，转给别家本来用不上 | 不做 |
| M36 | 已有 | Anthropic 客户端执行类工具（bash、text_editor）→别家 | 丢掉没有版本匹配的原生工具（inbound_convert.go:780-784） | — | messages.rs:116-121 补上 schema | 我们更好 | 无 | 不做 |
| M37 | 已有 | tool_choice 映射 | required↔any，指名↔tool（outbound_convert.go:339-367） | — | messages.rs:74-80,353-362 | 一样 | 无 | 不做 |
| M38 | 已有 | 并行工具开关 | parallel_tool_calls↔disable_parallel_tool_use；none 时不写（outbound_convert.go:370-393） | 注释 | messages.rs:81,363-365 | 一样 | 无 | 不做 |
| M39 | 不做 | 工具编号含非法字符 | 不合法的映射成 toolu_+哈希，只用在给 Anthropic 客户端的响应（tool_id.go:11-35） | tool_id_test.go | signature.rs:85-88 发往上游时把非法字符换成下划线；发给客户端时不改 | 做法不同 | 换下划线可能撞名（很少见）；客户端拿到的非法编号回到同一上游时能对上 | 不做 |
| M40 | 已有 | 工具参数残缺（被截断） | 整段聚合时用 jsonrepair 修补（aggregator.go:172-185）；出站用 SafeJSONRawMessage | — | messages.rs:299-303 换成 {}；不猜内容 | 我们更好 | 无 | 不做 |
| M41 | 不做 | 流在没有结束原因时断开，参数不完整 | 报错，不补假结束（inbound_stream.go:534-573） | 测试 RejectsIncompleteToolArgumentsOnCleanExhaustion | lib.rs:169-173 没说停因就 fail | 做法不同 | 无 | 不做 |
| M42 | 已有 | 思考签名识别来源 | 猜：gAAAA=OpenAI；base64 里含 claude=Anthropic；像 protobuf=Gemini；官方平台只回传认出是 Anthropic 的（signature.go:33-205；outbound_convert.go:90-117） | signature_test.go | signature.rs:47-71 写给客户端时打 elaina 标记，读回只还本厂 | 我们更好 | 无 | 不做 |
| M43 | 错8 | 同为 Messages 协议，中转渠道（DeepSeek、GLM 的签名）换到官方 Claude | 没标记的外来签名认出来就丢（outbound_convert.go:103-117） | 同上 | 同协议时无标记签名原样发 | 缺 | 官方可能 400；缺证据：官方报错原文 | 随错8 |
| M44 | 丢12 | 签名分成多个 signature_delta | 拼接后只发一次（inbound_stream.go:745-752；aggregator.go:104-112） | PendingSignature* 测试 | messages.rs:606 每个增量直接 seal，flow.rs:187-204 第一次就结束推理块 | 缺 | 不守规范的中转会让签名断成两块；官方只发一次 | 待定；messages.rs 攒到 content_block_stop；10 行 |
| M45 | 不做 | 签名先于推理文字到、多个推理项交错 | 缓冲、按项分组（inbound_stream.go:228-438） | inbound_stream_pending_signature_test.go | 按到达顺序排队 | 做法不同 | 两个推理项交错时同 MT6 | 不做 |
| M46 | 不做 | 非 Anthropic 上游的推理写给 Claude Code，没有签名 | 编一个随机签名（inbound_stream.go:77-80,298-301） | 为了让客户端收下 | 从不编造（signature.rs:3）；用 carry 标记回传 | 我们更好 | 无 | 不做（伪造类） |
| M47 | 已有 | redacted_thinking 流式和整段 | 完整搬运（outbound_stream.go:231-243；inbound_stream.go:755-819） | outbound_stream_redacted_test.go | messages.rs:186-190,264-267,578 | 一样 | 无 | 不做 |
| M48 | 新5 | DeepSeek Anthropic 接口：开推理时历史助手消息要有 thinking 块 | 每条缺的补空块；effort 用 output_config，不用 adaptive（outbound_convert.go:34-87,150-175） | DeepSeek_EnsureThinkingBlocks* 测试 | 没本厂签名的推理直接丢 | 缺 | 转到 DeepSeek 的 messages 接口可能 400 | 已做（PR #144；直连 DeepSeek 实测：历史缺 thinking 回 400，补的空块回 200） |
| M49 | 小3 | 缓存标记超过 4 个 | 删不能标的、从最早消息起裁（ensure_cache_control.go:21-40,225-280） | regression 测试 8 个 | 裁剪顺序和 AxonHub 不同（cache_marks.rs:60-66） | 做法不同 | 无 | 不做 |
| M50 | 定1 | 客户端标了部分断点时补足断点 | 自动补 tools、system、末尾、往前 20 块（ensure_cache_control.go:298-464） | — | 从不自己补 | 做法不同 | 少量缓存命中损失 | 不做 |
| M51 | 已有 | thinking 块、空文字上的缓存标记 | 清掉（ensure_cache_control.go:381-401,640-648） | Anthropic 不许 | 读写时本来就不带（cache_marks.rs:38；messages.rs:233） | 一样 | 无 | 不做 |
| M52 | 定1 | 顶层 cache_control（自动缓存） | 原样保留，不再动断点 | issue 1484：以前被丢 | messages.rs:34,454 | 一样 | 无 | 不做 |
| M53 | 不做 | Bedrock/Vertex 的顶层缓存标记、版本字段、URL、AWS 事件流、Bearer | 顶层标记挪到最后一块；改 anthropic_version；bedrock/stream.go 解码（ensure_cache_control.go:42-87；outbound.go:217-250,312-356） | 平台不支持顶层字段 | 没有 Bedrock、Vertex 渠道（channels/ 搜不到） | 缺 | 接不了这两个平台 | 不做（要做另立项） |
| M54 | 已有 | 停止原因 | pause_turn→stop，context window 超出→length，refusal↔content_filter（outbound_convert.go:1392-1409；inbound_convert.go:704-735） | inbound_stop_reason_test.go | messages.rs:536-554；flow.rs:345-348 有调用时改成 tool_use | 一样 | 无 | 不做 |
| M55 | 已有 | 用量：缓存读写并进输入，写给客户端再拆出 | （usage.go:43-119） | usage_test.go | messages.rs:515-533 | 一样 | 无 | 不做 |
| M56 | 丢1 | Moonshot 的 cached_tokens、输入已含缓存甚至为负 | 专门换算（usage.go:49-67） | 注释 | 核心 parse.rs:477 记账认 cached；messages.rs:515-525 不认 | 缺 | 转换后给客户端的缓存数不对（只影响 kimi messages 接口被别的协议客户端用时） | 待定 |
| M57 | 不做 | 缓存写入按 5 分钟/1 小时分项写给 Messages 客户端 | 带 cache_creation 明细（usage.go:105-108） | — | messages.rs:527-534 不带；账本另有（parse.rs:484） | 缺 | 客户端显示不分项 | 不做 |
| M58 | 已有 | 推理 token | Anthropic 格式不写 | 注释 | messages.rs:523 读 thinking_tokens | 我们更好 | 无 | 不做 |
| M59 | 已有 | message_start 时用量未知；结束用量晚到 | start 给 0，终值在 message_delta；有真实用量才收尾（inbound_stream.go:603-608,1156-1169） | issue 2615（标题：用只含用量的块取终值） | messages.rs:721,767-776；lib.rs:154-172 等到 DONE 或结束 | 一样 | 无 | 不做 |
| M60 | 已有 | 重复的 content_block_stop、没有内容时的孤立 stop | 忽略重复；content_filter 时不补（inbound_stream.go:503-508,1118-1132） | 注释、pending_signature 测试 | messages.rs:613-617,675-680 只在开着时关 | 我们更好 | 无 | 不做 |
| M61 | 已有 | ping、未知事件 | 过滤掉 | — | messages.rs:629-630 ping 忽略，未知记丢失 | 一样 | 无 | 不做 |
| M62 | 丢9 | 流里的错误事件格式各异（zai 等包一层 data） | 多种路径取信息和 request_id（outbound_stream.go:382-437） | testdata/anthropic-error.stream.jsonl | messages.rs:556-558 只认 /error/message | 缺 | 这类中转的错误显示“没给原因” | 做；messages.rs；5 行 |
| M63 | 丢2 | 给 Messages 客户端的错误类型 | 保留上游的 type、request_id（inbound.go:153-220） | — | 非流式走 server.rs:95-110 按状态码映射；流内固定 api_error（messages.rs:787；relay.rs:534） | 做法不同 | 流中途过载时客户端分不出是过载 | 待定；messages.rs、relay.rs；约 10 行 |
| M64 | 已有 | 非 200 上游错误换成客户端协议格式 | TransformError（outbound.go:429-463） | — | proxy.rs:1466-1476 换格式并带 Retry-After | 一样 | 无 | 不做 |
| M65 | 已有 | 整段回复聚合（上游只给流） | 按块拼 text/thinking/signature/citations/input；message_delta 用量覆盖（aggregator.go:17-262） | aggregator_test.go | flow.rs:399-465 同一套读取端加 Collector | 一样 | citations 见 M6 | 不做 |
| M66 | 定3 | anthropic-beta：老版搜索加 web-search-2025-03-05；多个值合并 | （outbound.go:23,258-271；claudecode/utils.go） | 新版不需要 | 同协议头原样透传；转换时不发服务端工具 | 做法不同 | 随第 4 条一起看 | 待定 |
| M67 | 已做 | Claude Code 渠道：假 User-Agent 和 X-Stainless 头、假系统提示词、假 user_id、工具名加 proxy_ 前缀、?beta=true | claudecode/outbound.go:21-48,97-206；constants.go；utils.go | 冒充官方客户端 | 只对官方 Claude 登录账号的生成请求做，真实 Claude Code 客户端透传、API 密钥和第三方不参与，默认关 | 做到客户端特征适配，见 docs/plans/191-client-adaptation.md（src/forward/adapt.rs） | 未接真实账号验证 | 已做（feat/axonhub-client-adaptation，默认关闭） |

**测试（30 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| MT1 | 丢8 | content 是 null 或数字；system 是数字或非法数组 | 400（inbound_test.go:2025-2095） |  | messages.rs:56,66 落进 `_`，整条消息或 system 悄悄消失；:59 非对象消息 `continue`；:166-169 图片缺 source 或 media_type 用 `?` 返回，不记丢失 | 缺（静默丢弃） |  | 做：都记丢失或报错，约 10 行 |
| MT2 | 丢11 | 计费头写成字符串形式的 system，或大小写不同 | 照样剥掉；同名开头的用户正文保留（claudecode/outbound_test.go:289-311） |  | messages.rs:42 字符串 system 不查；:49 区分大小写（开头空白能处理） | 缺 |  | 做，约 3 行。gh 只看到标题：PR 866、842、2394、2475 都在处理这个头 |
| MT3 | 缺3 | thinking.display=summarized/omitted | 原样带到上游；disabled 时忽略（integration_test.go:19-215） |  | read 不读 display；新款一律写 summarized（messages.rs:389） | 缺（只影响转换路径） |  | 做，低优先，约 5 行 |
| MT4 | 丢5 | tool_choice={type:tool} 没有 name | 400（inbound_test.go:16-480） |  | messages.rs:78 变成没有 tool_choice，不记录 | 缺 |  | 做，和 M14 一起 |
| MT5 | 丢12 | 上游先给签名、后给推理文字 | 签名先扣住，接在推理文字后面，同一个块（inbound_stream_pending_signature_test.go:171-245） |  | flow.rs seal 在没有待签文字时立即成块，后来的文字另起一块 | 做法不同 |  | 待定：先实测 Responses 上游的到达顺序 |
| MT6 | 新8 | 两个推理项交错：文字A、文字B、签名A、签名B | 按项配对 A:签名A、B:签名B（同上 :348-387） |  | 只有一个推理缓冲 | 缺（只在交错时） | 签名配错；缺证据：真实流会不会交错 | 先录流再定 |
| MT7 | 不做 | 结束原因和真实用量在同一块，之后流不关 | 读到这块就发 message_delta/stop（注释：Claude Code 会丢掉晚到的）（inbound_stream_test.go:535-661） |  | 等 [DONE] 或断开才收尾 | 做法不同 |  | 不做 |
| MT8 | 已有 | 每块带全零 usage，末尾单独给真值（ModelScope） | 取末尾真值（inbound_stream_test.go:412-478） |  | ir.rs:367 按最大值合并 | 一样 |  | 不做 |
| MT9 | 已有 | message_start 用量为 0，输入用量在 message_delta（智谱） | 取 delta 的（outbound_stream_test.go:131-195） |  | 同上 | 一样 |  | 不做 |
| MT10 | 已有 | 参数截断但上游明确说了停因 | 不报错，照常收尾（inbound_stream_test.go:243-302,353-410） |  | 照常收尾 | 一样 |  | 不做 |
| MT11 | 不做 | 断流时参数是 null、数组、数字、空白 | 报错（inbound_stream_test.go:187-241） |  | 没停因本来就报错；有停因时流式原样发，整段换成 {} | 做法不同 |  | 不做 |
| MT12 | 已有 | 只有签名没有推理文字，后接文本或工具 | 先关旧块，补一个空推理块放签名（pending_signature_test.go:512-802） |  | flow.rs seal 自己开块再关 | 一样 |  | 不做 |
| MT13 | 定3 | 只有 server_tool_use/mcp_tool_use 调用就结束 | stop_reason 是 end_turn，不是 tool_use（inbound_stream_test.go:44-185） |  | flow.rs finish 只要有过调用就改成 tool_use（现在走不到） | 缺 |  | 随 M4 做 |
| MT14 | 定3 | Responses 搜索结果整形 | 没 id 不造；查询未知给 {}；失败给错误块；来源去重；缺标题用引用标题（忽略 utm_*）或 URL；只认 http/https；只有一次搜索时才拿引用当来源（responses_web_search_test.go 全部） |  | 没有 | 缺 |  | 随 M4、M5 做，直接当验收用例 |
| MT15 | 定3 | 搜索调用、结果、正文的流式往返 | 调用和结果排在正文前；encrypted_content 等字段原样保留（server_tool_use_stream_roundtrip_test.go:34-135） |  | 同协议直通保留；转换丢掉 | 缺 |  | 随 M4 做 |
| MT16 | 已有 | 未知搜索版本；不带版本；名叫 web_search 的普通函数 | 分别是拒绝、按 20250305、当普通工具（web_search_version_behavior_test.go:105-140；tools_test.go:83-133） |  | 有 input_schema 的当函数；原厂类型默认拒绝 | 一样 |  | 不做 |
| MT17 | 丢4 | 引用没有正文块可挂；引用先于正文到 | 补空文本块；缓存到正文时发；默认类型 web_search_result_location（inbound_test.go:1843-2023；inbound_stream_test.go:776-1145） |  | 引用整个没做（M6） | 缺 |  | 随 M6 做 |
| MT18 | 缺6 | 别家回复里带图片→Claude Code | 输出 image 块，和文字保持次序（inbound_test.go:860-1060） |  | 图片丢掉且不记录 | 缺 | 静默丢图 | 随缺6 |
| MT19 | 已有 | 工具结果里的空文字段 | 丢掉（outbound_empty_text_test.go:76-101） |  | messages.rs:151 丢掉 | 一样 |  | 不做 |
| MT20 | 已有 | 工具 parameters 是 null | 补成 object schema（outbound_convert_test.go:1295） |  | write_schema 补上 | 一样 |  | 不做 |
| MT21 | 已有 | thinking 块没有签名；thinking_delta | 块里写 signature:""；delta 里不带 signature（model_json_test.go:11-98） |  | 同样 | 一样 |  | 不做 |
| MT22 | 已有 | 历史里有 apply_patch 这类自定义工具，转给不支持的上游 | 调用和结果整对删掉，保留同条文字（shared/messages_test.go:12-90） |  | custom_tools.rs 改包成函数，历史保留 | 我们更好 |  | 不做 |
| MT23 | 已有 | Chat 客户端的结束块 | 必须带 delta:{}（openai-go 会解析失败）（outbound_stream_delta_test.go:15-140） |  | chat.rs:721 总是写 delta | 一样 |  | 不做 |
| MT24 | 不做 | budget_tokens 是负数或 0 | 400（inbound_test.go:549-737） |  | 不校验 | 做法不同 |  | 不做 |
| MT25 | 错1 | DeepSeek 上游、客户端给原生预算 | 只发 output_config.effort，不发 thinking（thinking_test.go:320-335） |  | 按模型名选 adaptive 或预算，没有 DeepSeek 分支 | 缺 |  | 待定，和 M48 一起 |
| MT26 | 已有 | 流没有 message_stop；或 message_stop 之后才报错 | 前者用量算不可用，后者用量保留（aggregator_test.go:153-215） |  | 有 stop_reason 就算说完，照记用量 | 做法不同（只影响账本） | - | 不做 |
| MT27 | 不做 | Ollama/OpenCode 的 Messages 渠道 | 用 Bearer；没有密钥就不发认证头（outbound_test.go:1847-1920；config_test.go:82-112） |  | 两个认证头都给，渠道要有密钥 | 做法不同 | 缺证据：空密钥渠道能不能建 | 不做 |
| MT28 | 已做 | Claude Code 渠道 | 非 CLI 客户端的工具名加 proxy_，回程不看有没有加过一律剥；user_id 认旧串和 JSON 两种；客户端的头盖过默认值；计费头按是否官方渠道决定删留（claudecode/*_test.go；outbound.go:227-357） |  | 只对官方 Claude 登录账号的生成请求做，非官方客户端才加前缀，回程只剥加过的 | 做法不同：按客户端协议在响应里还原，计费头保留官方登录渠道原有的 | 未接真实账号验证 | 已做（feat/axonhub-client-adaptation，默认关闭） |
| MT29 | 不做 | Bedrock 事件流里的 exception/error 帧 | 报错并带原文（llm/bedrock/stream_test.go） |  | 没有 Bedrock 渠道 | 缺 |  | 不做（随 M53） |
| MT30 | 已有 | tool_use 的参数只放在 content_block_start、没有增量 | 它的流式路径也忽略（outbound_stream.go:186-189）（aggregator_test.go:263 起） |  | call_end 补 {} | 一样 |  | 不做 |

### Chat

**行为（83 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| H1 | 错1 | 别家→Chat 请求：思考强度 | openai/outbound_convert.go:41 一律写 reasoning_effort | TestRequestFromLLM_PreservesReasoningEffort | chat.rs:430-438 只有 OpenAI 推理模型或 quirk reasoning_effort 才写；channels/*.toml 没有一个设它，DeepSeek/Kimi/智谱/OpenRouter 全丢（记损耗） | 缺 | Claude Code、Codex 选的强度对这些上游无效 | 做。先按官方文档确认，再改 channels/{deepseek,openrouter,kimi}.toml；几行 |
| H2 | 错1 | 别家→DeepSeek：开关思考 | deepseek/outbound.go:114-124 发 thinking.type=enabled/disabled，none 时删掉 reasoning_effort | outbound_test “thinking disabled” 组 | chat.rs:434 从不发 thinking；none 在认得强度时改成 low | 缺 | 客户端关了思考仍按上游默认思考，多花钱、变慢 | 做。加一个“思考开关写法”quirk；chat.rs + deepseek.toml，约 15 行 |
| H3 | 错1 | 别家→智谱 GLM：强度 | zai/outbound.go:139-206,287-296 5.2 以下只发 thinking 开关；5.2 起发 reasoning_effort；5.3 不许关，只收 low/high/max | TestResolveZaiThinking、TestNormalizeGLM53Effort、GLM53NoneMapsToLow | chat.rs 同上，全丢 | 缺 | 开关和强度都无效 | 做。与上一条同一套 quirk，约 15 行（模型版本判断要对官方文档） |
| H4 | 错1 | 别家→百炼：关思考 | bailian/outbound.go:66-85 none 改发 enable_thinking=false | TestBailianTransformRequest_ReasoningEffort | 没有百炼渠道和这个写法 | 缺 | 接百炼时关不掉思考 | 待定。与开关 quirk 一起做，几行 |
| H5 | 错1 | 别家→Chat：用户关思考（effort none） | openai 原样发 none | model 转换：thinking.disabled 也折成 none（inbound_convert.go:108） | chat.rs:434 改发 low 并记损耗 | 做法不同 | 支持 none 的 OpenAI 新模型上关不掉 | 待定，查各模型支持值后决定；chat.rs 几行 |
| H6 | 错1 | Chat 进→别家：thinking.type=disabled | openai/inbound_convert.go:108-111 折成 none | DeepSeek 系客户端这样写 | chat.rs:44-48 只读 reasoning_effort/reasoning，thinking 进损耗 | 缺 | 客户端关思考被忽略 | 做。chat.rs 3 行 |
| H7 | 丢1 | 缓存键 prompt_cache_key（Codex/Chat→Chat） | openai/outbound_convert.go:35 原样带过去 | OpenAI 用它做缓存路由 | chat.rs:34-35、responses.rs:34 并进 user，chat.rs:455 写成 user；超 64 字节整个丢 | 缺 | 缓存命中下降，费用上升，不报错 | 做。IR 分开存两项，认得的上游写 prompt_cache_key；ir.rs、chat.rs、responses.rs，约 15 行 |
| H8 | 定4 | 没有缓存键时用会话号补 | openai/outbound_convert.go:48-52 | TestRequestFromLLM_PromptCacheKeyFallbackLength | 没有 | 做法不同 | - | 不做（项目规则：不补造） |
| H9 | 不做 | 超长 user（Claude Code 的 metadata.user_id） | zai/outbound.go:259-267、doubao:183-186 截到 128、短于 6 丢 | GLM 错误 1214；TransformRequest_UserIDLength | chat.rs:370,455 超 64 丢并记损耗 | 做法不同 | 只少一个统计字段 | 不做 |
| H10 | 已有 | max_tokens 与 max_completion_tokens | openai/outbound_convert.go:27-28 原样带 | - | chat.rs:373,424 按推理模型或 quirk 二选一 | 我们更好 | - | 不做 |
| H11 | 已有 | 推理模型的采样参数 | openai 原样发 | - | chat.rs:476-486 只放过 1，其余丢并记 | 我们更好 | - | 不做 |
| H12 | 错1 | Kimi k2.6/k3 固定采样 | moonshot/outbound.go:86-92,131-137 按模型名删 temperature/top_p/两个 penalty | TransformRequest_StripsFixedSamplingParams | chat.rs:476-486 名单不全，以 CT3 和 LiteLLM 为准 | 缺 | Claude Code 带 temperature，请求可能被拒 | 做。quirk 或 models.rs 加名单，约 8 行 |
| H13 | 错1 | Grok 推理模型 | xai/outbound.go:112-143 删 stop 和两个 penalty，grok-4 再删 reasoning_effort | StripsUnsupportedReasoningParams | chat.rs:430-438 名单不全，以 CT4 和 LiteLLM 为准 | 缺 | 带 stop 的请求可能 400 | 做。models.rs + chat.rs 约 6 行 |
| H14 | 错1 | json_schema 输出格式（DeepSeek/Kimi/智谱） | deepseek:105、moonshot:95、zai:242 降成 json_object，丢掉 schema | 各家 ResponseFormat 测试 | chat.rs:442-445 照发 json_schema | 缺 | 结构化输出请求整个 400 | 待定。先确认各家现状；降级要记损耗。quirk + chat.rs 约 8 行 |
| H15 | 已有 | stop / n / 老 functions | openai/model.go:124-161 stop 收字符串或数组 | Stop_MarshalUnmarshal | chat.rs:16-21,39-43 同样收；n>1、functions 直接报错 | 一样 | - | 不做 |
| H16 | 已有 | seed、penalty、logprobs、logit_bias、metadata、store | openai/outbound_convert.go:25-40 Chat→Chat 保留 | - | 同协议原样透传（lib.rs:251-256）；跨协议记损耗 | 一样 | - | 不做 |
| H17 | 已有 | service_tier、verbosity | outbound_convert.go:42,45 原样 | - | chat.rs:449,468-473 按客户端和模型筛 | 我们更好 | - | 不做 |
| H18 | 已有 | stream_options.include_usage | 客户端要才发 | - | chat.rs:457-462 流式默认要用量，quirk 可关 | 我们更好 | - | 不做 |
| H19 | 不做 | 多条 system 合并 | openai/outbound_convert.go:64,114-152 全部合成一条放最前 | Claude Code 数组 system；MergesMultipleSystemMessages；国产网关报 “System message must be at the beginning” | chat.rs:378-383 开头的合成一条；对话中途的改成 user（122-137） | 做法不同 | 都能过校验；我们保住缓存前缀 | 不做 |
| H20 | 已有 | developer 角色 | outbound_convert 保留 developer；mistral/request.go:105 改 system | MergesSystemAndDeveloper | chat.rs:122,380 一律写 system | 我们更好 | - | 不做 |
| H21 | 已有 | 同角色相邻消息 | bailian/outbound.go:90-155 只合并相邻的纯工具调用消息 | 百炼拒收拆开的调用；MergeConsecutiveToolCalls | ir.rs:377-383 所有同角色都合并 | 我们更好 | - | 不做 |
| H22 | 错18 | 空内容的助手消息 | outbound_convert.go:274-285 content 补 "" | llama.cpp 报 Expected content or tool_calls（测试注释 758-823） | chat.rs:312-321 全空则跳过；只有工具调用时写 null | 做法不同 | 严格的兼容网关可能拒收 content:null | 做。chat.rs:318 改成 ""，1 行 |
| H23 | 已有 | Responses 的 input_text/output_text 部件 | outbound_convert.go:399-405 改成 text | NormalizesTextPartTypes | 经 IR 重写，只写 text | 一样 | - | 不做 |
| H24 | 不做 | 内容强制数组（LongCat） | longcat/model.go:25-45 | 纯字符串报 json format error | 没有 | 做法不同 | 接 LongCat 才会出错 | 不做（没有这个渠道） |
| H25 | 丢7 | Codex Desktop 无编号的工具通知 | outbound_convert.go:182-253 转成 user 消息 | IsCodexBootstrapToolName 注释 | pairs.rs 把对不上的结果丢掉并记损耗 | 缺 | Goal、companion 页的启动内容模型看不到 | 待定。先抓一条真实请求确认；pairs.rs 约 10 行 |
| H26 | 已有 | 工具结果里带图 | outbound 把数组原样放 tool 消息 | - | chat.rs:262-295 文字留 tool，图挪到随后的 user | 我们更好 | - | 不做 |
| H27 | 错13 | 文件链接（非 data URL 的文档） | outbound_convert.go:379-391 直接报清楚的错；368 只有 data 才写 file_data | RejectsRegularChatFileURL | chat.rs:241-255 非 data 的文档落到 image_url 分支 | 缺 | PDF 链接被当图片发，上游报看不懂的错或读错 | 做。chat.rs 报错或记损耗，约 6 行 |
| H28 | 不做 | file_id 文件 | outbound_convert.go:362-367 带 file_id | FileRoundTrip | chat.rs:227 只认 file_data，其余记损耗丢掉 | 缺 | 跨协议丢文件 | 不做（file_id 换账号、换上游就无效） |
| H29 | 缺5 | 图片 detail | outbound_convert.go:345 保留 | - | chat.rs:215-225 记损耗丢掉 | 缺 | 高清图按默认档处理 | 待定。ir.rs Media 加字段，约 10 行 |
| H30 | 缺1 | input_audio、video_url | inbound_convert.go:258-270 支持 | VideoURLRoundTrip | chat.rs:232-235 记损耗丢掉 | 缺 | 音视频内容没了 | 不做（编码客户端不用） |
| H31 | 已有 | 非 function 工具进 Chat | outbound_convert.go:81-86 过滤掉 | FiltersResponsesCustomTools | chat.rs:66,351,398-399 custom 包成 function；托管工具报错或丢 | 我们更好 | - | 不做 |
| H32 | 已有 | 空参数 schema | outbound_convert.go:446 原样 | - | chat.rs:349-354 补空对象 schema | 我们更好 | - | 不做 |
| H33 | 已有 | strict | outbound_convert.go:447 原样（含 false） | issue #2504 | chat.rs:404 只写 true | 一样 | - | 不做 |
| H34 | 已有 | 没有工具时的 tool_choice 和 parallel_tool_calls | outbound_convert.go:99-105 两个都删 | 有些上游直接拒收 | 已经包在“有工具才写”里（chat.rs:411 外层），没有问题 | 一样 | 工具被滤光后请求 400 | 做。chat.rs 包一层 if，2 行 |
| H35 | 丢6 | tool_choice allowed_tools | model.go:503-549、outbound_convert.go:425-433 保留模式和子集 | issue #2504（名字变空、限制悄悄解除） | chat.rs:106-112 当成叫 allowed_tools 的工具，lib.rs:197 再改 auto 并记损耗 | 缺 | 限制解除，required 变 auto | 做。读出 mode 和子集，裁工具表；chat.rs 约 15 行 |
| H36 | 错19 | GLM 只支持 auto | zai/outbound.go:275-279 任何 tool_choice 都改 auto | 注释 zai only support auto | chat.rs:411-418 原样发 | 缺 | 强制用工具的请求可能 400 | 待定。quirk；只改 required/指名，none 应删工具；约 6 行 |
| H37 | 已有 | GLM 把 none 也改成 auto | zai/outbound.go:275-279 | 没查到 | 不改 | 它做错了 | 用户禁用工具反而可能被调用 | 不做 |
| H38 | 已有 | 并行工具缺 index（Gemini 兼容端） | openai/tool_call_index.go:32-54 按新 id/name 分配序号 | 注释：并行调用会被并成一个 | chat.rs:620-633,651-653 按 index 加 id 分槽 | 一样 | - | 不做 |
| H39 | 不做 | 流里参数交错、晚到 | aggregator.go:263-296 按 index 累积 | AggregateStreamChunksNonZeroToolCallIndex | flow.rs:217-254 排队输出；关掉后还来参数就报错 | 做法不同 | - | 不做 |
| H40 | 错20 | 百炼工具参数后又补一个 {} | bailian/stream_filter.go:133-153 丢掉多余的 {} | IgnoresRedundantEmptyToolArgs | flow.rs:240-242 同一调用直接接上 | 缺 | 参数变成非法 JSON，工具执行失败 | 待定。chat.rs:634 丢掉完整对象后的 "{}"，3 行 |
| H41 | 已有 | 百炼工具调用后还吐正文 | stream_filter.go:85-130 缓存到结束再发 | DropsTextAfterToolCalls | flow.rs:299-309 参数完整后才放后面的文字 | 一样 | - | 不做 |
| H42 | 已有 | 参数是对象不是字符串（Mistral） | mistral/response.go:87-101 压成字符串 | NormalizesModelLengthObjectToolArgs | chat.rs:636 对象原样接上 | 一样 | - | 不做 |
| H43 | 已做 | 工具 id 是字符串 "null"（Mistral） | mistral/response.go:81-85 删掉 | DropsLiteralNullToolCallID | chat.rs:621 当真编号用 | 缺 | 多个调用编号撞在一起 | 已做（feat/axonhub-parity，只读过代码）：只对 vendor=mistral 把字符串 "null" 当缺失，按 index 重新生成编号，不撞号。consistency.rs 第 22 条 |
| H44 | 已有 | 调用没结果、结果没调用、编号为空 | openai 目录没有配对处理 | - | pairs.rs:15-70 补齐、丢孤儿、补编号 | 我们更好 | - | 不做 |
| H45 | 不做 | 正文里的 XML 工具调用（NanoGPT） | nanogpt/xml_parser.go 解析并容错 | xml_parser_test 13 个 | 没有 | 做法不同 | 接 NanoGPT 时工具调不动 | 不做（靠猜，会把正常文字当调用） |
| H46 | 不做 | 历史思考回传的字段名 | outbound.go:30-42 按厂商选 reasoning_content / reasoning / 不带；OpenRouter、NanoGPT 用 reasoning | 各 ReasoningField 测试 | 只写 reasoning_content | 做法不同 | 有的上游可能收不到历史推理；缺证据：各家文档 | 不做 |
| H47 | 错10 | 哪些模型要回传思考 | outbound.go:184-195 默认全回传 | issue #1654：MiMo 不回传就 400 | carry.rs:12-16 只认 deepseek/kimi/glm- | 缺 | MiMo 带工具第二轮 400 | 做。carry.rs 加 "mimo"，1 行 |
| H48 | 错10 | DeepSeek 开思考时补空 reasoning_content | deepseek/outbound.go:126-131 每条助手消息都补 "" | “fills empty reasoning_content” 测试 | chat.rs:303-306 只给带工具调用的补 | 做法不同 | 无工具的历史消息可能被拒（官方只要求带工具时，没验证） | 待定 |
| H49 | 已有 | 别家的签名/密文 | chat 出站整段带 reasoning | - | carry.rs:20-34 带别家 seal 的思考不带，超 1MB 不带 | 我们更好 | - | 不做 |
| H50 | 错9 | Gemini thought_signature（extra_content） | inbound_convert.go:23-33、outbound_convert.go:464-471 读写；对 OpenAI 官方剥掉 | GeminiToolCallThoughtSignature 系列测试 | chat.rs 读写都没有 | 缺 | 中转站的 Gemini 走 Chat 接口时第二轮工具调用 400 | 做。签名放进 seal，chat.rs + signature.rs 约 25 行 |
| H51 | 不做 | Copilot reasoning_text/opaque | inbound_convert.go:168-171、aggregator.go:230-233 | KeepsLatestReasoningOpaque | 没有 | 缺 | 只影响 Copilot | 不做（没有该渠道） |
| H52 | 已有 | &lt;think> 标签混在正文 | openai 目录没有处理 | - | chat.rs:571-608 拆成思考 | 我们更好 | - | 不做 |
| H53 | 已有 | reasoning_details | openrouter/model.go:113-129 优先于 reasoning；summary 类取 summary | Message_ToOpenAIMessage | chat.rs:611-618 优先 reasoning_content/reasoning，再取 text/summary | 一样 | - | 不做 |
| H54 | 已做 | Mistral 思考块数组 | mistral/response.go:125-188、request.go:274-317 拆出和装回 thinking 块 | PreservesThinkingTextAndUsage | chat.rs:645 text_of 只取 text，thinking 块静默丢 | 缺 | Mistral 推理模型看不到思考 | 已做（feat/axonhub-parity，只读过代码）：上游思考块认三种写法（纯字符串、只有 text 字段的块、type 是 text 的块）；写回助手消息换成 thinking 块加正文块，不写 reasoning_content；关掉回传时只记丢失。见 CT28 |
| H55 | 丢3 | 停止原因 sensitive（智谱） | outbound_convert.go:524-535 改 content_filter | NormalizesSensitiveFinishReason | chat.rs:525-532 落到 End | 缺 | 审核拦截看起来像正常答完，内容为空或半截 | 做。chat.rs 1 行 |
| H56 | 丢3 | 停止原因 model_length（Mistral） | mistral/response.go:45-50 改 length | 同上测试 | chat.rs:530 落到 End | 缺 | 截断当成答完 | 已做（feat/axonhub-parity，只读过代码）：model_length 归成截断（Stop::MaxTokens），chat.rs stop_text，consistency.rs 第 22 条 |
| H57 | 已有 | finish_reason 是空串（Sensenova） | outbound.go:354-363 当 null | 注释 | json.rs:75-77 空串本来就当没有 | 一样 | - | 不做 |
| H58 | 已有 | 用量：缓存读三种写法 | usage.go:108-114 嵌套值和 Kimi 顶层 cached_tokens | 注释 Moonshot | chat.rs:506-509 另加 DeepSeek prompt_cache_hit_tokens；506 行也读 choice.usage | 我们更好 | - | 不做 |
| H59 | 小2 | 用量：顶层 reasoning_tokens（SGLang） | usage.go:94-97 | AggregateStreamChunks_TopLevelReasoningTokens | chat.rs:511 只读嵌套 | 缺 | 推理词元记 0 | 做。chat.rs 1 行 |
| H60 | 小1 | 用量：缓存写 | usage.go:15 字段 write_cached_tokens，回给客户端 | UsageFromLLM | chat.rs:510 读 cache_write_tokens，515-523 不写回 | 缺 | Chat 客户端看不到缓存写 | 做。chat.rs:520 加 1 行（用 cache_write_tokens） |
| H61 | 已有 | 用量：流里尾部全零占位 | aggregator.go:317-337 不覆盖真实值 | 注释和 AccountingProvenance 测试 | ir.rs:367-373 取最大值 | 一样 | - | 不做 |
| H62 | 不做 | 收尾：正常结束但没有 finish_reason | inbound_stream.go:52-58,114-143 有输出且有用量且参数是合法 JSON 才补 | CleanEOF 系列，含 MalformedToolArguments 不算成功 | lib.rs:169-173 直接报断流 | 做法不同 | 省略 [DONE] 和 finish 的上游会被判失败 | 不做（宁可报错） |
| H63 | 错15 | 收尾：有 [DONE] 没有 finish_reason | 合成前校验工具参数 JSON | CleanEOFMalformedToolArgumentsDoesNotSucceed | lib.rs:154-156 直接按成功收尾 | 缺 | 半截工具参数被当成功 | 做。flow.rs finish 前看 open 的 shape.whole()，约 5 行 |
| H64 | 已有 | 空 choices 的杂事件 | outbound.go:365-375 丢掉，保留用量块 | inference-cost 事件 | chat.rs:670-684 没有 choices 就只看 usage | 一样 | - | 不做 |
| H65 | 已有 | xAI 空 delta 事件 | xai/outbound.go:145-217 过滤 | RealXAIEmptyEvent | 空文字不输出（flow.rs:166-169） | 一样 | - | 不做 |
| H66 | 丢4 | 引用 annotations / citations | model.go:195-221,357-358；aggregator.go:87-112,546-555 去重、排序、合标题 | aggregator_citations_test、DistinctAnnotationSpans | chat.rs 响应端完全不读，也不记损耗 | 缺 | 联网搜索的来源静默消失 | 做。至少记损耗（1 行）；要转给客户端约 40 行 |
| H67 | 不做 | refusal | aggregator.go:235-238 保留 refusal 字段 | PreservesRefusal | chat.rs:648-650 当正文；请求侧 214 同样 | 做法不同 | 客户端分不出拒绝 | 不做 |
| H68 | 缺6 | OpenRouter 图像输出 delta.images | openrouter/model.go:131-146 并进内容 | image_test | chat.rs:641-655 不读，不记 | 缺 | 画图模型只剩文字 | 不做（编码客户端用不到），建议记损耗 |
| H69 | 不做 | audio、logprobs 输出 | aggregator.go:240-257,304-307 | PreservesAudio/Logprobs | 不转换 | 缺 | 跨协议拿不到 | 不做 |
| H70 | 丢9 | 流里的错误事件 | outbound.go:380-459 认 error 字段、event:error、data.error，带 type/code/request_id | TransformStreamChunk_StreamErrorEvent | chat.rs:543-546,665-668 只认 error 字段，只取 message | 做法不同 | event:error 但没有顶层 error 时只报“断流” | 待定。chat.rs 认事件名，3 行 |
| H71 | 丢9 | Mistral/FastAPI 错误形状（object=error、detail） | mistral/error.go:63-101,104-161 | SurfacesMistralAndFastAPIStreamErrors | chat.rs:544 认不出 | 缺 | 错误原因丢失 | 已做（feat/axonhub-parity，只读过代码）：没有 error 键时认 object 或 type 是 error、或只有 detail 的正文，detail 支持字符串和数组里的 msg，名为 error 的事件也报原因（H70 的事件名部分），flow.rs code_from 认数字型错误码。见 CT30 |
| H72 | 丢9 | OpenRouter 错误的 metadata.raw | openrouter/outbound.go:498-513 优先用它 | ToLLMError | chat.rs:545 只取 error.message | 缺 | 只看到 Provider returned error | 做。chat.rs（及 rules/told 路径）约 5 行 |
| H73 | 丢2 | 错误的 type、code（如 context_length_exceeded） | inbound.go:256-270 保留并定状态码 | StatuslessContextLengthExceededReturnsBadRequest | chat.rs:823-832 一律 server_error/upstream_error；proxy.rs:1466-1477 只留状态和文字 | 缺 | 客户端靠 code 做的自动压缩、重试判断失效 | 做。chat.rs、flow.fail、proxy.rs，约 20 行 |
| H74 | 已有 | 错误里 code 是数字 | outbound.go:543、mistral/error.go:178 | NVIDIA 返回数字 | 只取 message，不受影响 | 一样 | - | 不做 |
| H75 | 已有 | 非流式整段回复 | openai/aggregator.go:128-568 | aggregator_test 15 个 | chat.rs:688-699,835-874 单独走 body | 一样 | - | 不做 |
| H76 | 不做 | 多 choice | aggregator.go:173-192 按序号分别聚合 | NonZeroChoiceIndex | chat.rs:670 只取第一个；n>1 请求已拒 | 做法不同 | - | 不做 |
| H77 | 已有 | 聚合时坏分块 | aggregator.go:166-169 静默跳过 | - | lib.rs:160 记损耗 event:(not JSON) | 它做错了 | 内容缺了没人知道 | 不做 |
| H78 | 不做 | 空 reasoning_content 保留 | aggregator.go:204-211,431-434 | PreservesEmptyReasoningContent | flow.rs:175 空的不输出；回传时 chat.rs:306 对工具消息补 "" | 做法不同 | - | 不做 |
| H79 | 已有 | Cerebras 不收 store | cerebras/outbound.go:72-74 | 注释 | 跨协议本来不写 store | 一样 | - | 不做 |
| H80 | 已有 | ModelScope 不收 metadata | modelscope/outbound.go:82-84 | 注释 | 跨协议不写 metadata | 一样 | - | 不做 |
| H81 | 已做 | Mistral 字段清理 | mistral/request.go:29-93,171-183,531-563 改 max_tokens、random_seed，删不认的键，temperature=0 时 top_p=1 | request_test 16 个 | 没有 Mistral 渠道；通用兼容会发 user、stream_options | 缺 | 接 Mistral 可能 422 | 已做（feat/axonhub-parity，只读过代码）：同协议直通和跨协议都做，删 user、logit_bias、store、safety_identifier、verbosity、thinking、reasoning_budget、reasoning_summary，max_completion_tokens 改 max_tokens、seed 改 random_seed（已有原名时不重复），temperature=0 时 top_p 写 1，metadata 只留非空字符串、一条不剩去掉，service_tier 只放行 auto、standard_only、priority、fast，渠道可以关掉 stream_options。和 AxonHub 不同：用黑名单删已知不收的键，没有做白名单放行，未知字段仍可能 422；未打真实上游 |
| H82 | 不做 | 豆包 request_id 用时间戳补造 | doubao/outbound.go:190-194 | 没查到 | 没有 | 它做错了 | - | 不做（项目规则：不补造） |
| H83 | 不做 | Vibe 计费标记剥除、伪装官方客户端的部分 | mistral/request.go:565-578；mistral/vibe 模拟器 | 改变计费归属 | 没有 Mistral/Vibe 代码，正文原样过 | 不适用 | - | 不做 |

**测试（40 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| CT1 | 错20 | 百炼：工具调用参数 {"loc":"SF"} 发完后，同一 index 又来一片 "{}"（bailian/stream_filter_test IgnoresRedundantEmptyToolArgs）。期望：第二片清空 | stream_filter.go 记每个调用累计参数，已非空时丢掉单独的 {} | 上游多发一片 | 同 H40，本次复核用例：flow.args 直接拼成 {..}{} | 缺 | 见 H40 | 并入 H40 |
| CT2 | 不做 | 百炼：三段正文、工具调用、正文 "after tool calls"、finish（DropsTextAfterToolCalls）。期望：前三段照常逐片发，后面那段攒到结束再发 | 见过工具调用后缓存正文 | 百炼在调用后还吐字 | 正文排队到参数 JSON 完整后放出（flow.rs queued）；不丢字（顺序可能和 AX 不同） | 做法不同 | 无 | 不做 |
| CT3 | 错1 | Kimi：模型 kimi-k2.7-code、k2.7-code-highspeed、k3.1-pro 带 temperature/top_p/两个 penalty（StripsFixedSamplingParams）。期望：四个都删；kimi-k2-0905-preview、moonshot-v1-8k 保留 | 精确名单 | 这些模型采样参数固定 | 跨协议：temperature/top_p 照写（chat.rs write_sampling 只看是否 OpenAI 推理模型） | 缺 | 可能 400（没验证） | 做。并入 H12，名单见更正 |
| CT4 | 错1 | Grok：grok-3、grok-3-mini、grok-4*（名字含 non-reasoning 的除外）带 stop/penalty；grok-code-fast-1 保留（StripsUnsupportedReasoningParams） | 按名单删 stop 和两个 penalty；只有恰好 grok-4 删 reasoning_effort | 推理模型不收 | stop 照写 | 缺 | 可能 400（没验证） | 做。并入 H13 |
| CT5 | 错1 | DeepSeek：没给强度时（deepseek-reasoner）。期望 thinking.type=enabled，且所有历史助手消息补 reasoning_content ""（Thinking、ReasoningContentFill 六例） | 默认开思考并补空串；none 时发 disabled、不补 | 官方要求回传 | 不发 thinking；只给带工具调用的助手消息补 | 做法不同 | 纯文字历史可能被拒（没验证） | 待定，并入 H48 |
| CT6 | 错1 | GLM-5.3 强度换算：none/minimal/low/未知→low，medium/high→high，xhigh/max→max；5.2：none→关，minimal→low，其余原样；4.x：只发开关（zai/thinking_test） | resolveZaiThinking | 各版本支持的档位不同 | 全丢（chat.rs 只在 quirk/推理模型时写） | 缺 | 强度无效 | 做。并入 H3 |
| CT7 | 错1 | 智谱：模型不是 glm-x.y（如 gpt-4）且带强度。期望 thinking=enabled，删 reasoning_effort（NonGLMStripsReasoningEffort） | 版本解析不出按老模型处理 | 老接口不认该字段 | 不发两个字段（强度为 high 时相当（默认开）；none 时关不掉） | 做法不同 | 同 H3 | 不做单独处理 |
| CT8 | 错1 | 百炼：Chat 进带 reasoning_effort none 和 enable_thinking:true（OpenAIInboundReasoningNone）。期望只出 enable_thinking:false | 以统一强度为准，忽略原生旗标 | 两个字段打架 | 跨协议时不读 enable_thinking（进损耗）；同协议原样透传 | 缺 | 关思考失效 | 待定，并入 H4 |
| CT9 | 不做 | Chat 进：顶层 reasoning_budget、reasoning_summary（inbound_test）。期望带到上游 | 解析后放进统一请求 | AX 自家扩展字段 | chat.rs read 只读 reasoning.max_tokens | 缺 | 预算丢 | 不做（非 OpenAI 标准字段，只有 AX 一家） |
| CT10 | 不做 | Cline 非流式回复包一层 {"success":true,"data":{...choices}}（UnwrapsClineData）。期望剥出 data | 先解 success/data | Cline 私有外壳 | 跨协议：body() 找不到 choices 报 no_choices；同协议原样透传给客户端 | 缺 | Cline 非流式全部失败（流式不受影响，没验证线上形状） | 待定（接 Cline 时做，约 5 行） |
| CT11 | 丢9 | HTTP 200 或流里 {"success":false,"errors":[{"message":"quota exceeded"}]}（UsesErrorsFallback）。期望报错带 quota exceeded | error、errors 都认，数组逐条拼 message | Cline 错误形状 | message_of 只认 error 键：流里当空事件，最后报断流；非流式报 no_choices | 缺 | 真实原因丢失，选路也看不到“额度”字样 | 待定。chat.rs message_of 加 errors，约 5 行 |
| CT12 | 已有 | {"success":false,"error":"model not found"}（字符串） | 同上 | — | message_of 认字符串和对象 | 一样 | — | 不做 |
| CT13 | 已有 | 余额用尽文案（"Insufficient balance..."）但状态 502：改成 402；"balance service unavailable" 保持原状（MapsBalanceExhaustionTo402 / KeepsStatus） | 按明确用尽短语匹配 | 避免 5xx 重试循环 | src/rules.rs:310 已按 "insufficient balance" 归为欠费 | 一样（选路效果），状态码不改 | — | 不做 |
| CT14 | 不做 | Cline：user/system/developer 内容为空 "" 或只有空文本块。期望发 [{"type":"text","text":""}]，助手和 tool 保持 ""（NormalizesOnlyRequiredEmptyContent） | 按角色补空块 | Cline 拒收缺 content | 空内容的用户/系统消息整条不写（content_parts 滤空、write_user 早退） | 做法不同 | 一般无害 | 不做 |
| CT15 | 不做 | Cline 请求加 X-Client-Type: cline-cli（IdentifiesAsClineCLI） | 伪装官方命令行 | 上游按客户端身份区别对待 | 不加 | 做法不同 | — | 不做（伪装客户端身份，也违反不加自己的头） |
| CT16 | 不做 | OpenCode Go：按模型名分协议，deepseek→chat（带 thinking），grok/gpt→responses，minimax/qwen3→messages，其余 chat（TestRouteForModel） | 前缀表 | 不同模型只开不同接口 | 没有 OpenCode 预设，按探测定协议 | 做法不同 | 接 OpenCode 时部分模型可能打错接口 | 加渠道时做 |
| CT17 | 不做 | OpenCode 会话头：客户端没给时生成 uuid（GeneratesSessionHeader） | 依次取 X-Opencode-Session、X-Session-Id、X-Session-Affinity、上下文、随机 | 上游做会话亲和 | 只透传下游带来的 | 做法不同 | — | 不做（项目规则：不补造） |
| CT18 | 已有 | 上游流里 usage 块后又来正文，或尾部全零 usage（AccountingProvenance 9 例） | 标记用量是否可信，零占位不覆盖 | 代理乱序发用量 | ir.rs 取最大值；不区分“可信/不可信”（chat.md H61 读过） | 一样（数值）；我们没有可信标记 | 断流时可能记少 | 不做 |
| CT19 | 丢4 | Perplexity/OpenRouter：顶层 citations 跨多块，去重排序后放回顶层（CitationsTopLevel、WithCitations） | 聚合器合并 | 联网模型来源 | chat.rs 不读 | 缺 | 来源丢失且不记损耗 | 做。并入 H66 |
| CT20 | 丢4 | annotations 放在 choices[].message（和 delta 同时出现）里；url_citation 为 null 或 url 空要跳过（WithAnnotationsInMessage、WithInvalidAnnotations） | 两处都收，过滤无效 | Perplexity 形状 | chat.rs 取 delta 优先，message 里的忽略 | 缺 | 同上 | 并入 H66 |
| CT21 | 已有 | 聚合时一行坏 JSON（invalid JSON chunk）。期望跳过继续 | 静默跳过 | — | 记损耗 event:(not JSON) | 我们更好 | — | 不做 |
| CT22 | 不做 | 流里 refusal 分两片、非流式聚合要保留 refusal 字段（PreservesRefusal） | 保留字段 | 聚合掉了会变成空的成功回复 | 当正文写出，不丢 | 做法不同 | 客户端分不出拒绝 | 不做 |
| CT23 | 不做 | 上游 delta.audio、logprobs（PreservesAudio、Logprobs，含多 choice 交错） | 按 choice 拼接 | — | 不转换、不记损耗 | 缺 | 跨协议拿不到 | 不做（编码客户端不用） |
| CT24 | 丢3 | finish_reason:"safety" 等未知值 | 原样放过（只改 sensitive） | — | 归到 End（它更透明；我们当正常结束） | 缺 | 拦截看起来像答完 | 做。和 H55 一起把 safety 归 content_filter，1 行（依据是常见用法，没查官方文档） |
| CT25 | 丢2 | 流里 event: error，正文 {"error":{"code":"1311","message":..},"request_id":..}（StreamErrorEvent） | 保留 code、request_id | 智谱套餐错误 | 只取 message 再写 server_error/upstream_error | 缺 | 客户端看不到错误码 | 并入 H73 |
| CT26 | 已有 | HTTP 错误 code 是数字（NVIDIA 400 超词元） | 转字符串 | — | 只取 message | 一样 | — | 不做 |
| CT27 | 定6 | /v1/completions 旧补全接口（completion_*.go；DeepSeek 走 /beta 做补全） | 单独一套出入站 | 代码补全(FIM)客户端 | server.rs:146 和 proxy.rs:127 的路径表里没有 /completions | 缺 | FIM 补全插件用不了 | 待定（先看 features.md 要不要） |
| CT28 | 已做 | Mistral：历史助手带 thinking 块数组+closed:true，或只有 reasoning_content；出站换成 thinking 块，不带 reasoning 字段（ThinkingFromInboundNativeBlocks） | 按原始正文还原 | Mistral 只认块 | 写 reasoning_content（仅 carry 模型）；读入时 thinking 类型块进损耗 | 缺 | 多轮思考丢，可能 422（没验证） | 已做（feat/axonhub-parity，只读过代码）：直通和跨协议都写 thinking 块（closed:true）加正文块，不再写 reasoning_content；带原生 thinking 块的整段保留；读入的 thinking 块不再记丢失 |
| CT29 | 已做 | Mistral：name 只留在 tool 消息；developer→system；只放行 safe_prompt、prediction、guardrails、repetition_penalty 等原生字段；metadata 空值删掉（request_test） | 白名单 | 多余字段 422 | 跨协议本来不带这些；同协议原样（部分一样） | 缺 | 接 Mistral 可能 422 | 已做（feat/axonhub-parity，只读过代码）：name 只在 tool 消息保留、developer 改 system、metadata 只留非空字符串（一条不剩整个键去掉，跨协议记损失）；白名单没做，改用 H81 的黑名单；未打真实上游 |
| CT30 | 丢9 | Mistral/FastAPI 错误：{"object":"error","message":{"detail":[{msg}]}}、{"detail":"Invalid API Key"}、数组 detail（TransformError_Bodies 7 例） | 逐层取 msg/type/code/param | 形状多样 | message_of 认不出（HTTP 错误的正文由主程序按原样处理，未验证呈现） | 缺 | 流内错误原因丢 | 已做（feat/axonhub-parity，只读过代码）：这几种形状都取出原因给客户端，见 H71；HTTP 错误正文仍由主程序原样处理，未验证呈现 |
| CT31 | 不做 | OpenRouter / NanoGPT：上游流自带 [DONE] 被滤掉，末尾一律补一个（outbound.go TransformStream） | 过滤再追加 | 统一收尾 | 只在上游给 [DONE] 或说过停止原因时收尾，否则报断流 | 做法不同 | 它的断流可能被当成功（没验证） | 不做 |
| CT32 | 已有 | OpenRouter 流片段同时有 reasoning 和 reasoning_details summary（or-reasoning-summary.chunk.json）。期望思考只出一遍 "**Planning** the" | details 优先 | 同一段两处写 | reasoning_content/reasoning 优先，有就返回 | 一样 | — | 不做 |
| CT33 | 已有 | Cline 回复 reasoning_details 多段。期望 text 全部拼起来 | 拼接 | — | 没有 reasoning 字段时逐段发 text/summary | 一样 | — | 不做 |
| CT34 | 不做 | NanoGPT 正文里 &lt;Write ...>、结束标签写成 &lt;/use_tool>、开标签缺 >、&lt;use_tool name=..>（xml_parser_test 13 例） | 正则解析+容错，id 由名字和参数哈希 | NanoGPT 模型把调用写进正文 | 当正文原样给客户端 | 做法不同 | 接 NanoGPT 时工具不执行 | 不做（同 H45；相同两次调用还会撞 id） |
| CT35 | 不做 | 豆包/智谱 request_id：没给时用时间戳或会话号填 | 补造 | 上游日志关联 | 不写 | 做法不同 | — | 不做（不补造） |
| CT36 | 已有 | assistant 只有思考、没有正文和调用（ReasoningOnlyMessageKeepsContentField）。期望 content:"" | 补空串 | llama.cpp 拒收 | 带思考时写 content ""（write_assistant）；不带思考时整条跳过 | 一样 | — | 不做 |
| CT37 | 错18 | assistant 只有工具调用（ToolCallOnlyMessageKeepsContentField）。期望 content:""，不能是 null 或缺失 | 补 "" | 严格兼容上游只收字符串或数组 | 写 null | 做法不同 | 可能 400（没验证） | 做。并入 H22 |
| CT38 | 不做 | xAI 订阅：请求带 xAI 命令行的版本号、客户端标识、User-Agent（uses_xAI_CLI_responses_identity） | 伪装官方命令行走订阅接口 | 订阅接口认客户端 | 没有这条路 | 做法不同 | — | 不做（伪装客户端身份） |
| CT39 | 已有 | usage.cost 是对象 {"usd":..,"hypercredits":..} 或数字（ObjectShapedUsageCost）。期望不解析失败 | 两种都收 | 某些中转站给对象 | chat.rs usage_of 不读 cost，不会失败 | 一样 | — | 不做 |
| CT40 | 定6 | /alpha/search 搜索请求原样转给 OpenAI 兼容上游，429 错误保留 type/code（alpha_search_test） | 单独一套出入站 | 有客户端用它做联网搜索 | server.rs、proxy.rs 路径表里看到的没有它（只看了这两处路径匹配） | 缺 | 该功能 404（没验证） | 待定（先确认哪个客户端在用） |

### Gemini 与公共部分

**行为（78 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| G1 | 错3 | Gemini客户端→Chat/Responses，结构化输出 | schema 包成 {name,schema}，不加 strict (G/inbound_convert.go:313-324) | 测试 ResponseFormat 一组 | Gemini 读进来固定 strict:true (gemini.rs:58)，chat.rs:365 原样写出 | 做法不同 | 推断：OpenAI strict 要求 additionalProperties:false 且全部 required，一般的 Gemini schema 会 400（未实测） | 做；gemini.rs；1 行 |
| G2 | 错1 | 任意→Gemini，推理档位 | 按模型名单给出可用档位，支持 minimal/medium (S/gemini_thinking.go:57-82,235-245) | 注释：变体能力不按代推断；thinking_outbound_test | Gemini 3 起只写 low/high (gemini.rs:427-429) | 缺 | 3 Flash、3.1 Pro 上 medium 变 high、minimal 变 low，花费和延迟变大 | 做；models.rs+gemini.rs；约 40 行 |
| G3 | 错1 | 任意→Gemini 2.0/1.x、tts、image、认不出的名字 | 不发 thinkingConfig，认不出的记警告 (S/gemini_thinking.go:101-142) | 注释 never guess a budget | 名字含 gemini-2 就发预算，其余发档位 (models.rs:44, gemini.rs:420-429) | 缺 | 2.0 等收到不支持的 thinkingConfig，可能 400 | 做；同上 |
| G4 | 错1 | 任意→2.5，预算上下限 | pro 128-32768，flash 0-24576，flash-lite 512-24576 (S/gemini_thinking.go:61-63) | 模型能力表 | 统一 128-24576 (gemini.rs:19-20,421-423) | 缺 | flash-lite 给 128-511 会超范围；pro 被压到 24576 | 做；并入上一条 |
| G5 | 定5 | Gemini 2.5 强度换预算 | low 1024、medium 8192、high 24576 | shared/gemini_thinking.go | ir.rs 同一组值 | 一致 | 更高档受目标上限约束 | #154 |
| G6 | 已有 | Gemini客户端→别家，thinkingBudget=-1 | 当成 <=1024，折成 low (G/convert.go:394-406) | 没有专门用例 | as_u64 读不出负数，不设强度 (gemini.rs:49) | 它做错了 | 照抄会把“模型自定”变成低强度 | 不做 |
| G7 | 已有 | Gemini客户端→别家，thinkingLevel=minimal | 改成 low (G/inbound_convert.go:79-81) | 注释 consistency | 保留 Minimal (gemini.rs:47) | 我们更好 | - | 不做 |
| G8 | 缺3 | Gemini客户端→别家，includeThoughts | 经 extra_body 保留 (G/inbound_convert.go:328-356) | 注释：只选摘要时强度留给上游默认 | 读时跳过 (gemini.rs:50) | 缺 | 客户端要求不给思考时仍可能收到 | 待定；gemini.rs、ir.rs；约 10 行 |
| G9 | 缺4 | 任意→Gemini，采样惩罚和 seed | presence/frequency penalty、seed 透传 (G/outbound_convert.go:50-63) | generation config 用例 | IR 没有这三项 (ir.rs:13-35)，丢弃并进丢失报告 | 缺 | Chat↔Gemini 失去可复现和惩罚 | 做（低优先）；ir/chat/gemini；约 20 行 |
| G10 | 已有 | Chat→Gemini，max_tokens/stop | MaxTokens 优先于 MaxCompletionTokens (G/outbound_convert.go:32-73) | max_completion_tokens 用例 | max_tokens、stopSequences (gemini.rs:405-415) | 一样 | - | 不做 |
| G11 | 不做 | 任意→Gemini，多候选 | 支持 candidates 多项 (G/outbound_convert.go:616) | - | candidateCount>1 直接拒绝 (gemini.rs:35-37) | 做法不同 | 多候选请求失败（少见） | 不做 |
| G12 | 已有 | Gemini客户端，cachedContent | 结构体有字段，转换时不带走 (G/model.go:29) | - | 明确拒绝 (gemini.rs:30-32) | 我们更好 | - | 不做 |
| G13 | 已有 | Gemini客户端，snake_case 写法 | 收 system_instruction、inline_data、mime_type、google_search 等 (G/model.go:32-249) | inbound_alias_test、snake_case 用例 | either() 两种都收 (gemini.rs:23)；工具种类键不影响 | 一样 | - | 不做 |
| G14 | 已有 | 任意→Gemini，system/developer | 全部并进 systemInstruction，多段 (G/outbound_convert.go:124-137) | issue #2505 测试 | 并成一段，空行分隔 (gemini.rs:328-334) | 一样 | - | 不做 |
| G15 | 错12 | 任意→Gemini，只有 system 没有对话 | 本地报清楚的错 (G/outbound.go:172-179) | outbound_issue2505_test | 照发空 contents (gemini.rs:338-350) | 缺 | 上游回一个看不懂的 400 | 做；gemini.rs 或 lib.rs；几行 |
| G16 | 已有 | Claude Code 等，对话中途的系统消息 | 只对 claude-cli 把中途 system 降为 user (pipeline/cc/system_messages.go:36-98) | 保住前缀缓存 | 对所有客户端留在原位当 user (chat.rs:131-136, responses.rs:135-144) | 我们更好 | - | 不做 |
| G17 | 不做 | 任意→Gemini，同角色相邻消息 | 只合并连续的工具结果 (G/outbound_convert.go:141-146) | MultipleToolMessages 用例 | 同角色一律合并 (ir.rs:377) | 做法不同 | - | 不做 |
| G18 | 已有 | 任意→Gemini，空文字和空消息 | 空文字跳过，没有 part 的消息丢掉 (G/outbound_convert.go:286,398) | outbound_empty_text_test | 同样跳过 (gemini.rs:281,342) | 一样 | - | 不做 |
| G19 | 错13 | 任意→Gemini，远程 URL 的 mimeType | 按声明或扩展名推断后写 fileData.mimeType (G/image_mime.go:12-33, G/convert.go:151-240) | filedata_mimetype_test（Vertex 要类型） | fileData 只写 fileUri (gemini.rs:262) | 缺 | 上游可能拒绝或认错类型（未实测） | 做；gemini.rs、ir.rs Source::Url 带类型；约 30 行 |
| G20 | 错13 | Gemini客户端→别家，fileData 没给 mimeType | 按扩展名分文档/视频/音频/图 (G/inbound_convert.go:432-473) | 同上 | 见 GT2 | 缺 | PDF 链接被当图片发，上游报错 | 做；gemini.rs；几行 |
| G21 | 缺1 | Gemini客户端→别家，音频和视频 | 分成 input_audio、video_url (G/inbound_convert.go:404-420) | AudioInput、VideoFileData 用例 | 见 GT1 | 缺 | 音视频当文件发，可能被拒 | 待定；先核对 chat.rs |
| G22 | 已有 | 任意→Gemini，工具结果里的图片 | 工具结果只转文字 (G/outbound_convert.go:439-469) | - | 图片排在所有结果后面 (gemini.rs:318-322) | 我们更好 | - | 不做 |
| G23 | 已有 | 任意→Gemini，参数 schema | 用 parametersJsonSchema 原样发，不清洗 (G/outbound_convert.go:174-178) | tools-jsonschema testdata | 同样原样发，空的补 object (gemini.rs:376, chat.rs:349-355) | 一样 | - | 不做 |
| G24 | 错11 | Gemini客户端→别家，大写类型 | 只改 schema 节点的 type (G/inbound_convert.go:147-160) | 注释 gemini sdk use UPPER case | lower() 递归整棵树，default/enum/example 里的 type 值也被改 (gemini.rs:133-145) | 做法不同 | 示例或默认值数据被悄悄改小写 | 做；gemini.rs；约 15 行 |
| G25 | 错11 | Gemini客户端→别家，引号里的整数 | minItems:"1" 等改成数字 (G/inbound_convert.go:763-810) | ToolSchemaQuotedIntegers 测试（proto3 int64 写成字符串） | 没有 (gemini.rs:127-145) | 缺 | OpenAI/Claude 按 JSON Schema 拒绝整个请求 | 做；并入上一条 |
| G26 | 缺2 | 任意→Gemini，strict 工具 | 有 strict 就用 mode=VALIDATED (G/outbound_convert.go:219-227,246-253) | strict_test | 记丢失 (gemini.rs:378-380) | 缺 | 工具参数不受约束 | 做；gemini.rs；约 6 行 |
| G27 | 丢5 | Gemini客户端，mode=VALIDATED 或未知 | 当 auto (G/convert.go:347-348) | - | 得到 None，不记丢失 (gemini.rs:84-95) | 做法不同 | 约束无声消失 | 做；记一条丢失或置 strict |
| G28 | 丢6 | Gemini客户端→别家，ANY+多个 allowedFunctionNames | 转 allowed_tools 保住子集 (G/convert.go:336-344) | #2504 同类问题（openai 侧测试） | Required，记丢失 (gemini.rs:87-92) | 缺 | 模型可能调用名单外的工具 | 待定；ir.rs Choice 加子集 |
| G29 | 已有 | 任意→Gemini，tool_choice auto/none/required/指定 | AUTO/NONE/ANY+名单 (G/convert.go:354-391) | tool choice 用例 | 相同 (gemini.rs:385-401) | 一样 | - | 不做 |
| G30 | 已有 | 任意→Gemini，parallel=false | Gemini 路径没有处理 | - | 记丢失 (gemini.rs:353) | 一样 | - | 不做 |
| G31 | 定3 | 任意→Gemini，联网搜索/代码执行/URL 读取 | web_search↔googleSearch，codeExecution、urlContext 透传 (G/outbound_convert.go:187-203, G/inbound_convert.go:186-216) | google_search 一组用例 | 默认是丢掉搜索工具并记一笔（plugins/translate/plugin.toml:124-127），不是拒绝请求 | 缺 | 带联网搜索的客户端转到 Gemini 默认直接失败 | 做；ir.rs 加 Hosted、各读写；约 60 行 |
| G32 | 不做 | 任意→Gemini，工具调用和结果编号 | functionCall/Response 带 id (G/outbound_convert.go:357-366,459) | - | 写给 Gemini 不带 id，靠名字和次序 (gemini.rs:289-304, pairs.rs:29-60) | 做法不同 | 官方按名字配对时无影响 | 不做 |
| G33 | 已有 | Gemini客户端，结果没带 id | 取最近一个同名调用 (G/inbound_convert.go:739-756) | - | 取最早未回答的同名调用 (gemini.rs:165-172) | 我们更好 | - | 不做（它并行同名时会配错） |
| G34 | 已有 | Gemini→任意，上游没给调用 id | 补随机 tc_ (G/outbound_convert.go:710-712) | function call without ID 用例 | 写出时补 (flow.rs:377-380,445) | 一样 | - | 不做 |
| G35 | 不做 | 任意→Gemini，工具结果形状 | JSON 对象原样放 response，否则包 result (G/outbound_convert.go:439-449) | tool message 用例 | 一律 output 或 error 字符串 (gemini.rs:301-304) | 做法不同 | 结构化结果变字符串，模型仍能读 | 不做 |
| G36 | 已有 | 任意→Gemini，结果里有 $ref | 整个改成字符串 (G/outbound_convert.go:407-449) | JSONSchemaRef 测试：Gemini 把 $ref 当媒体指针会拒绝 | 本来就是字符串 (gemini.rs:303) | 一样 | - | 不做 |
| G37 | 丢8 | 任意→Gemini，历史里的残缺参数 | 解析失败得到空参数，错误被忽略 (G/outbound_convert.go:353-355) | - | 换成 {}，不记丢失 (gemini.rs:294, messages.rs:299-303) | 做法不同 | 模型看到的历史和实际不符，且无记录 | 做；记丢失 |
| G38 | 丢8 | 任意→Gemini客户端，流式参数残缺 | 攒到是合法 JSON 才发；结束时用 SafeJSON 修补；没名字不发 (G/inbound_stream.go:231-289) | AggregatesToolCallArguments 测试 | 会丢坏参数，但 finishReason 仍是 MAX_TOKENS，客户端看得出被截断 | 缺 | 被 MaxTokens 截断时客户端拿空参数执行工具，无任何提示 | 做；报错或保留并记丢失；约 10 行 |
| G39 | 不做 | 任意→Vertex | 清掉 functionCall/Response 的 id (G/outbound.go:181-184,358-372) | ClearFunctionIDsForVertexAI 测试 | 转换路径本来不写 id；同协议直通不清 (signature.rs:193)；未见 Vertex 渠道 | 缺 | 直接接 Vertex 时带 id 的客户端请求被拒 | 待定；做 Vertex 渠道时加 |
| G40 | 已有 | 任意→Gemini 3，别家发起的工具调用没签名 | 填固定占位值 context_engineering…，挂在首个调用或末段 (G/outbound_convert.go:377-396, G/thinking_signature.go:10) | Google 迁移文档链接 | 首个调用填 skip_thought_signature_validator，仅非 2.x (gemini.rs:270,297-299) | 一样 | - | 不做 |
| G41 | 已有 | Claude/Chat客户端→Gemini，签名挂哪段 | 消息级签名总挂第一个 functionCall (G/outbound_convert.go:389-394) | Gemini 3 只认首个调用上的签名 | 正常路径上签名挂得对 | 一样 | 若客户端把 文字 排在思考和调用之间，调用没签名，推断会 400 | 待定；先写用例验证 |
| G42 | 已有 | 任意→Gemini，别家签名 | 按内容形状猜厂商 (S/gemini.go:19-29) | shared/gemini_test | 按 elaina:厂商 标记认 (signature.rs:47-70,79) | 我们更好 | - | 不做 |
| G43 | 不做 | 任意→Gemini客户端，签名 | 写回 thoughtSignature，单独的签名段保留 (G/inbound_convert.go:711-718, G/model.go:82-97) | signature_replay_test（线上请求编号 396937-9） | 不给签名 (gemini.rs:629-630, signature.rs:29-31) | 做法不同 | Gemini 客户端接 Claude 上游做多轮工具时推理接不上 | 待定（我们有理由：关插件后标记去不掉） |
| G44 | 已有 | Gemini→任意，独立签名段/签名先于调用 | 流里缓存签名等工具调用 (G/inbound_stream.go:185-192) | CarriesReasoningOpaqueOntoToolCall | flow.seal 在调用前封块 (gemini.rs:487-488)，写回空文字段 (gemini.rs:312-317) | 一样 | - | 不做 |
| G45 | 丢3 | Gemini→任意，停止原因 | 安全类含 LANGUAGE、IMAGE_PROHIBITED_CONTENT、IMAGE_RECITATION 归 content_filter (G/convert.go:101-112) | FinishReasons 用例 | 这三个归正常结束 (gemini.rs:522-533) | 缺 | 被拦的回复看起来像正常说完 | 做；gemini.rs；1 行 |
| G46 | 已有 | Gemini→任意，MALFORMED_FUNCTION_CALL | 当 stop (G/convert.go:111-112) | - | 报错 (gemini.rs:529-531) | 我们更好 | - | 不做 |
| G47 | 已有 | Gemini→任意，有工具调用但 STOP 晚到 | 按候选记住调过工具 (G/outbound_stream.go:92-102) | 注释：finishReason 可能在后一块 | flow.called (flow.rs:345-348) | 一样 | - | 不做 |
| G48 | 已有 | Gemini→任意，promptFeedback 拦截 | 转换里不读，得到空回复 (G/outbound_convert.go:591-636) | - | 报出原因 (gemini.rs:511-513) | 我们更好 | - | 不做 |
| G49 | 丢2 | Gemini→任意，流中途的 error 块 | 转成带状态码的错误 (G/outbound_stream.go:65-70,109-131) | 注释 | 见 GT6 | 缺 | - | 不做 |
| G50 | 丢2 | 任意→Gemini客户端，错误 | 保留状态和类型 (G/outbound.go:316-346) | - | 固定 502 INTERNAL (gemini.rs:658-665) | 做法不同 | 客户端分不清限流和故障，重试策略错 | 做（低优先）；传状态码 |
| G51 | 已有 | Gemini→任意，流没有 finishReason 就断 | 聚合补 STOP，仅标记 Completed=false (G/aggregator.go:219-224) | - | 报未完成 (lib.rs:169-173) | 我们更好 | - | 不做 |
| G52 | 已有 | Gemini→任意，非流式聚合次序 | 按 思考、文字、工具、图 重排 (G/aggregator.go:168-216) | aggregator_test | Collector 按到达次序 (flow.rs:419-457) | 我们更好 | - | 不做 |
| G53 | 已有 | Gemini→任意，responseId 只在部分块 | 整条流固定一个 (G/outbound_stream.go:78-86) | 注释 | start 只生效一次 (flow.rs:159-164) | 一样 | - | 不做 |
| G54 | 已有 | Gemini→任意，用量 | 输入含工具 token，输出=候选+思考，缓存读单列 (G/convert.go:410-453) | CacheHitCalculation（用户报过缓存命中算错）、ToolUsePromptTokens | 相同 (gemini.rs:444-453, src/parse.rs:642-658) | 一样 | - | 不做 |
| G55 | 已有 | 任意→Gemini客户端，用量 | 候选=输出-推理 (G/convert.go:474-516) | BidirectionalConsistency | 相同 (gemini.rs:455-462) | 一样 | - | 不做 |
| G56 | 不做 | Gemini↔任意，分模态用量 | 透传 promptTokensDetails 等 (G/convert.go:435-515) | - | 没有 (gemini.rs:444) | 缺 | 看不到图片/音频各用多少 | 不做 |
| G57 | 丢4 | Gemini→任意，联网引用 | grounding/citation 转 url_citation，回给 Gemini 时还原 (G/outbound_convert.go:509-587, G/inbound_convert.go:537-563) | GroundingMetadata 一组、CitationMetadataFallback | 不读，也不记丢失 (gemini.rs:505-535) | 缺 | 来源链接无声消失 | 做；先记丢失，再做映射；约 50 行 |
| G58 | 丢4 | 任意→Gemini客户端，只有引用没内容的块 | 照样发出 (G/inbound_stream.go:155-171,307) | KeepsCitationOnlyChunks | 没有引用概念 (ir.rs) | 缺 | 同上 | 并入上一条 |
| G59 | 缺6 | Gemini→任意，回复里的图片等 inlineData | 转成图片/文档内容 (G/outbound_convert.go:675-696) | GeminiImageResponse 测试 | 记丢失，不转 (gemini.rs:496-500) | 缺 | 出图模型经转换拿不到图 | 待定 |
| G60 | 已有 | Gemini客户端，responseModalities/imageConfig/safetySettings→别家 | 放元数据，回 Gemini 时还原 (G/outbound_convert.go:96-99,229-241) | SafetySettings/ImageConfig 测试 | 记丢失 (gemini.rs:61,97) | 一样 | 目标是别家，本来带不过去 | 不做 |
| G61 | 已有 | Gemini 上游流结束 | 追加内部 DONE (G/outbound_stream.go:32) | Gemini 没有 [DONE] | END 且说过停因就收尾 (lib.rs:168-172) | 一样 | - | 不做 |
| G62 | 不做 | 任意→Vertex，地址和凭证 | /v1/publishers/google/models/…，地址和凭证按请求成对选 (G/outbound.go:122-139,261-267) | vertex_base_url_test | 未见 Vertex 渠道 (channels/gemini.toml) | 缺 | 用不了 Vertex | 待定（功能问题，不是转换细节） |
| G63 | 错9 | Chat→Gemini 的 OpenAI 兼容端点，签名 | tool_calls[].extra_content.google.thought_signature 回传，别家签名删掉 (G/openai/outbound.go:374-460) | openai/outbound_test | 全仓库 rg extra_content 无结果 | 缺 | Gemini 3 多轮工具推断会 400 | 做；chat.rs；约 30 行 |
| G64 | 缺7 | 同上，thinking_config | extra_body.google.thinking_config，且去掉 reasoning_effort (G/openai/outbound.go:244-280) | 注释：端点拒绝两者同时出现 | 只写 reasoning_effort；客户端 extra_body 记丢失（按 chat.rs:85 的 rest） | 做法不同 | 拿不到思考摘要 | 待定 |
| G65 | 已有 | 同上，metadata 和 Google 原生工具 | 删 metadata；滤掉原生工具，滤空时清 tool_choice (G/openai/outbound.go:311-332) | 注释：端点不收 metadata | 原生工具按 hosted 处理，settle_choice 清选择 (lib.rs:191-201)；metadata 不转写 | 一样 | - | 不做 |
| G66 | 丢9 | 同上，错误正文是数组 | 认 [{"error":…}] (G/openai/outbound.go:483-498) | 注释 | message_of 只认对象 (chat.rs:543-545)；缺证据：核心解析要假上游试 | 缺 | 错误原因可能丢失 | 待定 |
| G67 | 已有 | 同上，流里工具调用没有 index | 按 id 和上一个调用补序号 | G/openai/stream_test（并行调用无 index） | 缺 index 用数组下标，id 不同开新槽 (chat.rs:620-627,652) | 一样 | - | 不做 |
| G68 | 不做 | 任意→Antigravity，请求外壳 | 包 project/model/request，回复解 response (antigravity/transformer.go:236,501-523,594-617) | transformer_test | 只解回复外壳 (gemini.rs:507)，不会包请求 | 缺 | 不能把 Antigravity 当上游 | 不做（依赖伪装客户端身份） |
| G69 | 不做 | 任意→Antigravity，客户端身份 | 删下游头，换成自设 UA、客户端头、X-Opencode-Tools-Debug (antigravity/transformer.go:175-249) | 注释 license error #3501 注：#3501 只是源码注释里的编号，在 GitHub 上没找到。 | 不加自己的头 | 做法不同 | - | 不做（伪造身份，违反项目规则） |
| G70 | 不做 | 任意→Antigravity，系统提示词 | 前置固定身份提示词并设 role=user，另加“别猜工具参数” (antigravity/transformer.go:430-456) | 注释：兼容 CLIProxy | 不注入 | 做法不同 | - | 不做（伪造身份、改用户提示词） |
| G71 | 不做 | 任意→Antigravity，schema 清洗 | $ref→描述、const→enum、合并 allOf、压平 anyOf、类型数组取首个、约束挪进描述、空对象补占位参数、类型转大写 (antigravity/sanitizer.go:12-105) | sanitizer_test、uppercase_test | Gemini 路径原样发 | 缺 | 只影响只收旧 Schema 的端点 | 不做；若某中转只收 parameters，再按 quirk 做 |
| G72 | 已有 | 清洗里的可空字段 | 从 required 里删掉时按描述含 "nullable" 判断 (antigravity/sanitizer.go:505-545) | - | 没有清洗 | 它做错了 | 照抄会把描述里提到 nullable 的必填项删掉 | 不做 |
| G73 | 不做 | 任意→Antigravity，工具模式和模型名 | 有工具强制 VALIDATED；Claude 删历史思考；模型名加档位后缀，Gemini 3 默认 low (antigravity/transformer.go:301-348,417-477) | router/transformer 测试 | 没有 | 缺 | 同上 | 不做 |
| G74 | 小4 | 任意，空回复重试 | 思考、签名、拒绝、content_filter 都算有内容 (pipeline/empty_response.go:31-167) | empty_response*_test：被审查拦下的不该重试 | 核心有 retry_empty (src/proxy.rs:918-936)；Gemini 只认文字/调用/图等 (src/tap.rs:288-289,377-384) | 做法不同 | SAFETY 且无正文的回复可能被重试（未验证） | 待定；src/tap.rs |
| G75 | 已有 | 任意流式，首事件超时和重试前缓存上限 | 超时可换渠道；缓存上限 1024 条/8MiB (pipeline/stream.go:31-35,200-301) | response_timeout_test | 首包和流超时按渠道设 | 一样 | - | 不做 |
| G76 | 错1 | 任意，输出上限 | 按渠道默认值补并压低 max_tokens (pipeline/maxtoken/max_token.go:12-22) | max_token_test | 只在写 Messages 时补默认 (messages.rs:325)，不压低 | 缺 | 超过上游上限时 400 | 待定 |
| G77 | 错1 | 任意，渠道级强度映射 | reasoning_effort 按渠道表替换 (llm/reasoning.go:22-34) | - | src/rules.rs 里 rg effort 无结果，别处未查全 | 缺 | 某些上游不认 xhigh 等 | 待定 |
| G78 | 已有 | 任意↔任意，缓存标记模型 | 只有 type、ttl (llm/cache.go:5-8) | - | 保留原文带 ttl，Messages 至多 4 个 (ir.rs:50-56, lib.rs:267-271) | 一样 | Gemini 是隐式缓存，不需要标记 | 不做 |

**测试（52 条）**

| 编号 | 归到 | 场景 | AxonHub 怎么做 | 为什么 | 我们现在 | 差距 | 不做会怎样 | 笔记里的建议 |
|---|---|---|---|---|---|---|---|---|
| GT1 | 缺1 | Chat 客户端发 input_audio 或 video_url（outbound_convert_test: audio input、VideoURL、RemoteAudio） | wav base64 → Gemini inlineData audio/wav；远程音视频 → fileData 带 mimeType | 多模态输入要带到上游 | chat.rs:205-236 只认 text/refusal/image_url/带 file_data 的 file，其余记丢失后丢掉 | 缺 | 模型收不到音频和视频，回答像没看见 | 做；chat.rs、ir.rs 的 Media 带 mime；约 30 行 |
| GT2 | 错13 | Gemini 客户端 fileData 声明了 application/pdf 或 video，URL 形式，转 Chat（filedata_mimetype_test、inbound_convert_test: VideoFileData） | 按类型分成 document、video_url、input_audio | 同上 | gemini.rs:227-231 丢掉 mimeType；chat.rs write_media 对任何 URL 都写 image_url | 缺 | PDF、视频链接被当图片发，推断上游报错（未实测） | 做；并入上一条和 G19；Source::Url 保留 mime |
| GT3 | 缺7 | Chat 客户端用 extra_body.google.thinking_config 指定思考（thinking_outbound_test、outbound_test: ExtraBody 一组） | thinking_level、thinking_budget（数字或字符串）优先于 reasoning_effort；只给 include_thoughts 时保留原强度 | Google 兼容层的写法，客户端在用 | chat.rs 不读 extra_body，记丢失 | 缺 | 客户端设的预算无效 | 待定；chat.rs；约 20 行 |
| GT4 | 不做 | 历史里别家或 Claude 的思考文字发给 Gemini（outbound_convert_test testdata: thinking request） | 思考文字写成 thought:true 的 part | 保留上下文 | gemini.rs:274-280 没有本家签名就丢并记丢失；有本家签名也只发签名不发文字 | 做法不同 | 模型看不到以前的思考；好处是不把别家思考喂给它 | 不做 |
| GT5 | 定5 | Gemini 预算换强度 | AxonHub Gemini 单独分档 | 1024、8192 | 统一用 5000、15000、30000 | 不同 | 同一预算跨来源得到相同强度，2048 对应 low | #154 |
| GT6 | 丢2 | 上游流中途发 error 块 503 UNAVAILABLE（outbound_stream_test: ErrorChunk） | 保留状态码 503、status、message，流以错误结束 | 客户端要按状态决定重试 | gemini.rs:508-509 只取 message，flow.fail 只带文字（flow.rs:354） | 缺 | 限流和过载在客户端看来是一样的错误 | 做（低优先）；flow.fail 带状态码 |
| GT7 | 小10 | 上游回多个候选（outbound_stream_test: PreservesMultipartThoughts） | 每个候选各自输出并各记结束原因 | 协议允许 | gemini.rs:518 只取第一个，不记丢失。客户端 n 大于 1 已在入口拒绝 (chat.rs:16) | 做法不同 | 正常请求不会有多候选 | 不做；加一条丢失记录即可 |
| GT8 | 不做 | 流开头只有元数据、还没有正文时断流（pipeline_retry_test: KeepsMetadataPrivate、FailsClosedAtPreCommitBufferLimit） | 有重试预算时一直扣着，直到出正文；超过 1024 条或 8 MiB 直接报错且不重试；64 条空事件之后出正文仍能换渠道 | 先放出去就不能重试了 | 扣 64 条或 256 KiB 就提交 | 做法不同 | 少一次换路机会 | 不做 |
| GT9 | 已有 | 终止事件发出后上游读失败 unexpected EOF（responses_disconnect_after_completed_test、responses_truncated_upstream_test） | 当正常结束，不向客户端报错，也不补第二个终止事件 | SDK 会因尾部错误判整轮失败 | 终态后读出错按成功（relay.rs） | 一样 | - | 不做 |
| GT10 | 不做 | 响应事件超过单事件大小上限（pipeline_retry_test: StreamEventTooLarge） | 不重试、不换渠道，关闭上游 | 换渠道也会一样 | 超限只截断日志，原字节照转 | 我们更好 | 缺证据：超过 16 MiB 时的行为 | 不做 |
| GT11 | 不做 | 非流式超时按渠道覆盖（response_timeout_test） | 渠道可单独覆盖流首包和非流式超时，0 表示关掉 | 慢渠道和快渠道不同 | 首包和流超时能按渠道改，非流式固定 600 秒 | 缺（小） | 超过 600 秒才失败 | 不做 |
| GT12 | 不做 | Antigravity 请求外壳的固定字段（antigravity/envelope.go） | 带 requestType=agent、userAgent=antigravity、agent-前缀的请求号 | 让后端当成官方客户端 | 不做 | 缺 | - | 不做（伪造客户端身份） |
| GT13 | 已有 | 工具结果只有调用编号没有名字（outbound_convert_test: finds name from previous function call by ID） | 按编号从历史调用里找名字；显式名字优先 | Gemini 按名字配对 | pairs.rs 配对时用调用的名字覆盖结果名字 | 一样 | - | 不做 |
| GT14 | 已有 | 并行工具结果（MultipleToolMessages） | 两条 tool 消息并进一个 user content，次序 weather、news | Gemini 要求成对 | pairs.rs 收拢结果，gemini.rs 写进同一轮 | 一样 | - | 不做 |
| GT15 | 已有 | 并行工具调用只有首个带签名（inbound_convert_test、outbound_convert_test: ThoughtSignature 一组） | 首个调用带签名或占位值，其余不带 | Gemini 3 只认首个 | 本家签名挂在思考后的第一个非思考段（见 G41）；别家调用只给首个占位值 | 一样 | - | 不做 |
| GT16 | 不做 | 对象形 tool 结果（tool message with JSON content / non-JSON） | JSON 对象原样作 response，纯文字包进 result | - | 一律 output 或 error 字符串 (gemini.rs:301-304)，见 G35 | 做法不同 | - | 不做 |
| GT17 | 已有 | 结果里含 $ref 或只含 $defs（JSONSchemaRef、DefsWithoutRef；AxonHub 提交 #2972，修 #2854） | 含 $ref 时整个改成字符串，只有 $defs 时保持对象 | Gemini 把 $ref 当媒体指针回 400 | 本来就是字符串，见 G36 | 一样 | - | 不做 |
| GT18 | 已有 | response_format 带 OpenAI 外壳 name/schema（ResponseFormat 一组） | 只把内层 schema 写进 responseJsonSchema，外壳名字不带 | - | chat.rs 读出 schema，gemini.rs:437-440 写内层 | 一样 | - | 不做 |
| GT19 | 已有 | 工具 schema 用 const/enum（outbound_convert_parameters_test） | 走 parametersJsonSchema，原样保留 | 旧 parameters 字段丢 const | gemini.rs:376 原样发 | 一样 | - | 不做 |
| GT20 | 不做 | 快照式 camelCase 与 snake_case 同时给（inbound_alias_test） | camelCase 优先；camelCase 是空串时回退 snake_case；类型不对报错 | 两种 SDK 都在用 | either() 先取 camelCase (gemini.rs:23-24)；空串不回退；类型不对多数静默忽略 | 做法不同 | mimeType 给空串时按默认类型处理；坏字段不报错 | 不做 |
| GT21 | 错12 | 只有 developer 消息（outbound_issue2505_test，issue #2505 已关闭） | 本地返回无效请求 | Gemini 要求 contents 非空 | 照发空 contents，见 G15 | 缺 | 上游回 400 | 做（已在 G15） |
| GT22 | 已有 | 空文字段挨着图片（outbound_empty_text_test） | 丢掉空段 | 空 part 序列化成 {} 会被拒 | gemini.rs:281 跳过 | 一样 | - | 不做 |
| GT23 | 不做 | 尾部签名随 stop 到达、没有工具调用（signature_replay_test；inbound_stream_test: FinishOnlyChunk） | 发 text 为空字符串加签名的段，聚合后仍在原位，下一轮能回传 | 不写 text 键的空段会丢 | 写给 Gemini 客户端不带签名，回上游补占位值 | 做法不同 | - | 不做 |
| GT24 | 不做 | 签名前缀识别（shared/gemini_test） | protobuf 形状的 base64 认作 Gemini，gAAA、Eq 开头和未知形状拒绝 | 不把别家签名发给 Gemini | 按 elaina:厂商标记认，见 G42 | 做法不同 | - | 不做 |
| GT25 | 错1 | Gemini 3 按型号给档位和预算上下限（thinking_outbound_test） | 3-pro 只有 low/high；3-flash 有 minimal；2.5-pro 128 到 32768；flash-lite 最低 512；2.0、1.5、tts、未知型号什么都不发；预算 -1 在 2.5 保留 | 不猜能力 | 2.x 一律预算 128 到 24576，其余 low/high (gemini.rs:416-433)，见 G2-G4 | 缺 | 见 G2-G4 | 做（已在 G2） |
| GT26 | 缺2 | strict 工具与 tool_choice 组合（strict_test） | 缺省和 auto → VALIDATED；required、点名仍 ANY；none 仍 NONE；非 strict 不引入模式；strict 的原生工具不触发 | Gemini 的校验是整个请求级 | 记丢失 (gemini.rs:378-380)，见 G26 | 缺 | 参数不受约束 | 做（已在 G26） |
| GT27 | 错11 | 引号整数 minItems:"1" 等（ToolSchemaQuotedIntegers；提交 #3175） | minProperties、minItems、maxItems、minLength、maxLength 改成数字；属性名叫 minItems 的和 default:"3" 不动 | proto3 int64 在 JSON 里是字符串 | lower() 不处理 (gemini.rs:133-145)，见 G25 | 缺 | 别家上游拒收 | 做（已在 G25） |
| GT28 | 丢4 | 只带引用、没有正文的流块（KeepsCitationOnlyChunks；提交 #3201） | 照样发出，聚合结果保留 groundingMetadata | Gemini 常把引用放在单独的块 | 不读引用，见 G57、G58 | 缺 | 来源丢失 | 做（已在 G57） |
| GT29 | 丢4 | 引用双向映射（CitationMetadata、GroundingMetadata 一组、integraion_test: GroundingRoundTrip） | chunk+support 或 citation → url_citation，带起止位置；回 Gemini 时有原 metadata 优先用原的，否则用注解拼 citationMetadata | - | 全部不读，chat.rs:156 读 Chat 历史时也跳过 annotations | 缺 | 来源丢失 | 做（已在 G57） |
| GT30 | 已有 | 工具参数分两块到达（AggregatesToolCallArguments） | 拼成完整 JSON 后发一次 | Gemini 调用必须整个给 | Client.args 累积，call_end 时发 (gemini.rs:637-647) | 一样 | - | 不做 |
| GT31 | 不做 | 签名和工具调用同一增量（CarriesReasoningOpaqueOntoToolCall） | 签名写到 functionCall 段上 | 下一轮要带回 | 同 GT23 | 做法不同 | - | 不做 |
| GT32 | 已有 | STOP 在没有 parts 的后续块；每个候选单独记（FinishReasonAfterEarlierToolCall） | 停因为 tool_calls；MAX_TOKENS 保持 length | - | flow.called (flow.rs:345-348)，只看首个候选 | 一样 | - | 不做 |
| GT33 | 丢3 | 结束原因全表（FinishReasons，两个文件） | LANGUAGE、IMAGE_PROHIBITED_CONTENT、IMAGE_RECITATION 也是 content_filter；未知为 stop；空为不给 | - | 这三个归正常结束 (gemini.rs:525-532)，见 G45 | 缺 | 被拦看起来像说完 | 做（已在 G45） |
| GT34 | 已有 | 客户端方向结束原因（ConvertLLMToGeminiResponse_FinishReasons） | length→MAX_TOKENS，content_filter→SAFETY，其余 STOP | - | gemini.rs:465-470 相同 | 一样 | - | 不做 |
| GT35 | 已有 | 用量（CacheHitCalculation、ToolUsePromptTokens、BidirectionalConsistency） | 输入含缓存和工具 token；输出=候选+思考；回写时再相减 | 缓存命中率曾算错 | gemini.rs:444-461 相同；流里多次用量取最大 (ir.rs:367-373) | 一样 | - | 不做 |
| GT36 | 已有 | 没有 responseId（AllowsMissingResponseID）和没有调用编号（function call without ID） | 补一个固定流编号；补调用编号 | Vertex 有时不给 | flow.start 和 Ids.or_new | 一样 | - | 不做 |
| GT37 | 已有 | 坏 JSON 块、空数据、[DONE]（aggregator_test: SkipInvalidChunks） | 聚合时跳过 | - | 坏 JSON 跳过并记丢失 | 一样 | - | 不做 |
| GT38 | 缺6 | 图片回复和往返（integraion_test: GeminiImageResponse；aggregator_test InlineData） | inlineData → data URL 图片，回 Gemini 还原 | - | 记丢失不转 (gemini.rs:496-500)，见 G59 | 缺 | 拿不到图 | 待定 |
| GT39 | 已有 | safetySettings、imageConfig、responseModalities 往返（SafetySettings、ImageConfig、ModalitiesRoundTrip） | 存元数据，回 Gemini 原样写出 | - | Gemini 到 Gemini 走直通不经转换；转别家时记丢失，见 G60 | 一样 | - | 不做 |
| GT40 | 不做 | Vertex 清 functionCall id、按凭证选地址、逐请求认证配对（ClearFunctionIDs、vertex_base_url_test、credentials_test） | Vertex 不带 id；地址和凭证同一次选出，取凭证失败不回退 | 多项目 Vertex | 没有 Vertex 渠道，见 G39、G62 | 缺 | 不支持 Vertex | 待定 |
| GT41 | 不做 | 基址带 /v1beta、/v1 或结尾 #（outbound_test: ClenupConfig、WithoutVersionSegment） | 去掉重复版本段；# 表示不补版本段 | 用户常把版本段填进基址 | 缺版本段补 /v1，结尾 / 表示原样 | 做法不同 | - | 不做 |
| GT42 | 小4 | 安全拦截且无正文是否重试（empty_response_test: moderation terminal、unknown finish reason） | content_filter 算有内容不重试；stop、length、safety 原样字符串无内容算空；带结构化错误的不算空 | 拦下的重试还是会拦 | src/tap.rs:287-289,377-384 只按内容字段认，见 G74 | 做法不同 | 推断 SAFETY 空回复会按空回复处理（未实测） | 待定（已在 G74） |
| GT43 | 已有 | 流式请求强制要用量（stream/usage_test） | stream 为真时打开 include_usage，非流不动 | 记账 | chat.rs:460-461 打开，可用 quirk 关 | 一样 | - | 不做 |
| GT44 | 已有 | 重试次序和上限（pipeline_retry_test: RetryLogic、DoesNotRetryAfterContent、PreCommitError） | 先同渠道后换渠道；出正文后不重试；首个内容前的 500 重试且不泄漏上次的响应头 | - | 每次尝试用自己的响应头 | 一样 | - | 不做 |
| GT45 | 不做 | 清洗旧 Schema（antigravity sanitizer 两个测试文件） | $ref→说明、const→enum、合并 allOf、压平 anyOf、可空类型取首个并写 nullable、空对象补 _placeholder、类型转大写 | Antigravity 只收受限 Schema | 不清洗，见 G71、G72 | 缺 | 只影响受限端点 | 不做 |
| GT46 | 已有 | reasoning_item、model_contract、model_test、tools_test | 多个推理项序列化后不合并；只有显式最终或干净结束的用量才算账；content 为字符串和数组互斥 | 记账和多段推理 | 没收完又没终态的用量记为不完整 | 一样 | - | 不做 |
| GT47 | 小4 | 审核拦截的空回复：finish_reason 是 content_filter 或 sensitive，没有正文（empty_response_moderation_integration_test） | 当作正常结束：上游只调一次，不换渠道；流式保留停因；Anthropic 客户端收到 refusal | 同一内容重试还会被拦，白花钱 | src/tap.rs 只按有没有内容字段判空；开了 retry_empty（默认关）就换号重试（proxy.rs:932）。读码推断 | 缺 | 开了空回复重试时，被拦的请求会换号再发 | 做；tap.rs 见到这两个停因按有内容处理；几行 |
| GT48 | 丢3 | Chat 上游停因 sensitive（同上，sensitive normalized） | 归一成 content_filter | 一些国内上游用这个词 | chat.rs stop_of 落到 End | 缺 | 客户端以为正常结束 | 做；chat.rs 加一个分支 |
| GT49 | 已有 | Responses 续接用的旧回复拿不到（continuation_retry_test） | 直接报错，不重试也不换渠道 | 换到哪都续不上 | 4xx 停下，不换号 | 一样 | - | 不做 |
| GT50 | 错17 | 工具重名：普通函数 docs__search 和命名空间 docs 里的 search（namespace_integration_test） | 发上游前按无效请求拒绝 | 压平后同名，回来分不清是哪个 | responses.rs:69 只按（命名空间, 名字）去重并静默丢掉后者；压平后撞名没见到检查 | 做法不同 | 工具调用可能记到错的命名空间 | 做；转 Chat 时撞名报 400；几行 |
| GT51 | 已有 | 流断在有内容之后，或断在很多元数据之后（responses_retry_integration_test：17 条 response.created） | 出过文字、推理、工具参数就不重试；只有元数据就重试，失败那次的内容不漏给客户端 | 避免重复输出 | tap.rs 按内容判断，提交前扣住（64 条、256 KiB）。未实测 | 一样 | - | 不动 |
| GT52 | 已有 | response.failed 带 code；非流式回 200 但 status=failed | 按 code 决定重试；非流式转成 502 加原文字，不算空回复 | 200 里也可能是失败 | 流式 tap.rs 记 failed 交给规则；非流式转换时 message_of 取到错误就报错（responses.rs body）。缺证据：回给客户端的状态码要假上游试 | 一样 | - | 不动 |
