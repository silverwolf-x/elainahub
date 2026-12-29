# 协议转换清单

网关接四种接口格式：Chat Completions、Responses、Claude Messages、Gemini。下面写现在做到了什么、测到什么程度。改了协议转换的 PR 要同时改这里。

## 一眼看懂

- 能放心用：Claude、Responses、Gemini 客户端接 DeepSeek 这类 Chat 上游的文字、工具、思考、JSON 模式（真实上游测过）；四种格式互转的图片输出、引用、报错和超长压缩（假上游测过）。
- 还没做：跨格式的联网搜索、自动加缓存断点、Claude 客户端收图。
- 表里 75 行：真实上游 8 行，假上游 30 行，只读过代码 33 行，没做 4 行。GPT、Claude、Gemini 官方上游都还没逐项测。

状态只有四种：已实测（真实上游）、已实测（假上游）、只读过代码、没做。“假上游”是本机模拟的上游服务，证明网关发出和交回的内容对，不证明真实厂商一定接受。

## 1. 支持表

每格都同时支持流式和非流式。

| 客户端 ＼ 上游 | Chat | Responses | Messages | Gemini |
|---|---|---|---|---|
| Chat | 直通 | 转换 | 转换 | 转换 |
| Responses | 转换 | 直通 | 转换 | 转换 |
| Messages | 转换 | 转换 | 直通 | 转换 |
| Gemini | 转换 | 转换 | 转换 | 直通 |

- 直通：正文不改。唯一例外是去掉我们写进历史的推理签名标记（Messages、Responses、Gemini），以及渠道改了模型名时换模型名。
- 转换只管生成回复的请求。数 Token、图片生成、语音、向量等接口不转换。
- 客户端要整段回复、上游只给流时，网关收齐后拼成一份。

## 2. 请求怎么转

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 系统提示和消息 | 四种写法互转。对话中间的系统消息留在原位，不提到开头，免得缓存失效 | 已实测（真实上游） | DeepSeek，251a238（Claude、Responses、Gemini 客户端的文字问答和 200 KB 正文；对话中间的系统消息没单独测） |
| 只有系统提示 | 回 400 说明原因 | 只读过代码 | #144，lib.rs |
| 图片和文件 | 图片清晰度带到 OpenAI 系。目标收不了的内容从请求里去掉，记进丢失字段 | 已实测（假上游） | #144，95c3bc8 假上游（只核对了 Chat 上游收不了的 PDF 网址被去掉并记丢失）；lib.rs fit_media |
| 音频和视频 | Chat 和 Gemini 之间互转，其余目标去掉并记丢失 | 只读过代码 | #144，lib.rs unsupported_media |
| 文字类文件发给 Claude | 按文字发；其他类型记丢失 | 只读过代码 | #144，messages.rs |
| 工具定义 | 函数工具四向互转。没有参数的工具补空的参数表 | 已实测（真实上游） | DeepSeek，251a238（带工具、无参数工具）；补空参数表另经 95c3bc8 假上游 |
| 严格工具到 Gemini | 校验方式写 VALIDATED | 已实测（假上游） | #144 |
| 只能在客户端执行的特殊工具 | apply_patch、shell、编辑器等换成普通函数，回复时变回原样 | 只读过代码 | custom_tools.rs |
| 只有原厂能执行的工具（联网搜索等） | 默认去掉并记丢失，可改成换渠道 | 只读过代码 | lib.rs Context::hosted |
| MCP 工具名 | 拼接成一个名字；撞名时回错误 | 只读过代码 | #144，names.rs |
| 工具选择 | 必须用、指定某个、只许用几个都带过去；智谱见第 6 节 | 只读过代码 | chat.rs allowed |
| 历史里的调用和结果 | 顺序或配对不对时重排，缺结果的补一句说明 | 只读过代码 | pairs.rs（正常顺序的两轮经 DeepSeek，251a238 通过；重排和补缺没测） |
| 思考强度 | 按价表里这个型号支持的档位换成最近的一档，改了就记丢失 | 只读过代码 | #144，lib.rs；plugins/cost |
| 关掉思考 | DeepSeek、GLM、Kimi 写 thinking disabled；总在思考的型号只记丢失 | 已实测（假上游） | #144；真实 DeepSeek 在 251a238 上测出过没关掉的错，改完后还没用真实上游复测 |
| 预算和强度互换 | 预算转强度按 5000、15000、30000 分低、中、高、最高；强度转预算 Gemini 用 1024、8192、24576，Claude 用 5000、15000、30000；开了思考没给档位按中档 | 只读过代码 | #154，ir.rs、messages.rs |
| 不要显示思考 | 传给 Gemini、Claude 上游，回给这两种客户端时滤掉思考文字 | 已实测（假上游） | #144，flow.rs Flow::thinking（假上游只核对了发给 Gemini 的内容） |
| 历史思考 | 签名打上厂商标记，只还给原厂；DeepSeek、Kimi、GLM、MiMo、MiniMax 回传思考文字 | 已实测（真实上游） | DeepSeek，251a238（思考两轮加工具结果；签名标记只还原厂这部分没用真实上游测） |
| DeepSeek 历史缺思考块 | 转给它的 Claude 接口时补空块 | 已实测（真实上游） | 经网关打过真实上游：Chat 客户端转它的 Claude 接口，网关补空块，200 |
| 结构化输出 | JSON 模式和 JSON Schema 互转。发给 Responses 上游时补一句含 json 的提醒 | 已实测（真实上游） | DeepSeek，251a238（JSON 模式；JSON Schema 没测）；不写严格模式另经 95c3bc8 假上游 |
| 采样参数 | 型号不收时去掉并记丢失；Claude 的 temperature 超过 1 截到 1 | 只读过代码 | messages.rs sampling；chat.rs write_sampling |
| seed 和两个惩罚项 | 带到 Chat、Gemini 上游，其余记丢失 | 已实测（假上游） | #144（假上游只核对了 Gemini） |
| Gemini 兼容写法里的思考预算 | 读 extra_body.google.thinking_config | 已实测（假上游） | #144 |
| 工具编号和结果 | Gemini 上游的调用和结果带编号；结果本来是 JSON 对象的原样给；Claude 不收的编号换字符并加哈希 | 只读过代码 | #154，gemini.rs、signature.rs plain_id |
| GLM、豆包的用户标识 | 少于 6 个字符不发，超过 128 换成会话编号或哈希 | 只读过代码 | #154，chat.rs |
| 缓存编号和用户标识 | 分开写。超长时换成会话编号或哈希 | 已实测（假上游） | #144，chat.rs |
| 缓存断点 | 保留给 Claude，最多 4 个 | 只读过代码 | cache_marks.rs trim |
| 联网搜索的转换 |  | 没做 | 另有人在做 |

## 3. 回复怎么转

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 文字 | 四向互转；上游把思考写在正文 think 标签里时拆出来 | 已实测（真实上游） | DeepSeek，251a238（think 标签拆分没测） |
| 思考和签名 | Claude、GPT 的签名打标记带给客户端。上游交错发多项思考时分开配对 | 已实测（假上游） | #144，responses.rs thought（真实的交错流没见过） |
| Gemini 思考签名给 Chat 客户端 | 写在工具调用的 extra_content 里，下一轮带回 | 已实测（假上游） | #144，flow.rs seal_from |
| 工具调用 | 名字或参数晚到时扣住再发；参数只在结束事件里时也能取到 | 已实测（真实上游） | DeepSeek，251a238（带工具两轮）；名字和参数晚到另经假上游，#144 |
| Claude Code 的 Read 工具 | 去掉 GPT 填的空 pages | 已实测（假上游） | #144，flow.rs without_empty_pages |
| 图片 | Chat 客户端放在 images，Responses 放 image_generation_call，Gemini 放 inlineData | 已实测（假上游） | #144，flow.rs Flow::image |
| 图片给 Claude 客户端 | 只记丢失 | 没做 | 另有人在做 |
| 网址引用 | 统一成网址加标题；Claude 客户端造不出引用，记丢失 | 已实测（假上游） | #144，flow.rs Flow::cite |
| 说完了不断开、没说结束原因就断开 | Chat 上游的停止原因和用量都到了就立刻收尾；只来了单独的用量块就断开也算说完 | 只读过代码 | #154，chat.rs complete、settled |
| Responses 客户端收到空回复 | 非流式给一条空消息 | 只读过代码 | #154，responses.rs answer |
| 结束原因 | 停止、超长、用工具、停止序列、拒答分别对应 | 只读过代码 | 各协议的 stop_of、stop_text |
| 用量 | 输入、输出、缓存读写、思考 Token 互转 | 只读过代码 | 各协议的 usage_of、write_usage |
| 费用统计 | 开头和结尾两次报用量时不重复相加 | 已实测（假上游） | #148，plugins/cost |

## 4. 流式

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 事件顺序 | 按客户端格式重新发事件，内容块一个接一个，不交错 | 已实测（假上游） | flow.rs Flow；#144 |
| 保活 | 转换中的流 30 秒没字时发一次：Claude 发 ping，Responses 发 keepalive 事件，其余发注释行 | 已实测（假上游） | #148，src/forward/relay.rs |
| 长时间无数据 | 超过渠道的流超时（默认 180 秒）就断开并报错 | 只读过代码 | src/forward/relay.rs |
| 中途断流 | 用客户端格式的错误事件收尾，不补假的结束 | 已实测（假上游） | 压测 911717f：直通和转换各 20 次都收到错误事件；flow.rs Flow::fail |
| 客户端中途断开 | 同时关掉到上游的连接 | 已实测（假上游） | 压测 911717f |
| 客户端读得慢 | 慢的流不拖住别的流 | 已实测（假上游） | 压测 911717f（20 条慢读） |
| 参数只发到一半就结束 | 当成失败，不让客户端执行半条命令 | 只读过代码 | #144，lib.rs |
| 上游走 WebSocket | 请求超过 1 MiB 分片发，期间照常回心跳；空闲连接 50 分钟才关 | 已实测（假上游） | #147，src/forward/ws.rs |
| WebSocket 只发新增内容 | Codex 账号同一条上游连接的下一轮只发新增的 input | 已实测（假上游） | #150 |

## 5. 出错

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 错误码 | 上游的错误码带给 Chat、Responses 客户端 | 已实测（假上游） | #144，src/forward/proxy.rs |
| 上下文超长 | 给 Claude 客户端的报错带固定标记，Claude Code 会自动压缩后重发 | 已实测（假上游） | #144，sdk rejected（用真实 Claude Code 接假上游试过） |
| 超长的识别 | 按常见英文说法匹配，不保证认全各家 | 只读过代码 | sdk/src/lib.rs rejected |
| 思考签名被拒 | 去掉历史思考在同一账号重试一次 | 已实测（假上游） | #147，src/routing/rules.rs |
| DeepSeek 要求回传思考 | 补空块重试一次 | 已实测（假上游） | #148，src/routing/rules.rs |
| 限流和额度用完 | 换账号或换渠道，并让出问题的账号冷却 | 只读过代码 | src/routing/rules.rs |
| 上游回 429 | 换成客户端格式原样带回 | 已实测（假上游） | 压测 911717f（直通和转换各 20 次） |
| 处理中的请求体超过 128 MiB | 回 429，请客户端稍后重试 | 已实测（假上游） | 压测 911717f |
| 上游没回内容 | 开了空回复重试时换号；被审核拦下的不重发 | 已实测（假上游） | #145 |
| 请求发出后断开 | 默认换路重发一次，可能让上游计两次费 | 只读过代码 | #145，设置 replay_unknown |
| 上游非 2xx 的报错 | 换成客户端格式，认几种嵌套写法 | 已实测（假上游） | #144，src/routing/rules.rs message |

## 6. 各家特例

### DeepSeek
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 缓存命中用量 | 读它自己的字段 | 只读过代码 | chat.rs usage_of |
| 思考强度 | 写 reasoning_effort；关掉时写 thinking disabled | 已实测（假上游） | #144（只测了关掉；出处是 DeepSeek 官方文档） |
| 历史思考 | 回传；Claude 接口缺了补空块 | 已实测（真实上游） | 见第 2 节 |

### 智谱 GLM
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 工具选择只支持 auto | 指定或必须用改成 auto 并记丢失；渠道可以关掉这条限制 | 只读过代码 | chat.rs write |
| 不许用工具 | 不发工具列表。AxonHub 改成 auto | 已实测（假上游） | #144 |
| GLM 5.3、5.4 强制思考 | 关不掉，只记丢失 | 只读过代码 | chat.rs write；docs.z.ai |

### Kimi
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| kimi-k3 不收 thinking 字段 | 关思考写最低强度并记丢失 | 只读过代码 | chat.rs write；platform.kimi.ai |
| 历史思考 | 回传 | 只读过代码 | carry.rs |

### Gemini
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 思考签名缺失 | 用谷歌文档给的占位值。是否保留待讨论 | 只读过代码 | gemini.rs NO_SIGNATURE |
| 预算还是档位 | 按价表，没有时按型号名 | 只读过代码 | lib.rs Context::gemini_budget |
| 侧边缓存和多候选 | cachedContent、candidateCount 大于 1 回 400 | 只读过代码 | gemini.rs read |

### OpenRouter
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 推理文字 | 读 reasoning 和 reasoning_details 里的文字 | 只读过代码 | chat.rs reasoning |
| 推理密文和签名回传 | 上游给的 reasoning_details 封进推理签名带给客户端，下一轮原样放回。AxonHub 只留文字 | 只读过代码 | #154，chat.rs seal_details |
| 生成的图片 | 读 message.images | 只读过代码 | #144，chat.rs |

### Codex
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 原厂登录渠道 | 按它的要求改写请求；HTTP 上带 previous_response_id 回 400 让客户端重发全部 | 已实测（假上游） | #145 |
| 启动时自带的无编号内容 | 名单内的按用户文字传 | 只读过代码 | #144，responses.rs |
| 只有原厂支持的压缩和引用 | 回错误说明原因 | 只读过代码 | plugin.toml 的提示语，responses.rs read |

### Claude
| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 开头的计费标记 | 去掉，免得别家缓存失效 | 只读过代码 | messages.rs |
| 思考写法 | 按价表选 adaptive、预算或 between_tools | 只读过代码 | #144，messages.rs |
| 私有请求头 | x-openai- 头不发给别的协议 | 只读过代码 | #145 |

## 7. 速度

复杂度（n 是正文或单个事件的长度）：请求转换时间 O(n)，一遍解析一遍写出；流式每个事件 O(事件长度)，写给 Responses 客户端时保留整份输出；工具配对 O(消息块数)。

正式版的数字还在测。

## 8. 和 AxonHub 比

DeepSeek 开着思考时每条助手消息都带 reasoning_content（#154，照它做，只读过代码）；MiMo 关思考写 thinking disabled（#154，mimo.mi.com 文档，只读过代码）；发给 Codex 官方账号的请求去掉客户端的标识头（#154，照它做，只读过代码）。

学它的：收完整个请求再选路；历史思考签名挂在工具调用上；没有编号的 Codex 启动项名单；推理按项分开；严格工具用 VALIDATED。

和它不一样的：

| 项目 | 我们 | AxonHub | 依据 |
|---|---|---|---|
| 智谱不许用工具 | 不发工具 | 改成 auto，模型仍可能调用工具 | 读代码；假上游验证过我们发的内容 |
| Chat 客户端收图 | 放在 images，正文不变 | 把正文改成数组，只认字符串的客户端会读坏 | 读代码 |
| 丢掉的字段 | 记进请求详情 | 多数不记 | 读代码 |
| 超长报错给 Claude | 带固定标记，能触发自动压缩 | 没找到同类处理 | 假上游加真实 Claude Code |

逐条重审还没做完。待讨论：Gemini 缺签名时的占位值。

## 9. 没做的和没验证的

没做：
- 联网搜索的跨协议转换、自动加缓存断点、Claude 客户端收图（另有人在做）。
- MiniMax 关思考：没找到官方写法。
- 切换中转站后旧思考签名让官方 Claude 回 400：现在靠去掉思考重试和固定标记，没专门实测。
- 大请求在没有分片的路径上的发送、客户端侧长时间空闲的关闭时间。

没验证：
- 标“只读过代码”的各行只过了编译。
- 除 DeepSeek 的直连确认外，转换路径没有逐项打真实上游。
- Claude Code 的自动压缩请求头值没看到。

## 10. 做法出处

| 功能（位置） | 抄的源码 |
|---|---|
| `translate-respan`<br/>`plugins/translate`（自己实现，未用 respan） | [respan-gateway `src/lib.rs:19-27`](https://github.com/respanai/respan-gateway/blob/1bfda572988ff062ee9ffe11ce168514a0b6d48f/crates/formats/conversation-http/src/lib.rs#L19-L27)，依赖 |
| `translate`：签名<br/>`plugins/translate/src/signature.rs` | [pansy `proto/mod.rs:134-201`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/mod.rs#L134-L201)，移植<br/>[Switchyard `responses/mod.rs:85-103`](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/codecs/responses/mod.rs#L85-L103)，移植 |
| `translate`：推理回传<br/>`plugins/translate/src/carry.rs` | [pansy `proto/chat.rs:317-319`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/chat.rs#L317-L319)，移植<br/>[CLIProxyAPI `claude/openai_claude_request.go:213-226`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/translator/openai/claude/openai_claude_request.go#L213-L226)，移植<br/>[CLIProxyAPI `claude/openai_claude_request.go:352-360`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/translator/openai/claude/openai_claude_request.go#L352-L360)，移植 |
| `translate`：自定义工具<br/>`plugins/translate/src/custom_tools.rs` | [pansy `proto/responses.rs:78-101`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/responses.rs#L78-L101)，移植<br/>[pansy `proto/responses.rs:582-606`](https://github.com/pansy-ai/pansy/blob/2c32011859d269d193d3d02636bf33f5b47eb4be/crates/pansy-gateway/src/proto/responses.rs#L582-L606)，移植 |
| `translate`：缓存断点<br/>`plugins/translate/src/cache_marks.rs` | [CLIProxyAPI `executor/claude_executor_cloaking.go:5450-5530`](https://github.com/router-for-me/CLIProxyAPI/blob/41c5a700726273757b3b754fea054f6ebc31e68d/internal/runtime/executor/claude_executor_cloaking.go#L5450-L5530)，移植<br/>[axonhub `anthropic/ensure_cache_control.go:225-231`](https://github.com/looplj/axonhub/blob/19146b488d5bc4a442a20e36437450c1a511bd99/llm/transformer/anthropic/ensure_cache_control.go#L225-L231)，重写 |
| `translate`：丢失报告<br/>`plugins/translate` | [Switchyard `src/util.rs:55-68`](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/util.rs#L55-L68)，移植<br/>[Switchyard `src/diagnostic.rs`](https://github.com/NVIDIA-NeMo/Switchyard/blob/718e0ef1efcce6eeec84948c45bd72705d3bf3a0/crates/switchyard-translation/src/diagnostic.rs)，移植 |
