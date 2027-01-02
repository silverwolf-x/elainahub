# #324 搜索判定和补空思考各只留一处

- issue：#324 第二节“中：同一件事写了两份”
- PR：#351

## 现状：两份各在哪

| 事 | 主程序那份 | 插件那份 |
| --- | --- | --- |
| 搜索工具类型和“搜完一次”的判定 | `crates/base/src/forward/tap.rs` Searches::item（计次），`adapt.rs` normalize_search_tool（Codex 别名表，缺 `web_search_2025_08_26`） | `plugins/translate/src/search.rs` CLAUDE、responses_kind、Claude::result、Found::item/flush（转写给客户端的搜索状态） |
| 补空历史思考 | `scan.rs` with_thinking、with_reasoning_content，`proxy/src/lib.rs` strip（同协议 R47 重试）和 outgoing_body（跨协议 R47 转完再补） | `chat.rs` reasoning_pad、`signature.rs` scrub、`messages.rs` write、`chat.rs` 助手消息，按 `carry.rs` Policy 和 `reasoning.toml` 的怪癖主动补 |

两份口径分叉过：#349 之前计次数 `server_tool_use`，插件只把拿到结果列表的 `web_search_tool_result` 当搜完；`web_search_call` 没写 `status` 时插件算搜完、计次不算。

## 决定

- 搜索：判定和类型表是主程序计次和插件转写都要的事实，放 sdk（`elaina-plugin`，两边都依赖）的 `search` 模块，两边引用。不放插件：主程序不能依赖插件。
- 补空思考：留插件那份，删主程序那份。按“插件化”规则，某个厂商要历史思考、写在哪个字段是协议细节，属于转换插件；主程序只负责“上游说缺思考（R47）了，换个要求再试一次”。插件那份已经覆盖同协议和跨协议、三种目标协议，主程序那份只是 R47 时的简化重复。

## 接口变更

| 项 | 方向 | 含义 |
| --- | --- | --- |
| `convert_flags::PADDED = 8` | 插件 → 主程序，随 `op::BYTES` 的标志位 | 插件给发往 Chat、Messages 的历史回复补了空思考 |
| 怪癖 `reasoning_every: true` | 主程序 → 插件 | 已有键。每条助手回复缺思考都补，不只带工具调用的 |
| 怪癖 `reasoning_retry: true` | 主程序 → 插件 | 新键。上游已经报缺思考，不看推理回传开关（`reasoning_carry`）和客户端关没关思考，照补 |

标志位是加法，旧插件不报就是 0；外部插件和编进主程序的同一份源码行为相同。

## R47 重试的新流程

1. 上游回缺思考（R47），`strip` 只记下这个账号（`padded_for`），目标是 Messages 或 Chat 才重试。
2. 重试时 `outgoing_body` 见账号对得上，给 `quirks` 加 `reasoning_every`、`reasoning_retry`（没有 `reasoning_field` 时补一个占位，Chat、Messages 目标不看它写在哪），同协议也走转换插件：插件清单里 `replay = true` 的 `[[same]]` 规则在这时也算命中（#350 之后同协议过不过插件由清单声明）。
3. 插件按这两个怪癖补空思考，报 `PADDED`。
4. 主程序见 `PADDED` 没置位就不发，按 R47 报错（原来补不出变化时也这样，省一条注定失败的请求）。

## 行为变化

- 没装、关掉或换掉转换插件时，R47 不再补，直接报 R47。原来主程序自己补。
- Messages 内容是空数组的历史回复不再补（插件本来就不补），字符串内容照补。
- `web_search_call` 没写 `status` 时计次按搜完算，和插件转写一致。OpenAI 官方都写 `status`。
- 其余不变：推理回传关着、客户端关了思考时 R47 仍照补，和原来一致。

## 和别家比

- sub2api、AxonHub 的补空 `reasoning_content` 都在协议转换层做（AxonHub `deepseek/outbound.go`），不在转发层；这里照此把它收进插件。
- 上游报错后改正文重试的做法沿用本项目 R41、R48 的规则，没改。
