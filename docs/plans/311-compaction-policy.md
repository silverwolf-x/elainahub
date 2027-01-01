# #311 压缩请求的搜索与跨协议压缩策略

Pi Desktop 会在启用了原生搜索的模型上自动补入 `web_search`，提示词压缩请求也会带上它。经网关转成 Claude Messages 后，搜索可能变成按次收费工具。Pi 的摘要函数收到任何工具调用都会失败，所以压缩请求不能携带搜索。跨协议转换也不能静默丢原生压缩策略，让上游把一次压缩请求当成普通对话。

## 现有做法

- magpie 能认出 Pi 的提示词压缩，用它改压缩模型并记录用途，但不删除工具。AxonHub 不认这类提示词压缩。
- new-api 明确拒绝 Responses 的 `context_management`。AxonHub 把它当作原样扩展保留。sub2api 只在 Bedrock 按 beta 头决定是否删除 Claude 的 `context_management`。CLIProxyAPI 保留客户端带来的字段。
- 压缩请求不带搜索没有找到别家实现。这里优先避免 Pi 压缩失败和被收搜索费。
- 原生压缩策略只对原厂有意义。目标协议无法执行它时，静默保留或丢弃都会改变请求含义，所以跨协议请求直接拒绝。

## 规则

1. 请求读取层把客户端请求类别复制进转换上下文。类别为 `compaction` 时，搜索整理先删除原生搜索和直接点名搜索的 `tool_choice`。普通函数工具不变，不加“Web search is unavailable”提示，也不检查搜索许可和能力。
2. Claude Messages 的 `context_management.edits` 含 `compact_*` 策略时，跨协议转换返回与顶层 `compaction` 相同的错误。`clear_thinking` 等编辑项继续只记丢失。
3. Responses 的 `context_management` 为空时不处理。非空时跨协议转换返回与 `compaction_trigger` 相同的错误。
4. 可选搜索被去掉时，丢失字段继续使用字符串路径，并在路径后的括号里写原因：
   - `search_off_messages` 或 `search_off_native`：付费搜索许可关闭。
   - `search_denied`：能力未知或被否；有来源时写 `search_denied:<source>`。
   - `search_limits`：渠道无法保留搜索限制或选择。
   - `compaction`：提示词压缩主动去掉搜索。

## 数据形态

请求仍只经过一份协议无关的 IR。转换上下文保存 `class: u8`，属于本次转换，不进入 IR。搜索失败原因在 `search.rs` 内用完即转成错误文案或丢失路径，不扩大插件 ABI。

## 复杂度

搜索整理时间 O(搜索工具数)，额外空间 O(1)。只有生成丢失字符串时，空间随能力来源长度增长。压缩策略扫描时间 O(编辑项数)，额外空间 O(1)。同协议直通不进入这些路径。

## 验证

复用 `plugins/translate/tests/consistency.rs` 的第 15 条用例，就地增加请求类别、压缩搜索、压缩策略和原因码输入。PR #312 的构建产物已通过 `conversion_is_consistent`。真实上游未验证。
