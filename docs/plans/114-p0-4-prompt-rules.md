# 提示词规则

PR 4（#183、#191、#187）。规则读取客户端正文，在选出目标渠道后、协议转换前运行。不同渠道共用客户端输入，重试不把上次的输出当输入。

AxonHub 的提示按模型和访问密钥匹配，new-api 支持有条件的正文操作。本实现再按渠道和客户端选择规则，动作限于协议规定的文本字段。正文改写使用字段的原始字节范围，工具参数、签名和其他未编辑字段不经重新编码。对比 [AxonHub 提示词](https://github.com/looplj/axonhub/blob/f444826/internal/server/orchestrator/prompt.go) 和 [new-api 正文操作](https://github.com/QuantumNous/new-api/blob/06d1b71/relay/common/override.go)。

## 配置

在插件页启用「提示词规则」，把 JSON 数组填进「规则」。默认关闭，规则数组默认为空。示例按访问密钥编号 `work` 及渠道编号 7 作用于第一条消息。

```json
[
  {
    "name": "回复格式",
    "client_key": "work",
    "channel": 7,
    "path": "/messages/0/content",
    "action": {"type": "prepend", "text": "以中文回答。\n"}
  }
]
```

条件 `model`（客户端请求的模型名）、`client_key`（访问密钥编号）、`channel`（渠道数字编号）、`client`（`claude-code`、`codex` 或 `other`）均可省略。已填写的条件都要匹配。路径的数字从 0 开始。

| 客户端协议 | 可选路径 |
| --- | --- |
| Chat Completions | `/messages/N/content` 或 `/messages/N/content/M/text` |
| Responses | `/instructions`、`/input`、`/input/N/content` 或 `/input/N/content/M/text` |
| Messages | `/system`、`/system/N/text`、`/messages/N/content` 或 `/messages/N/content/M/text` |
| Gemini | `/systemInstruction/parts/N/text` 或 `/contents/N/parts/M/text` |

规则只访问存在的提示词或用户文本。模型回复、工具调用、工具结果、思考及签名块没有可编辑路径。带客户端身份行、计费标记的段落，以及 Messages 显式缓存断点及之前的文字受保护。打开「允许修改受保护文字」才可编辑这些段落，拒绝规则仍可以匹配它们。

- `deny` 用 `pattern` 匹配原文字段。命中返回 403。
- `replace`、`prepend`、`append` 按此顺序应用，参数为 `text`。前置和后置保留数组顺序，按需在文本中写入换行。
- `mask` 最后用 `pattern` 扫描改写结果，并以 `replacement` 的字面值替换匹配。正则在加载配置时编译。
- 每种动作先执行未限定渠道的规则，再执行本渠道的规则。多个覆盖规则作用于同一字段时，最后一个生效。

无效规则阻止保存。启动时已启用的规则无法加载，或执行时正文无法读取、改写碰到保护项，生成请求会收到错误。规则命中记录包含规则名和尝试序号。规则命中或执行失败后，请求正文及上游回显的错误正文都从记录中省略，状态码及规则错误仍可查看。启用规则的生成请求等规则裁决后才发送排队响应头。

## 实现范围

按客户端文本字段编辑。没有向请求补写客户端身份、设备标识或会话头。ABI 6 增加正文钩子，外部插件需要按新 SDK 构建。

同一目标的重试复用上次改写结果。换渠道时复用同一份输入的字段位置和解码文本，重新匹配渠道规则。错误修复改变输入时才重新解析，状态由创建它的插件释放。单份输入解析耗时 O(n)。每次匹配和生成平均 O(r + h log h + w) 时间，峰值空间 O(n + w + r)，另计正则扫描及中间输出。n、w 是输入和输出字节数，r 是候选规则数，h 是实际改写的字段数。
