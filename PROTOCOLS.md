# 协议转换清单

网关接四种接口格式：Chat Completions、Responses、Claude Messages、Gemini。下面写现在做到了什么、测到什么程度。改了协议转换的 PR 要同时改这里。

## 一眼看懂

- 真实上游的历史记录仅覆盖表中点名的模型和请求。用脚本发送 Claude、Responses 或 Gemini 格式，不代表运行过对应官方客户端。
- 真实客户端单独标注，例如 #144 用 Claude Code 接假上游验证超长压缩。假上游只证明网关收发的内容，不能证明厂商会接受。
- “只读过代码”包括对照官方文档和源码。编译通过不算协议实测。尚未实现的标“没做”。
- #154 未使用真实账号。GPT、Claude、Gemini 官方上游没有逐项验证。
- #154 的 559b7eb、27a37e7 在本机运行 PR 便携版，用脚本接一次性假上游。普通转换请求的 X-Title 已核对，Codex 登录后端只比对代码。

## 1. 支持表

每格都同时支持流式和非流式。

| 客户端 ＼ 上游 | Chat | Responses | Messages | Gemini |
|---|---|---|---|---|
| Chat | 直通 | 转换 | 转换 | 转换 |
| Responses | 转换 | 直通 | 转换 | 转换 |
| Messages | 转换 | 转换 | 直通 | 转换 |
| Gemini | 转换 | 转换 | 转换 | 直通 |

- 直通保留原文，按需换模型名、清理签名标记，修正 Messages 的非法工具编号。客户端归属头原样透传，Codex 也一样。
- 转换只管生成回复的请求。数 Token、图片生成、语音、向量等接口不转换。
- 客户端要整段回复、上游只给流时，网关收齐后拼成一份。

## 2. 请求怎么转

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 中途 system / developer | Chat、Responses 原位保留。Claude Opus 4.8、5 系列在 user 后且下一轮是 assistant 或已到末尾时用 system。其余 Claude 位置和 Gemini 原位降为 user。角色变化记入损失 | 已实测（假上游） | #154，559b7eb 只测 Chat 与 Responses 双向及 Claude 4.8 的合法位置。27a37e7 另测 Gemini 和 Claude 4.5 原位降级。损失字段只读代码。lib.rs fit_input，[Claude 位置限制](https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages) |
| 只有系统提示 | Messages 和 Gemini 只收到开头指令时拒绝转换 | 只读过代码 | lib.rs fit_input |
| 图片和文件 | 仅末条 user 直接上传且无法表达时拒绝。旧附件、助手图片和工具结果无法表达时，原位写明类型和当前模型收不到，记录损失。Gemini 可接收助手图片。仅有 file_id 时不跨厂商读取 | 只读过代码 | #154，lib.rs fit_media，responses.rs read_item。27a37e7 的工具结果拒绝行为已撤销 |
| 音视频 | Chat 和 Gemini 可传内嵌音频和视频。Chat 不接收音频网址，Messages 和 Responses 不接收音视频。无法表达时同上 | 已实测（假上游） | #154，559b7eb 只测本轮 Chat 音频转 Messages 被拒且假上游未收到请求。其余只读代码。ir.rs kind_av |
| 文件发给 Claude | PDF 保留。内嵌文本、JSON 和 XML 解码为 UTF-8，无法解码或不支持的类型按上传轮次处理 | 只读过代码 | #154，messages.rs decoded |
| 工具定义 | 函数工具四向互转。没有参数的工具补空的参数表 | 已实测（真实上游） | DeepSeek，251a238（带工具、无参数工具）；补空参数表另经 95c3bc8 假上游 |
| 严格工具到 Gemini | 校验方式写 VALIDATED | 已实测（假上游） | #144 |
| 只能在客户端执行的特殊工具 | apply_patch、shell、编辑器等换成普通函数，回复时变回原样 | 只读过代码 | custom_tools.rs |
| 只有原厂能执行的工具 | 默认去掉并记丢失，可改成换渠道。联网搜索另见下表 | 只读过代码 | lib.rs Context::hosted |
| MCP 工具名 | 拼接成一个名字；撞名时回错误 | 只读过代码 | #144，names.rs |
| 工具选择 | 必须用、指定某个、只许用几个都带过去；智谱见第 6 节 | 只读过代码 | chat.rs allowed |
| 历史里的调用和结果 | 顺序或配对不对时重排，缺结果的补一句说明 | 只读过代码 | pairs.rs（正常顺序的两轮经 DeepSeek，251a238 通过；重排和补缺没测） |
| 思考强度 | 优先用价表，其次用渠道档位，取最近的非关闭档。官方 Anthropic 的 Chat 请求转 Messages，中转站保留 Chat | 只读过代码 | lib.rs fit_effort、discover.rs prefixes。[Anthropic 兼容接口忽略 reasoning_effort](https://platform.claude.com/docs/en/api/openai-sdk) |
| 关掉思考 | 完整档位表和明确的 false 优先。缺少标注时 DeepSeek Responses 写 none，其他未知型号不猜。无法关闭时降档或省略并记丢失 | 只读过代码 | litellm.rs about、lib.rs fit_effort。[DeepSeek Responses](https://api-docs.deepseek.com/api/create-response/) |
| 输出上限 | Claude 手动思考不提高客户端上限。预算碰到上限时尽量给回答留 4096，思考至少 1024。上限 ≤1024 时不开思考。压低或取消预算均记丢失。未指定上限沿用原规则 | 只读过代码 | messages.rs write，[Claude 预算约束](https://platform.claude.com/docs/en/build-with-claude/extended-thinking) |
| 预算与档位 | 0 关闭，正预算依次按 ≤5000、≤15000、≤30000、更大转 low、medium、high、xhigh。反向 Claude 手动预算用 5000、15000、30000，Gemini 用 1024、8192、24576，更高档受上限约束 | 已实测（假上游） | #154，559b7eb 只测 5000、5001、15000、15001、30000、30001 到 Responses 的映射。其余只读代码。ir.rs Reasoning，AxonHub anthropic/thinking.go |
| 不要显示思考 | 传给 Gemini、Claude 上游，回给这两种客户端时滤掉思考文字 | 已实测（假上游） | #144，flow.rs Flow::thinking（假上游只核对了发给 Gemini 的内容） |
| 历史思考文字 | DeepSeek、Kimi、GLM、MiMo、MiniMax 按渠道回传 | 已实测（真实上游） | 仅 DeepSeek，251a238，两轮思考加工具结果 |
| DeepSeek 历史缺思考块 | 转给它的 Claude 接口时补空块 | 已实测（真实上游） | 经网关打过真实上游：Chat 客户端转它的 Claude 接口，网关补空块，200 |
| 结构化输出 | JSON 模式和 JSON Schema 互转。发给 Responses 上游时补一句含 json 的提醒 | 已实测（真实上游） | DeepSeek，251a238（JSON 模式；JSON Schema 没测）；不写严格模式另经 95c3bc8 假上游 |
| 采样参数 | 型号不收时去掉并记丢失；Claude 的 temperature 超过 1 截到 1 | 只读过代码 | messages.rs sampling；chat.rs write_sampling |
| seed 和两个惩罚项 | 带到 Chat、Gemini 上游，其余记丢失 | 已实测（假上游） | #144（假上游只核对了 Gemini） |
| Gemini 兼容写法里的思考预算 | 读 extra_body.google.thinking_config | 已实测（假上游） | #144 |
| 工具编号和结果 | Gemini 按编号取结果，缺编号按同名先后取。转入 Gemini 按调用顺序发结果，不写历史 id。Claude 非法编号两端统一改写，带 64 位哈希 | 已实测（假上游） | #154，559b7eb 只测转入 Gemini 的同名调用逆序结果。27a37e7 另测 Gemini 同轮混用编号与名字，以及 a.b 和 a:b 改写后各自匹配。gemini.rs Calls、pairs.rs、signature.rs plain_id，[Vertex v1 声明](https://github.com/googleapis/googleapis/blob/master/google/cloud/aiplatform/v1/tool.proto) |
| GLM、豆包的用户标识 | 少于 6 个字符不发，超过 128 换成会话编号或哈希 | 只读过代码 | #154，chat.rs |
| 缓存编号和用户标识 | 分开写。超长时换成会话编号或哈希 | 已实测（假上游） | #144，chat.rs |
| 缓存断点 | Claude 最多 4 个，含顶层。先清除身份改变、附件替换处的断点，再按上限裁剪。末条消息降级或改写时不加顶层断点 | 只读过代码 | #151、#154，lib.rs fit_input、cache_marks.rs trim |
| 自动缓存 | 非 Messages 转 Claude，cache_marks 和 auto_cache 默认开。带工具或已有回复、历史和顶层未标且断点不足 4 个时补顶层 ephemeral。明确报 400 拒绝自动字段时，同账号去掉重试一次，共用正文修复次数 | 只读过代码 | #151，cache_marks.rs wants_auto、routing/rules.rs R48、forward/proxy.rs |
| 联网搜索的转换 | 接收 Chat web_search_options、Responses web_search、Messages web_search_*、Gemini googleSearch。价表支持且未标厂商时，仅强制或唯一工具为搜索才尝试。无法遵守域名限制、无法执行纯搜索 Messages 时换候选。OpenAI API 写 max_tool_calls，Codex 登录、未知中转和 Gemini 记次数损失。Gemini 用 googleSearch，强制选择记损失 | 部分实测 | #153 7d5cbd4 假上游验证四种客户端流式、非流式和回放。评审后次数、强制选择及中转策略的验证记录见 PR。search.rs settle |

## 3. 回复怎么转

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 文字 | 四向互转；上游把思考写在正文 think 标签里时拆出来 | 已实测（真实上游） | DeepSeek，251a238（think 标签拆分没测） |
| 思考和签名 | Claude、GPT 的签名打标记带给客户端。上游交错发多项思考时分开配对 | 已实测（假上游） | #144，responses.rs thought（真实的交错流没见过） |
| Gemini 签名 | 思考、正文、图片、调用的签名分开。Chat 客户端用调用的 extra_content，Messages 和 Responses 用带来源及调用编号的标记。Chat 目标预设为 gemini 或型号名含 gemini（忽略大小写）时回放 Google 调用签名。无厂商不回放 reasoning_details | 已实测（假上游） | #154，559b7eb 只测 Messages 客户端格式往返两个同名调用，第二个带签名。27a37e7 另测两段正文各自的签名往返。未标厂商的回放只读代码。flow.rs signed_call、signature.rs bind。目标没有承载字段时有损 |
| 工具调用 | 名字或参数晚到时扣住再发；参数只在结束事件里时也能取到 | 已实测（真实上游） | DeepSeek，251a238（带工具两轮）；名字和参数晚到另经假上游，#144 |
| Claude Code 的 Read 工具 | 去掉 GPT 填的空 pages | 已实测（假上游） | #144，flow.rs without_empty_pages |
| 图片 | Chat 客户端放在 images，Responses 放 image_generation_call，Gemini 放 inlineData | 已实测（假上游） | #144，flow.rs Flow::image |
| 图片给 Claude 客户端 | 只记丢失 | 没做 | 另有人在做 |
| 网址引用 | Responses 和 Messages 按正文块保存，Chat 和 Gemini 使用协议级列表。混合路由下带 elaina: 标记的历史才进入清洗，未知厂商保留原生 Claude 搜索密文 | 部分实测 | #154 559b7eb 验证同网址跨块独立标题，#153 7d5cbd4 验证四种客户端单块引用。直通策略变更见 PR。flow.rs、signature.rs |
| Responses 流式正文去重 | 增量缺编号时沿用 added 的位置。content_part.done 只补引用，output_item.done 不重发已有增量的消息。已有增量或输出项时，末帧只补引用和搜索来源，缺失的正文也不再补发 | 代码核对 | #153 responses.rs Upstream，标准流和缺编号流的假上游对照见 PR |
| Chat 尾块 | 停止原因和用量同时到也继续读到 [DONE] 或正常流结束，保留迟到内容。无停止原因但有独立用量尾块、有效输出且参数未截断时允许正常结束 | 已实测（假上游） | #154，559b7eb 只测停止原因和用量同到后仍收到迟到正文。其余只读代码。lib.rs、chat.rs settled。上游不结束时仍依赖超时 |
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
| Chat 工具参数截断 | 未报停止原因且参数结构未闭合时按断流报错。明确报 length 时保留截断状态，Responses 的 local_shell 用空命令 | 只读过代码 | #154，flow.rs finish、custom_tools.rs payload |
| 上游走 WebSocket | 请求超过 1 MiB 分片发，期间照常回心跳；空闲连接 50 分钟才关 | 已实测（假上游） | #147，src/forward/ws.rs |
| WebSocket 只发新增内容 | Codex 同一条上游连接、参数相同且新 input 前缀匹配上一轮输入和输出时，只发 previous_response_id 和新增 input。否则发全量 | 已实测（假上游） | #150 历史记录，匹配条件本轮只读 src/forward/ws.rs |
| HTTP 连接复用 | 按实际连接记录是否用过。HTTP/1 提前结束时在原期限内限并发排空，最多 64 KiB，便于连接回池 | 只读过代码 | #157，upstream.rs、forward/relay.rs |

## 5. 出错

| 功能 | 我们怎么做 | 状态 | 依据 |
|---|---|---|---|
| 错误码 | 上游的错误码带给 Chat、Responses 客户端 | 已实测（假上游） | #144，src/forward/proxy.rs |
| 结果未知时重放 | 复用连接失败可在原候选换新连接，首事件、响应头前或超时失败可换路。共用一次重放额度，关闭 replay_unknown 后不重放，已向客户端提交则停止 | 只读过代码 | #157，routing/rules.rs R11–13、R15–16、forward/proxy.rs |
| 上下文超长 | 给 Claude 客户端的报错带固定标记，Claude Code 会自动压缩后重发 | 已实测（真实客户端 + 假上游） | #144，sdk rejected（用真实 Claude Code 接假上游试过） |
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
| 思考强度 | Chat 写 reasoning_effort。关掉时 Chat 和 Messages 写 thinking.type=disabled，Responses 写 reasoning.effort=none | 已实测（假上游） | #144 只测 Chat 关闭。[Chat 和 Messages](https://api-docs.deepseek.com/guides/thinking_mode)、[Responses](https://api-docs.deepseek.com/api/create-response/) |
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
| 推理密文和签名回传 | reasoning_details 按 index 归并，缺省用数组位置。拼接 text、summary、data、signature，保留类型、编号和格式。仅回放给同一已标识厂商的 Chat 接口 | 已实测（假上游） | #154，559b7eb 只测两个 index 交错、续片省略类型、同厂回放及未标厂商隔离。其余只读代码。chat.rs keep_detail。未识别扩展字段不保证保留 |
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
| 思考写法 | 优先看价表，未知时 Claude 4.6 起走 adaptive 加 output_config.effort，不发固定预算。旧款用 budget_tokens | 已实测（假上游） | #154，559b7eb 只测 Opus 4.8 的 high 档和无固定预算。27a37e7 另测 Sonnet 4.5 三档手动预算。其他型号只读代码。lib.rs adaptive，[Claude 自适应思考](https://platform.claude.com/docs/en/build-with-claude/adaptive-thinking) |
| 私有请求头 | x-openai- 头不发给别的协议 | 只读过代码 | #145 |

## 7. 速度

请求先校验 UTF-8，再边检查语法边建树，平均时间和空间 O(正文长度)。流式每个事件 O(事件长度)，写给 Responses 客户端时保留整份输出。工具配对 O(消息块数)。

| 项目 | 行为 | 状态 | 依据 |
|---|---|---|---|
| JSON 解析 | 解码孤立代理项时写 U+FFFD。根深度为 0，深度 128 可放空容器。读取重复键取最后值，重复 model 仍在选路前拒绝，原样搬运的 schema 不改写 | 已实测（假上游） | #155，153 组差分，7 组重复键按新规则变化 |
| 发送强度 | 跨协议由 ABI 5 的 EFFORT 报告每次写出的强度。同协议清洗或强制改写可能影响强度时再读正文 | 已实测（假上游） | #155，Codex 强制参数、R47 和 R48 两种顺序 |

没有测过 #155 正式优化构建的速度。

## 8. 和 AxonHub 比

DeepSeek 开启思考时给历史助手消息补 reasoning_content。MiMo 关思考用 thinking disabled。两项都只读过代码。客户端归属头按项目规则保留，未采用 AxonHub 的 Codex 头清理。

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
- Chat 客户端只能收 annotations，不向 Chat 上游推测搜索专用型号。Gemini 不混用函数和搜索。没有价表能力、仅缓存搜索或未知渠道混用可选搜索时，按原厂工具策略处理。打开网页、页内查找不转成搜索。合成事件可能迟至末帧，已关闭的流式正文块不能补写迟到的引用。OpenAI 的上限覆盖所有内置工具，无法写上限的渠道可能多次搜索。
- Claude 搜索单独收费，[官方价格](https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool)为每千次 10 美元，另计 Token。跨协议转 Claude 默认关闭。费用插件只收到 Token，未计搜索次数。跨协议遇到 pause_turn 保留正文并按未完成收尾，记录停止原因损失，不自动续跑。未验证真实厂商、计费或客户端对无密文引用的处理。
- Claude 客户端收图（另有人在做）。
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
