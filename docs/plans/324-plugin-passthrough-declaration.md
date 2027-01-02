# 同协议经过插件改由插件清单声明（#324）

## 现状

`crates/proxy/src/lib.rs` 决定同协议请求要不要过转换插件时，按插件名、厂商和客户端写死了四种情况：

| 情况 | 写死的条件 | 出错时 | 回复 |
| --- | --- | --- | --- |
| 百炼、Mistral 的 Chat | `converter.id() == "translate"`，渠道预设是 `bailian` 或 `mistral` | 请求失败 | 直通 |
| 要求回传历史思考 | `id == "translate"`，`reasoning.toml` 认出渠道或模型，不在 Codex 强制改写下 | 照发原文 | Chat 直通，其余经插件 |
| Pi 摘要 | `id == "translate"`，类别 `compaction`，正文含 Pi 摘要开头（`scan::mentions_pi_summary`） | 请求失败 | 经插件 |
| 签名标记 | 正文带网关标记；Chat 上的 translate 例外（`!chat_adapter`） | 照发原文 | 经插件 |

换一个插件来管同协议，主程序就不认它；插件想多管一种情况，要改主程序。

## 别家怎么做

- AxonHub（`llm/transformer/interfaces.go`）：转换器可选实现 `PassThroughBodyPolicy`、`PassThroughResponsePolicy`，编排层（`internal/server/orchestrator/pass_through.go`）只问接口，不认转换器名字。
- CLIProxyAPI（`sdk/translator/registry.go`）：按 (来源格式, 目标格式) 登记请求和回复转换，`HasResponseTransformer` 查某一对有没有回复转换，没有就原样回。

两家都让转换器自己说明管什么，主程序只查登记。我们照这个做。不同的是，两家每次请求都问转换器，而我们插件调用要过 ABI、要读整个正文，每次都问太贵，所以改成插件在清单里静态声明条件，主程序加载时解析一次，请求时只比几个字段。

## 方案

插件清单加 `[[same]]`。同协议请求默认直通；满足任一条才过插件，一条里写了的条件都要满足：

| 键 | 含义 |
| --- | --- |
| `protocols` | 必填。每个都要在 `converts` 里写成同协议一对 |
| `vendors` | 渠道预设编号 |
| `replay` | 渠道和模型要求回传历史思考（主程序查 `reasoning.toml`，本来就要交给插件当 quirks） |
| `class` | 请求类别，写法同请求记录 |
| `mentions` | 正文里要出现的原文 |
| `marked` | 正文带网关写进历史的标记。单独成一条 |
| `strict` | 插件出错时请求失败，不写就带着原文照发 |

除 `marked` 外都只看生成请求，和原来一样。回复要不要经插件由插件在 `convert_open` 里报：新标志 `convert_flags::REQUEST_ONLY`，同协议时表示只改了请求、回复直通。translate 的 Chat 同协议路径总带它。

translate 的清单写成原来的四种情况；示例插件声明 `marked`，保持“只在正文带签名标记时调用”。

## 接口变更

- 清单多一个可选表 `[[same]]`，写错时加载报 `error.plugin.same`。没写就同协议不调用插件。
- SDK 多一个常量 `convert_flags::REQUEST_ONLY = 4`，接口版本不变：旧插件不报这个标志，行为和之前非 translate 插件一样。
- 删掉 `scan::mentions_pi_summary`，它只给这段判断用。

外部加载和编进主程序的插件都用 `Manifest::parse` 读同一份 `plugin.toml`（内置走 `include_str!`，DLL 读嵌入的清单），声明和行为一致。

## 性能

直通请求的额外开销：最多遍历四条声明，每条比几个整数和短字符串，纳秒级，不读正文。只有命中不看正文的条件后，才做和原来一样的正文扫描（`mentions` 用 memmem，O(正文)）。清单解析只在加载时跑。

## 和原来不同的地方

- 回传思考那条不再看“不在 Codex 强制改写下”。强制改写只对 Codex 登录账号，这些账号的模型名不会命中 `reasoning.toml` 里的 deepseek、kimi、glm-、mimo、minimax，原来这个条件走不到。
- 非 translate 插件声明了 `chat>chat` 时，原来混合路由上正文带标记会调用它，现在要在 `[[same]]` 写 `marked`。仓库里只有示例插件这样，已补声明。
- Pi 摘要开头在 `sdk` 的 `class::PI_SUMMARY` 和 translate 清单各写一份。清单不能引用 Rust 常量。

## 迁移

项目没有在用的外部插件，不写迁移。
